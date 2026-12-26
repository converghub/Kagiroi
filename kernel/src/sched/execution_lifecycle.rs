//! Allocation-free execution-lifecycle state foundation.
//!
//! This module owns only fixed, policy-free state and non-Copy transition
//! claims. The syscall boundary supplies canonically framed digests and exact
//! wire records. Copyable inputs and projections are never authority without
//! the retained slot and the matching claim.

use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
    EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1,
    EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
    EXECUTION_LIFECYCLE_PER_PID_MIRROR_CAPACITY_V1,
    EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
    EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1, ExecutionLifecycleEventKindV1,
    ExecutionLifecycleLastTransitionV1, ExecutionLifecycleMechanismPlanEnvelopeV1,
    ExecutionLifecycleOperationV1, ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1,
};
use abi::execution_lifecycle_clone::{
    EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1, ExecutionCloneMechanismPlanPayloadV1,
    ExecutionLifecycleThreadClonePolicyPayloadV1,
};
use abi::proof::{Correlation128, Digest256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleSlotPhaseV1 {
    Empty,
    OfferReserved,
    OfferAvailable,
    OfferDelivering,
    OfferDelivered,
    PolicyDecisionApplying,
    PermitAvailable,
    PermitDelivering,
    PermitDelivered,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 has no syscall-632 dynamic initial-image commit authority"
        )
    )]
    CommitConsuming,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 has no syscall-632 dynamic initial-image commit authority"
        )
    )]
    AdmittedReceiptAvailable,
    AdmissionDelivering,
    AdmittedReceiptDelivered,
    CreatorAcking,
    Invalidating,
    Invalidated,
    InvalidationEndpointAvailable,
    InvalidationEndpointDelivering,
    InvalidationEndpointDelivered,
    InvalidationEndpointAcking,
    InvalidationCreatorAvailable,
    InvalidationCreatorDelivering,
    InvalidationCreatorDelivered,
    InvalidationCreatorAcking,
    QuarantinedClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleDeliveryLaneV1 {
    Endpoint,
    Creator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleMirrorStateV1 {
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 has no syscall-632 dynamic initial-image admission mirror"
        )
    )]
    Admitted,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 never returns the resources of an ended process"
        )
    )]
    EndpointLostPostAdmission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleCoreErrorV1 {
    UnsupportedOperation,
    InvalidIdentity,
    InvalidTargetIdentity,
    AliasedIdentity,
    InvalidRoot,
    InvalidAddressSpaceIncarnation,
    InvalidAddressRevision,
    InvalidGeneration,
    InvalidSequence,
    InvalidEnvelope,
    ZeroDigest,
    WrongLane,
    WrongEndpoint,
    WrongCreator,
    WrongTarget,
    WrongGeneration,
    WrongDigest,
    ReorderedTransition,
    DuplicateOrReplay,
    StaleReplay,
    CapacityExhausted,
    SequenceExhausted,
    TargetBusy,
    EmptyQueue,
    StateMismatch,
    MirrorOutOfRange,
    EventSequenceOwnerBusy,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 never returns the resources of an ended process"
        )
    )]
    PidExitOwnerBusy,
    PidExitAlreadyCommitted,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 never returns the resources of an ended process"
        )
    )]
    CanonicalInvalidationContextUnavailable,
}

/// Copyable, prevalidated mechanism facts. The opaque policy envelope is kept
/// complete so endpoint delivery is not reduced to a digest-only queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleOfferFactsV1 {
    pub operation: ExecutionLifecycleOperationV1,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub creation_transaction_generation: u64,
    pub creation_endpoint_pid: u32,
    pub creation_endpoint_binding_generation: u64,
    pub creation_registration_nonce: Correlation128,
    pub creation_registration_digest: Digest256,
    pub binding_generation: u64,
    pub operation_sequence: u64,
    pub correlation_nonce: Correlation128,
    pub offer_digest: Digest256,
    pub endpoint_binding_digest: Digest256,
    pub policy_envelope: ExecutionLifecyclePolicyEnvelopeV1,
}

/// Actual address facts of an admitted clone child. A ThreadClone offer names
/// the parent's captured origin; the child's root is only known once the
/// Kernel built it closed under the permit (a copy-on-write child has its
/// own root), so the commit supplies it and the admitted mirror records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleCloneChildAddressV1 {
    pub root: u64,
    pub address_space_incarnation: u64,
    pub address_revision: u64,
}

#[cfg(any(target_arch = "aarch64", test))]
/// Non-Copy proof that the lifecycle committed one exact clone admission.
/// Only `commit_thread_clone` mints it, and the clone child's runnable
/// publication consumes it, so no clone becomes runnable without its commit.
#[must_use = "a committed clone admission must be consumed by the runnable publication"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleCloneAdmissionV1 {
    admitted: ExecutionLifecycleAdmittedProjectionV1,
}

#[cfg(any(target_arch = "aarch64", test))]
impl ExecutionLifecycleCloneAdmissionV1 {
    pub(crate) const fn parent_pid(&self) -> u32 {
        self.admitted.permit.creator_pid
    }

    pub(crate) const fn child_pid(&self) -> u32 {
        self.admitted.permit.target_pid
    }

    pub(crate) const fn child_address(&self) -> ExecutionLifecycleCloneChildAddressV1 {
        ExecutionLifecycleCloneChildAddressV1 {
            root: self.admitted.target_root,
            address_space_incarnation: self.admitted.target_address_space_incarnation,
            address_revision: self.admitted.target_address_revision,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleOfferReservationProjectionV1 {
    pub slot_index: usize,
    pub slot_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub endpoint_event_sequence: u64,
    pub offer_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleDeliveryProjectionV1 {
    pub lane: ExecutionLifecycleDeliveryLaneV1,
    pub event_kind: ExecutionLifecycleEventKindV1,
    pub operation: ExecutionLifecycleOperationV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub delivery_generation: u64,
    pub event_sequence: u64,
    pub offer_digest: Digest256,
    pub payload_digest: Digest256,
    pub event_digest: Digest256,
    pub policy_envelope: Option<ExecutionLifecyclePolicyEnvelopeV1>,
    pub mechanism_plan: Option<ExecutionLifecycleMechanismPlanEnvelopeV1>,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Canonical digest bytes are produced by the exact ELD1 syscall boundary, not
/// by this state core. The complete mechanism plan remains retained in-slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecyclePermitDecisionFactsV1 {
    pub lane: ExecutionLifecycleDeliveryLaneV1,
    pub operation: ExecutionLifecycleOperationV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub endpoint_event_sequence: u64,
    pub offer_digest: Digest256,
    pub endpoint_event_digest: Digest256,
    pub mechanism_plan: ExecutionLifecycleMechanismPlanEnvelopeV1,
    pub decision_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecyclePermitDigestSetV1 {
    pub permit_digest: Digest256,
    pub creator_event_digest: Digest256,
}

/// Exact prospective identity allocated by the retained core before the
/// canonical permit and creator-event digests are calculated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleProspectivePermitProjectionV1 {
    pub operation: ExecutionLifecycleOperationV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub permit_generation: u64,
    pub creator_delivery_generation: u64,
    pub creator_event_sequence: u64,
    pub offer_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Prevalidated copied fields from one LinuxCompat reject decision.
///
/// Registry/topology custody and the exact ABI wire shape remain the caller's
/// validator responsibility. This core accepts only the copied identity and
/// the small closed set of reason/disposition pairs that can advance the
/// retained `OfferDelivered` slot without minting a permit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleRejectDecisionFactsV1 {
    pub operation: ExecutionLifecycleOperationV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub offer_digest: Digest256,
    pub endpoint_event_digest: Digest256,
    pub reason: ExecutionLifecycleReasonV1,
    pub target_disposition: ExecutionLifecycleTargetDispositionV1,
    pub decision_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecyclePermitProjectionV1 {
    pub operation: ExecutionLifecycleOperationV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub permit_generation: u64,
    pub creator_delivery_generation: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "admission digests are consumed only by the AArch64 syscall-632 path"
    )
)]
pub(crate) struct ExecutionLifecycleAdmissionDigestSetV1 {
    pub admitted_receipt_digest: Digest256,
    pub creator_event_digest: Digest256,
    pub creator_ack_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleAdmittedProjectionV1 {
    pub permit: ExecutionLifecyclePermitProjectionV1,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub admitted_mirror_generation: u64,
    pub admitted_receipt_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleInvalidationDigestSetV1 {
    pub invalidation_digest: Digest256,
    pub endpoint_event_digest: Digest256,
    pub endpoint_ack_digest: Digest256,
    pub creator_event_digest: Digest256,
    pub creator_ack_digest: Digest256,
}

/// Canonical, validator-supplied digest context retained before a PID can
/// invalidate an active pre-admission lifecycle. The lifecycle core never
/// synthesizes these values from runtime state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecyclePidExitInvalidationContextV1 {
    pub slot_generation: u64,
    pub offer_digest: Digest256,
    pub phase: ExecutionLifecycleSlotPhaseV1,
    pub permit_digest: Digest256,
    pub endpoint_lost: ExecutionLifecycleInvalidationDigestSetV1,
    pub creator_lost: ExecutionLifecycleInvalidationDigestSetV1,
    pub target_teardown: ExecutionLifecycleInvalidationDigestSetV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleInvalidationProjectionV1 {
    pub reason: ExecutionLifecycleReasonV1,
    pub last_complete_transition: ExecutionLifecycleLastTransitionV1,
    pub target_disposition: ExecutionLifecycleTargetDispositionV1,
    pub audience_mask: u16,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub creator_delivery_generation: u64,
    pub endpoint_event_sequence: u64,
    pub creator_event_sequence: u64,
    pub invalidation_generation: u64,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
    pub digests: ExecutionLifecycleInvalidationDigestSetV1,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Exact invalidation identity allocated before any invalidation/event/ACK
/// digest is minted. This is data only; the retained claim remains the sole
/// authority to install the shared invalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleInvalidationIdentityProjectionV1 {
    pub reason: ExecutionLifecycleReasonV1,
    pub last_complete_transition: ExecutionLifecycleLastTransitionV1,
    pub target_disposition: ExecutionLifecycleTargetDispositionV1,
    pub audience_mask: u16,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub creator_delivery_generation: u64,
    pub endpoint_event_sequence: u64,
    pub creator_event_sequence: u64,
    pub invalidation_generation: u64,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
    pub registry_generation: u64,
    pub topology_sequence: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Exact retained identity for retiring one post-admission lifecycle slot
/// during PID exit. The projection contains no policy; it only freezes the
/// slot, offer, permit, admitted receipt and creator-event identity while the
/// production core lock remains held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct ExecutionLifecyclePidExitPostAdmissionClearProjectionV1 {
    pub slot_index: usize,
    pub phase: ExecutionLifecycleSlotPhaseV1,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub creation_transaction_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub permit_generation: u64,
    pub permit_creator_delivery_generation: u64,
    pub admitted_creator_delivery_generation: u64,
    pub creator_event_sequence: u64,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub admitted_mirror_generation: u64,
    pub offer_digest: Digest256,
    pub endpoint_binding_digest: Digest256,
    pub permit_digest: Digest256,
    pub admitted_receipt_digest: Digest256,
    pub creator_event_digest: Digest256,
    pub creator_ack_digest: Digest256,
}

/// Mutation-free PID-exit plan for one fixed lifecycle slot.
///
/// The production wire adapter prepares this under the canonical wire -> core
/// lock order. `Invalidate` fixes every generation and sequence before the
/// wider Proc retirement reaches its infallible suffix;
/// `ClearPostAdmission` binds the exact admitted core and wire identity before
/// either is terminalized. `RetireInvalidationAudience` fixes the exact
/// pre-existing invalidation and audience delta so the production wire and
/// core retire the same lane in one infallible suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) enum ExecutionLifecyclePidExitSlotPlanV1 {
    Unchanged,
    ClearPostAdmission(ExecutionLifecyclePidExitPostAdmissionClearProjectionV1),
    Invalidate(ExecutionLifecycleInvalidationIdentityProjectionV1),
    RetireInvalidationAudience {
        prior_audience: u16,
        retired_audience: u16,
        invalidation: ExecutionLifecycleInvalidationProjectionV1,
        registry_generation: u64,
        topology_sequence: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleAckProjectionV1 {
    pub lane: ExecutionLifecycleDeliveryLaneV1,
    pub event_kind: ExecutionLifecycleEventKindV1,
    pub slot_index: usize,
    pub creator_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub delivery_generation: u64,
    pub event_digest: Digest256,
    pub payload_digest: Digest256,
    pub ack_digest: Digest256,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleAdmittedMirrorProjectionV1 {
    pub target_pid: u32,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub endpoint_pid: u32,
    pub binding_generation: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
    pub admitted_mirror_generation: u64,
    pub state: ExecutionLifecycleMirrorStateV1,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Read-only facts projected from the retained non-Copy commit claim.
///
/// This projection carries no transition method or admission authority. A3 may
/// compare a prepared run-admission seal with it, but only consuming the
/// matching [`ExecutionLifecycleCommitClaimV1`] can advance the lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "commit projection is consumed only by the AArch64 syscall-632 path"
    )
)]
pub(crate) struct ExecutionLifecycleCommitProjectionV1 {
    pub permit: ExecutionLifecyclePermitProjectionV1,
    pub target_pid: u32,
    pub target_root: u64,
    pub target_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub creation_transaction_generation: u64,
    pub creation_endpoint_pid: u32,
    pub creation_endpoint_binding_generation: u64,
    pub creation_registration_nonce: Correlation128,
    pub creation_registration_digest: Digest256,
    pub admitted_mirror_generation: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "prospective admission is consumed only by the AArch64 syscall-632 path"
    )
)]
pub(crate) struct ExecutionLifecycleProspectiveAdmissionProjectionV1 {
    pub commit: ExecutionLifecycleCommitProjectionV1,
    pub creator_delivery_generation: u64,
    pub creator_event_sequence: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotKeyV1 {
    index: usize,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RetainedEventIdentityV1 {
    delivery_generation: u64,
    event_sequence: u64,
    payload_digest: Digest256,
    event_digest: Digest256,
    ack_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EventSequenceLedgerEntryV1 {
    owner_pid: u32,
    binding_generation: u64,
    watermark: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EventSequenceReservationV1 {
    index: usize,
    owner_pid: u32,
    binding_generation: u64,
    sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingInvalidationV1 {
    reason: ExecutionLifecycleReasonV1,
    last_complete_transition: ExecutionLifecycleLastTransitionV1,
    target_disposition: ExecutionLifecycleTargetDispositionV1,
    audience: u16,
    invalidation_generation: u64,
    endpoint_event: Option<RetainedEventIdentityV1>,
    creator_event: Option<RetainedEventIdentityV1>,
    endpoint_sequence: Option<EventSequenceReservationV1>,
    creator_sequence: Option<EventSequenceReservationV1>,
    digests: ExecutionLifecycleInvalidationDigestSetV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TerminalTombstoneV1 {
    slot_generation: u64,
    operation: ExecutionLifecycleOperationV1,
    creator_pid: u32,
    target_pid: u32,
    endpoint_pid: u32,
    target_root: u64,
    target_address_space_incarnation: u64,
    target_address_revision: u64,
    creation_transaction_generation: u64,
    creation_endpoint_pid: u32,
    creation_endpoint_binding_generation: u64,
    creation_registration_nonce: Correlation128,
    creation_registration_digest: Digest256,
    binding_generation: u64,
    operation_sequence: u64,
    correlation_nonce: Correlation128,
    offer_digest: Digest256,
    endpoint_binding_digest: Digest256,
    policy_envelope_digest: Digest256,
    endpoint_offer_event: Option<RetainedEventIdentityV1>,
    mechanism_plan_digest: Digest256,
    decision_digest: Digest256,
    permit_generation: u64,
    permit_digest: Digest256,
    creator_permit_event: Option<RetainedEventIdentityV1>,
    admitted_mirror_generation: u64,
    admitted_receipt_digest: Digest256,
    creator_admitted_event: Option<RetainedEventIdentityV1>,
    invalidation_reason: ExecutionLifecycleReasonV1,
    invalidation_last_complete_transition: ExecutionLifecycleLastTransitionV1,
    invalidation_target_disposition: ExecutionLifecycleTargetDispositionV1,
    invalidation_generation: u64,
    invalidation_digest: Digest256,
    endpoint_invalidation_event: Option<RetainedEventIdentityV1>,
    creator_invalidation_event: Option<RetainedEventIdentityV1>,
}

impl TerminalTombstoneV1 {
    fn offer_matches(self, offer: ExecutionLifecycleOfferFactsV1) -> bool {
        self.operation == offer.operation
            && self.creator_pid == offer.creator_pid
            && self.target_pid == offer.target_pid
            && self.endpoint_pid == offer.endpoint_pid
            && self.target_root == offer.target_root
            && self.target_address_space_incarnation == offer.target_address_space_incarnation
            && self.target_address_revision == offer.target_address_revision
            && self.creation_transaction_generation == offer.creation_transaction_generation
            && self.creation_endpoint_pid == offer.creation_endpoint_pid
            && self.creation_endpoint_binding_generation
                == offer.creation_endpoint_binding_generation
            && self.creation_registration_nonce == offer.creation_registration_nonce
            && self.creation_registration_digest == offer.creation_registration_digest
            && self.binding_generation == offer.binding_generation
            && self.operation_sequence == offer.operation_sequence
            && self.correlation_nonce == offer.correlation_nonce
            && self.offer_digest == offer.offer_digest
            && self.endpoint_binding_digest == offer.endpoint_binding_digest
            && self.policy_envelope_digest == offer.policy_envelope.envelope_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CreatorReplayEntryV1 {
    operation: ExecutionLifecycleOperationV1,
    creator_pid: u32,
    binding_generation: u64,
    operation_sequence: u64,
    creation_transaction_generation: u64,
    creation_endpoint_pid: u32,
    creation_endpoint_binding_generation: u64,
    creation_registration_nonce: Correlation128,
    creation_registration_digest: Digest256,
    correlation_nonce: Correlation128,
    offer_digest: Digest256,
    slot_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExecutionLifecyclePidExitGateV1 {
    Empty,
    #[cfg(test)]
    Reserved {
        pid: u32,
    },
    ExitedExact {
        pid: u32,
    },
}

struct ExecutionLifecycleSlotV1 {
    phase: ExecutionLifecycleSlotPhaseV1,
    generation_counter: u64,
    endpoint_delivery_counter: u64,
    creator_delivery_counter: u64,
    permit_counter: u64,
    invalidation_counter: u64,
    offer: Option<ExecutionLifecycleOfferFactsV1>,
    endpoint_offer_event: Option<RetainedEventIdentityV1>,
    mechanism_plan: Option<ExecutionLifecycleMechanismPlanEnvelopeV1>,
    decision_digest: Digest256,
    permit: Option<ExecutionLifecyclePermitProjectionV1>,
    creator_permit_event: Option<RetainedEventIdentityV1>,
    creator_admitted_event: Option<RetainedEventIdentityV1>,
    admitted: Option<ExecutionLifecycleAdmittedProjectionV1>,
    invalidation: Option<ExecutionLifecycleInvalidationProjectionV1>,
    invalidation_audience: u16,
    pending_invalidation: Option<PendingInvalidationV1>,
    pid_exit_invalidation_context: Option<ExecutionLifecyclePidExitInvalidationContextV1>,
    tombstone: Option<TerminalTombstoneV1>,
}

impl ExecutionLifecycleSlotV1 {
    const fn empty() -> Self {
        Self {
            phase: ExecutionLifecycleSlotPhaseV1::Empty,
            generation_counter: 0,
            endpoint_delivery_counter: 0,
            creator_delivery_counter: 0,
            permit_counter: 0,
            invalidation_counter: 0,
            offer: None,
            endpoint_offer_event: None,
            mechanism_plan: None,
            decision_digest: Digest256::zero(),
            permit: None,
            creator_permit_event: None,
            creator_admitted_event: None,
            admitted: None,
            invalidation: None,
            invalidation_audience: 0,
            pending_invalidation: None,
            pid_exit_invalidation_context: None,
            tombstone: None,
        }
    }

    fn clear_authority(&mut self) {
        self.phase = ExecutionLifecycleSlotPhaseV1::Empty;
        self.offer = None;
        self.endpoint_offer_event = None;
        self.mechanism_plan = None;
        self.decision_digest = Digest256::zero();
        self.permit = None;
        self.creator_permit_event = None;
        self.creator_admitted_event = None;
        self.admitted = None;
        self.invalidation = None;
        self.invalidation_audience = 0;
        self.pending_invalidation = None;
        self.pid_exit_invalidation_context = None;
    }
}

/// Retained Kernel facts after the creator mailbox is acknowledged and cleared.
/// This correlation row grants no scheduling authority; ENV_ROOT(S), current
/// creator, address incarnation and the once queue transition must also match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialPublicationV1 {
    identity: ExecutionLifecycleCommitProjectionV1,
    creator_ack_complete: bool,
    phase: InitialPublicationPhaseV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialPublicationPhaseV1 {
    Unpublished,
    #[cfg(any(target_arch = "aarch64", test))]
    Claimed,
    #[cfg(any(target_arch = "aarch64", test))]
    Published,
    #[cfg(any(target_arch = "aarch64", test))]
    Unknown,
}

/// Kept beneath the production core lock for the entire queue suffix. A copied
/// projection alone cannot consume the once state or complete publication.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) struct InitialPublicationClaimV1<'a, const MAILBOX: usize, const PID_SLOTS: usize> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    index: usize,
    expected: ExecutionLifecycleCommitProjectionV1,
    armed: bool,
}
/// Opaque queue input borrowed from the still-held once claim.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) struct InitialPublicationQueueBorrowV1<'a> {
    expected: &'a ExecutionLifecycleCommitProjectionV1,
}
/// Created only after the held once claim has completed the actual queue
/// suffix and published Core state. It cannot be copied or escape completion.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) struct InitialPublicationPublishedBorrowV1<'a> {
    expected: &'a ExecutionLifecycleCommitProjectionV1,
}
#[cfg(any(target_arch = "aarch64", test))]
impl InitialPublicationPublishedBorrowV1<'_> {
    pub(crate) fn projection(&self) -> ExecutionLifecycleCommitProjectionV1 {
        *self.expected
    }
}
#[cfg(any(target_arch = "aarch64", test))]
impl InitialPublicationQueueBorrowV1<'_> {
    pub(crate) fn projection(&self) -> ExecutionLifecycleCommitProjectionV1 {
        *self.expected
    }
}
#[cfg(any(target_arch = "aarch64", test))]
impl<const MAILBOX: usize, const PID_SLOTS: usize>
    InitialPublicationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn revalidate(&self) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let mirror = &self.core.mirrors[self.index];
        let publication = mirror
            .initial_publication
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if mirror.generation_counter != self.expected.admitted_mirror_generation
            || publication.identity != self.expected
            || !publication.creator_ack_complete
            || publication.phase != InitialPublicationPhaseV1::Claimed
            || mirror.admitted.is_none_or(|v| {
                v.target_pid != self.expected.target_pid
                    || v.admitted_mirror_generation != self.expected.admitted_mirror_generation
                    || v.state != ExecutionLifecycleMirrorStateV1::Admitted
            })
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        Ok(())
    }
    /// The producer must keep ENV_ROOT(S), address and queue guards alive.
    /// The suffix must not re-enter this core; its failure is not replayable.
    pub(crate) fn publish_with<T, R>(
        mut self,
        queue_suffix: impl FnOnce(
            InitialPublicationQueueBorrowV1<'_>,
        ) -> Result<T, ExecutionLifecycleCoreErrorV1>,
        finish: impl for<'published> FnOnce(T, InitialPublicationPublishedBorrowV1<'published>) -> R,
    ) -> Result<R, ExecutionLifecycleCoreErrorV1> {
        self.revalidate()?;
        let observed = queue_suffix(InitialPublicationQueueBorrowV1 {
            expected: &self.expected,
        })?;
        self.revalidate()?;
        self.core.mirrors[self.index]
            .initial_publication
            .as_mut()
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?
            .phase = InitialPublicationPhaseV1::Published;
        self.armed = false;
        Ok(finish(
            observed,
            InitialPublicationPublishedBorrowV1 {
                expected: &self.expected,
            },
        ))
    }
}
#[cfg(any(target_arch = "aarch64", test))]
impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for InitialPublicationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            if let Some(publication) = self.core.mirrors[self.index].initial_publication.as_mut()
                && publication.identity == self.expected
            {
                publication.phase = InitialPublicationPhaseV1::Unknown;
            }
        }
    }
}

struct ExecutionLifecycleMirrorSlotV1 {
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 has no syscall-632 dynamic initial-image admission mirror"
        )
    )]
    generation_counter: u64,
    admitted: Option<ExecutionLifecycleAdmittedMirrorProjectionV1>,
    initial_publication: Option<InitialPublicationV1>,
}

impl ExecutionLifecycleMirrorSlotV1 {
    const fn empty() -> Self {
        Self {
            generation_counter: 0,
            admitted: None,
            initial_publication: None,
        }
    }
}

pub(crate) struct ExecutionLifecycleCoreV1<const MAILBOX: usize, const PID_SLOTS: usize> {
    slots: [ExecutionLifecycleSlotV1; MAILBOX],
    creator_replay: [Option<CreatorReplayEntryV1>; PID_SLOTS],
    endpoint_event_ledger: [Option<EventSequenceLedgerEntryV1>; PID_SLOTS],
    creator_event_ledger: [Option<EventSequenceLedgerEntryV1>; PID_SLOTS],
    mirrors: [ExecutionLifecycleMirrorSlotV1; PID_SLOTS],
    pid_exit_gates: [ExecutionLifecyclePidExitGateV1; PID_SLOTS],
    #[cfg(test)]
    pid_exit_prior_gates: [ExecutionLifecyclePidExitGateV1; PID_SLOTS],
    #[cfg(test)]
    pid_exit_reserved_order: [u16; PID_SLOTS],
    #[cfg(test)]
    pid_exit_reserved_len: usize,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { ExecutionLifecycleSlotV1::empty() }; MAILBOX],
            creator_replay: [None; PID_SLOTS],
            endpoint_event_ledger: [None; PID_SLOTS],
            creator_event_ledger: [None; PID_SLOTS],
            mirrors: [const { ExecutionLifecycleMirrorSlotV1::empty() }; PID_SLOTS],
            pid_exit_gates: [ExecutionLifecyclePidExitGateV1::Empty; PID_SLOTS],
            #[cfg(test)]
            pid_exit_prior_gates: [ExecutionLifecyclePidExitGateV1::Empty; PID_SLOTS],
            #[cfg(test)]
            pid_exit_reserved_order: [0; PID_SLOTS],
            #[cfg(test)]
            pid_exit_reserved_len: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn slot_phase(&self, slot_index: usize) -> Option<ExecutionLifecycleSlotPhaseV1> {
        self.slots.get(slot_index).map(|slot| slot.phase)
    }

    pub(crate) fn occupied_slots(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.phase != ExecutionLifecycleSlotPhaseV1::Empty)
            .count()
    }

    #[cfg(test)]
    pub(crate) fn admitted_mirror(
        &self,
        target_pid: u32,
    ) -> Option<ExecutionLifecycleAdmittedMirrorProjectionV1> {
        self.mirrors
            .get(abi::proc::pid_slot_v1(target_pid))
            .and_then(|slot| slot.admitted)
            .filter(|mirror| mirror.target_pid == target_pid)
    }

    /// Correlation only. The activation syscall must separately retain and
    /// authenticate ENV_ROOT(S) and address identity before any queue effect.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn initial_publication_ready_projection(
        &self,
        creator_pid: u32,
        target_pid: u32,
        transaction_generation: u64,
        mirror_generation: u64,
    ) -> Result<ExecutionLifecycleCommitProjectionV1, ExecutionLifecycleCoreErrorV1> {
        let mirror = self
            .mirrors
            .get(abi::proc::pid_slot_v1(target_pid))
            .ok_or(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange)?;
        let admitted = mirror
            .admitted
            .ok_or(ExecutionLifecycleCoreErrorV1::WrongTarget)?;
        let publication = mirror
            .initial_publication
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let identity = publication.identity;
        if admitted.target_pid != target_pid || identity.target_pid != target_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
        }
        if identity.permit.creator_pid != creator_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
        }
        if !publication.creator_ack_complete
            || publication.phase != InitialPublicationPhaseV1::Unpublished
            || admitted.state != ExecutionLifecycleMirrorStateV1::Admitted
            || identity.creation_transaction_generation != transaction_generation
            || identity.admitted_mirror_generation != mirror_generation
            || admitted.admitted_mirror_generation != mirror_generation
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        Ok(identity)
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn begin_initial_publication(
        &mut self,
        creator_pid: u32,
        target_pid: u32,
        transaction_generation: u64,
        mirror_generation: u64,
    ) -> Result<InitialPublicationClaimV1<'_, MAILBOX, PID_SLOTS>, ExecutionLifecycleCoreErrorV1>
    {
        let expected = self.initial_publication_ready_projection(
            creator_pid,
            target_pid,
            transaction_generation,
            mirror_generation,
        )?;
        let index = abi::proc::pid_slot_v1(target_pid);
        self.mirrors[index]
            .initial_publication
            .as_mut()
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?
            .phase = InitialPublicationPhaseV1::Claimed;
        Ok(InitialPublicationClaimV1 {
            core: self,
            index,
            expected,
            armed: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn retain_pid_exit_invalidation_context(
        &mut self,
        slot_index: usize,
        context: ExecutionLifecyclePidExitInvalidationContextV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[
            context.endpoint_lost.invalidation_digest,
            context.endpoint_lost.endpoint_event_digest,
            context.endpoint_lost.endpoint_ack_digest,
            context.endpoint_lost.creator_event_digest,
            context.endpoint_lost.creator_ack_digest,
            context.creator_lost.invalidation_digest,
            context.creator_lost.endpoint_event_digest,
            context.creator_lost.endpoint_ack_digest,
            context.creator_lost.creator_event_digest,
            context.creator_lost.creator_ack_digest,
            context.target_teardown.invalidation_digest,
            context.target_teardown.endpoint_event_digest,
            context.target_teardown.endpoint_ack_digest,
            context.target_teardown.creator_event_digest,
            context.target_teardown.creator_ack_digest,
        ])?;
        let slot = self
            .slots
            .get_mut(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if !is_pre_admission_phase(slot.phase) {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        if context.slot_generation != slot.generation_counter {
            return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
        }
        if context.offer_digest != offer.offer_digest {
            return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
        }
        let permit_digest = slot
            .permit
            .map_or(Digest256::zero(), |permit| permit.permit_digest);
        if context.phase != slot.phase || context.permit_digest != permit_digest {
            return Err(ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable);
        }
        if slot.pid_exit_invalidation_context.is_some() {
            return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
        }
        slot.pid_exit_invalidation_context = Some(context);
        Ok(())
    }

    fn ensure_pid_is_not_exiting(&self, pid: u32) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        let index = abi::proc::pid_slot_v1(pid);
        if index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        match self.pid_exit_gates[index] {
            ExecutionLifecyclePidExitGateV1::Empty => Ok(()),
            #[cfg(test)]
            ExecutionLifecyclePidExitGateV1::Reserved { .. } => {
                Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy)
            }
            ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited } if exited == pid => {
                Err(ExecutionLifecycleCoreErrorV1::PidExitAlreadyCommitted)
            }
            ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited }
                if abi::proc::pid_generation_v1(pid) < abi::proc::pid_generation_v1(exited) =>
            {
                Err(ExecutionLifecycleCoreErrorV1::StaleReplay)
            }
            ExecutionLifecyclePidExitGateV1::ExitedExact { .. } => Ok(()),
        }
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn pid_exit_post_admission_clear_projection(
        &self,
        slot_index: usize,
    ) -> Result<
        ExecutionLifecyclePidExitPostAdmissionClearProjectionV1,
        ExecutionLifecycleCoreErrorV1,
    > {
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if !matches!(
            slot.phase,
            ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable
                | ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
        ) || slot.invalidation.is_some()
        {
            return Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition);
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let permit = slot
            .permit
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let admitted = slot
            .admitted
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let creator_event = slot
            .creator_admitted_event
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let admitted_creator_delivery_generation =
            checked_next(permit.creator_delivery_generation)?;
        if admitted.permit != permit
            || permit.slot_index != slot_index
            || permit.creator_pid != offer.creator_pid
            || permit.target_pid != offer.target_pid
            || permit.endpoint_pid != offer.endpoint_pid
            || permit.slot_generation != slot.generation_counter
            || permit.binding_generation != offer.binding_generation
            || permit.offer_digest != offer.offer_digest
            || admitted.target_root != offer.target_root
            || admitted.target_address_space_incarnation != offer.target_address_space_incarnation
            || admitted.target_address_revision != offer.target_address_revision
            || creator_event.delivery_generation != admitted_creator_delivery_generation
            || slot.creator_delivery_counter != admitted_creator_delivery_generation
            || creator_event.payload_digest != admitted.admitted_receipt_digest
            || permit.acceptance_eligible
            || permit.release_proof
            || admitted.acceptance_eligible
            || admitted.release_proof
            || creator_event.event_sequence == 0
            || creator_event.event_digest.is_zero()
            || creator_event.ack_digest.is_zero()
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        Ok(ExecutionLifecyclePidExitPostAdmissionClearProjectionV1 {
            slot_index,
            phase: slot.phase,
            creator_pid: offer.creator_pid,
            target_pid: offer.target_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: slot.generation_counter,
            binding_generation: offer.binding_generation,
            creation_transaction_generation: offer.creation_transaction_generation,
            endpoint_delivery_generation: permit.endpoint_delivery_generation,
            permit_generation: permit.permit_generation,
            permit_creator_delivery_generation: permit.creator_delivery_generation,
            admitted_creator_delivery_generation,
            creator_event_sequence: creator_event.event_sequence,
            target_root: admitted.target_root,
            target_address_space_incarnation: admitted.target_address_space_incarnation,
            target_address_revision: admitted.target_address_revision,
            admitted_mirror_generation: admitted.admitted_mirror_generation,
            offer_digest: offer.offer_digest,
            endpoint_binding_digest: offer.endpoint_binding_digest,
            permit_digest: permit.permit_digest,
            admitted_receipt_digest: admitted.admitted_receipt_digest,
            creator_event_digest: creator_event.event_digest,
            creator_ack_digest: creator_event.ack_digest,
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn pid_exit_post_admission_clear_matches(
        &self,
        projection: ExecutionLifecyclePidExitPostAdmissionClearProjectionV1,
    ) -> bool {
        self.pid_exit_post_admission_clear_projection(projection.slot_index) == Ok(projection)
    }

    /// Freeze one exact PID-exit plan without changing the lifecycle core.
    ///
    /// The caller retains the production core lock until either silent Drop or
    /// the infallible publish suffix, so the returned generations and event
    /// sequences cannot become stale between prepare and commit.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_pid_exit_cohort_plan(
        &self,
        pids: &[u32],
        plan: &mut [ExecutionLifecyclePidExitSlotPlanV1; MAILBOX],
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        #[cfg(test)]
        {
            if self.pid_exit_reserved_len != 0 {
                return Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy);
            }
        }
        self.preflight_pid_exit_cohort_identities(pids)?;
        for action in plan.iter_mut() {
            *action = ExecutionLifecyclePidExitSlotPlanV1::Unchanged;
        }

        for index in 0..MAILBOX {
            let slot = &self.slots[index];
            let Some(offer) = slot.offer else {
                continue;
            };
            let target_exits = pids.binary_search(&offer.target_pid).is_ok();
            let endpoint_exits = pids.binary_search(&offer.endpoint_pid).is_ok();
            let creator_exits = pids.binary_search(&offer.creator_pid).is_ok();

            if let Some(invalidation) = slot.invalidation {
                let mut retired_audience = 0;
                if endpoint_exits || self.pid_is_exactly_exited(offer.endpoint_pid) {
                    retired_audience |=
                        abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
                }
                if creator_exits || self.pid_is_exactly_exited(offer.creator_pid) {
                    retired_audience |=
                        abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
                }
                retired_audience &= slot.invalidation_audience;
                if retired_audience != 0 {
                    pid_exit_phase_after_invalidation_audience_retirement(
                        slot.phase,
                        slot.invalidation_audience,
                        retired_audience,
                    )?;
                    let (registry_generation, topology_sequence) =
                        retained_mechanism_registry_topology_v1(slot)?;
                    plan[index] = ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                        prior_audience: slot.invalidation_audience,
                        retired_audience,
                        invalidation,
                        registry_generation,
                        topology_sequence,
                    };
                }
                continue;
            }
            if is_post_admission_phase(slot.phase) {
                if target_exits || creator_exits {
                    plan[index] = ExecutionLifecyclePidExitSlotPlanV1::ClearPostAdmission(
                        self.pid_exit_post_admission_clear_projection(index)?,
                    );
                }
                continue;
            }

            let Some((reason, audience)) = self.pid_exit_cohort_invalidation_shape(index, pids)?
            else {
                continue;
            };
            if !is_pre_admission_phase(slot.phase) {
                return Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition);
            }
            let endpoint_sequence = if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0
            {
                self.pid_exit_cohort_event_sequence(
                    index,
                    pids,
                    ExecutionLifecycleDeliveryLaneV1::Endpoint,
                    offer.endpoint_pid,
                    offer.binding_generation,
                )?
            } else {
                0
            };
            let creator_sequence = if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                != 0
            {
                self.pid_exit_cohort_event_sequence(
                    index,
                    pids,
                    ExecutionLifecycleDeliveryLaneV1::Creator,
                    offer.creator_pid,
                    offer.binding_generation,
                )?
            } else {
                0
            };
            let endpoint_delivery_generation = if endpoint_sequence == 0 {
                slot.endpoint_delivery_counter
            } else {
                checked_next(slot.endpoint_delivery_counter)?
            };
            let creator_delivery_generation = if creator_sequence == 0 {
                slot.creator_delivery_counter
            } else {
                checked_next(slot.creator_delivery_counter)?
            };
            let (registry_generation, topology_sequence) =
                retained_mechanism_registry_topology_v1(slot)?;
            plan[index] = ExecutionLifecyclePidExitSlotPlanV1::Invalidate(
                ExecutionLifecycleInvalidationIdentityProjectionV1 {
                    reason,
                    last_complete_transition: last_complete_transition_for_phase(slot.phase)?,
                    target_disposition: invalidation_target_disposition(reason)?,
                    audience_mask: audience,
                    slot_index: index,
                    creator_pid: offer.creator_pid,
                    target_pid: offer.target_pid,
                    endpoint_pid: offer.endpoint_pid,
                    slot_generation: slot.generation_counter,
                    binding_generation: offer.binding_generation,
                    endpoint_delivery_generation,
                    creator_delivery_generation,
                    endpoint_event_sequence: endpoint_sequence,
                    creator_event_sequence: creator_sequence,
                    invalidation_generation: checked_next(slot.invalidation_counter)?,
                    target_root: offer.target_root,
                    target_address_space_incarnation: offer.target_address_space_incarnation,
                    target_address_revision: offer.target_address_revision,
                    offer_digest: offer.offer_digest,
                    permit_digest: slot
                        .permit
                        .map_or(Digest256::zero(), |permit| permit.permit_digest),
                    registry_generation,
                    topology_sequence,
                    acceptance_eligible: false,
                    release_proof: false,
                },
            );
        }
        Ok(())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn preflight_pid_exit_cohort_identities(
        &self,
        pids: &[u32],
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if pids.is_empty() {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        for (offset, pid) in pids.iter().copied().enumerate() {
            if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
                return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
            }
            if offset != 0 && pids[offset - 1] >= pid {
                return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
            }
            let index = abi::proc::pid_slot_v1(pid);
            if index >= PID_SLOTS {
                return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
            }
            if pids[..offset]
                .iter()
                .any(|prior| abi::proc::pid_slot_v1(*prior) == index)
            {
                return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
            }
            match self.pid_exit_gates[index] {
                #[cfg(test)]
                ExecutionLifecyclePidExitGateV1::Reserved { .. } => {
                    return Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy);
                }
                ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited } if exited == pid => {
                    return Err(ExecutionLifecycleCoreErrorV1::PidExitAlreadyCommitted);
                }
                ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited }
                    if abi::proc::pid_generation_v1(pid) < abi::proc::pid_generation_v1(exited) =>
                {
                    return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
                }
                ExecutionLifecyclePidExitGateV1::Empty
                | ExecutionLifecyclePidExitGateV1::ExitedExact { .. } => {}
            }
        }
        Ok(())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn pid_exit_cohort_invalidation_shape(
        &self,
        index: usize,
        exiting_pids: &[u32],
    ) -> Result<Option<(ExecutionLifecycleReasonV1, u16)>, ExecutionLifecycleCoreErrorV1> {
        let slot = self
            .slots
            .get(index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let Some(offer) = slot.offer else {
            return Ok(None);
        };
        let target_exits = exiting_pids.binary_search(&offer.target_pid).is_ok();
        let endpoint_exits = exiting_pids.binary_search(&offer.endpoint_pid).is_ok();
        let creator_exits = exiting_pids.binary_search(&offer.creator_pid).is_ok();
        if thread_clone_closed_child_exit_v1(
            offer.operation,
            slot.phase,
            target_exits,
            endpoint_exits,
            creator_exits,
        ) {
            return Ok(None);
        }
        let (reason, mut audience) = if target_exits {
            (
                ExecutionLifecycleReasonV1::TargetTeardown,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                    | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            )
        } else if endpoint_exits {
            (
                ExecutionLifecycleReasonV1::EndpointLost,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            )
        } else if creator_exits {
            (
                ExecutionLifecycleReasonV1::CreatorLost,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
            )
        } else {
            return Ok(None);
        };
        if endpoint_exits || self.pid_is_exactly_exited(offer.endpoint_pid) {
            audience &=
                !abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
        }
        if creator_exits || self.pid_is_exactly_exited(offer.creator_pid) {
            audience &=
                !abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        }
        Ok(Some((reason, audience)))
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn pid_exit_cohort_event_sequence(
        &self,
        through_index: usize,
        exiting_pids: &[u32],
        lane: ExecutionLifecycleDeliveryLaneV1,
        owner_pid: u32,
        binding_generation: u64,
    ) -> Result<u64, ExecutionLifecycleCoreErrorV1> {
        let ledger = match lane {
            ExecutionLifecycleDeliveryLaneV1::Endpoint => &self.endpoint_event_ledger,
            ExecutionLifecycleDeliveryLaneV1::Creator => &self.creator_event_ledger,
        };
        let owner_index = abi::proc::pid_slot_v1(owner_pid);
        if owner_index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        let base = match ledger[owner_index] {
            None => 0,
            Some(entry)
                if entry.owner_pid == owner_pid
                    && entry.binding_generation == binding_generation =>
            {
                entry.watermark
            }
            Some(_) => return Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
        };
        let mut ordinal = 0_u64;
        for index in 0..=through_index {
            let slot = &self.slots[index];
            if slot.invalidation.is_some() || !is_pre_admission_phase(slot.phase) {
                continue;
            }
            let Some((_, audience)) =
                self.pid_exit_cohort_invalidation_shape(index, exiting_pids)?
            else {
                continue;
            };
            let offer = slot
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let matches_lane = match lane {
                ExecutionLifecycleDeliveryLaneV1::Endpoint => {
                    audience
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                        != 0
                        && offer.endpoint_pid == owner_pid
                        && offer.binding_generation == binding_generation
                }
                ExecutionLifecycleDeliveryLaneV1::Creator => {
                    audience
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                        != 0
                        && offer.creator_pid == owner_pid
                        && offer.binding_generation == binding_generation
                }
            };
            if matches_lane {
                ordinal = ordinal
                    .checked_add(1)
                    .ok_or(ExecutionLifecycleCoreErrorV1::SequenceExhausted)?;
            }
        }
        base.checked_add(ordinal)
            .filter(|sequence| *sequence != 0)
            .ok_or(ExecutionLifecycleCoreErrorV1::SequenceExhausted)
    }

    /// Publish a plan prepared while the same production core guard was held.
    ///
    /// Every fallible identity, generation and sequence check belongs to the
    /// prepare prefix. This suffix contains no recoverable branch and is used
    /// only after the wire records have been fixed under the outer wire lock.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn publish_prepared_pid_exit_cohort_infallible(
        &mut self,
        exiting_pids: &[u32],
        plan: &[ExecutionLifecyclePidExitSlotPlanV1; MAILBOX],
        digests: &[Option<ExecutionLifecycleInvalidationDigestSetV1>; MAILBOX],
    ) {
        for index in 0..MAILBOX {
            let ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection) = plan[index] else {
                continue;
            };
            let Some(digests) = digests[index] else {
                execution_lifecycle_pid_exit_fail_stop();
            };
            let Some(offer) = self.slots[index].offer else {
                execution_lifecycle_pid_exit_fail_stop();
            };
            if projection.slot_index != index
                || projection.slot_generation != self.slots[index].generation_counter
                || projection.offer_digest != offer.offer_digest
            {
                execution_lifecycle_pid_exit_fail_stop();
            }
            let endpoint_sequence = (projection.audience_mask
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0)
                .then_some(EventSequenceReservationV1 {
                    index: abi::proc::pid_slot_v1(offer.endpoint_pid),
                    owner_pid: offer.endpoint_pid,
                    binding_generation: offer.binding_generation,
                    sequence: projection.endpoint_event_sequence,
                });
            let creator_sequence = (projection.audience_mask
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                != 0)
                .then_some(EventSequenceReservationV1 {
                    index: abi::proc::pid_slot_v1(offer.creator_pid),
                    owner_pid: offer.creator_pid,
                    binding_generation: offer.binding_generation,
                    sequence: projection.creator_event_sequence,
                });
            let endpoint_event = endpoint_sequence.map(|reservation| RetainedEventIdentityV1 {
                delivery_generation: projection.endpoint_delivery_generation,
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.endpoint_event_digest,
                ack_digest: digests.endpoint_ack_digest,
            });
            let creator_event = creator_sequence.map(|reservation| RetainedEventIdentityV1 {
                delivery_generation: projection.creator_delivery_generation,
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.creator_event_digest,
                ack_digest: digests.creator_ack_digest,
            });
            commit_event_sequence_reservation(&mut self.endpoint_event_ledger, endpoint_sequence);
            commit_event_sequence_reservation(&mut self.creator_event_ledger, creator_sequence);
            let pending = PendingInvalidationV1 {
                reason: projection.reason,
                last_complete_transition: projection.last_complete_transition,
                target_disposition: projection.target_disposition,
                audience: projection.audience_mask,
                invalidation_generation: projection.invalidation_generation,
                endpoint_event,
                creator_event,
                endpoint_sequence,
                creator_sequence,
                digests,
            };
            let slot = &mut self.slots[index];
            slot.phase = ExecutionLifecycleSlotPhaseV1::Invalidating;
            slot.pid_exit_invalidation_context = None;
            install_invalidation(slot, index, offer, pending);
            if projection.audience_mask == 0 {
                self.terminalize_slot(index);
            } else if endpoint_sequence.is_some() {
                self.slots[index].phase =
                    ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable;
            } else {
                self.slots[index].phase =
                    ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable;
            }
        }
        for index in 0..MAILBOX {
            match plan[index] {
                ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                    prior_audience,
                    retired_audience,
                    invalidation,
                    registry_generation: _,
                    topology_sequence: _,
                } => {
                    self.retire_pid_exit_invalidation_audience_infallible(
                        index,
                        prior_audience,
                        retired_audience,
                        invalidation,
                    );
                }
                ExecutionLifecyclePidExitSlotPlanV1::ClearPostAdmission(projection) => {
                    if projection.slot_index != index
                        || !self.pid_exit_post_admission_clear_matches(projection)
                    {
                        execution_lifecycle_pid_exit_fail_stop();
                    }
                    self.terminalize_slot(index);
                }
                ExecutionLifecyclePidExitSlotPlanV1::Unchanged
                | ExecutionLifecyclePidExitSlotPlanV1::Invalidate(_) => {}
            }
        }
        for mirror in &mut self.mirrors {
            let Some(current) = mirror.admitted.as_mut() else {
                continue;
            };
            if exiting_pids.binary_search(&current.target_pid).is_ok() {
                mirror.admitted = None;
                mirror.initial_publication = None;
            } else if exiting_pids.binary_search(&current.endpoint_pid).is_ok() {
                current.state = ExecutionLifecycleMirrorStateV1::EndpointLostPostAdmission;
            }
        }
        for pid in exiting_pids.iter().copied() {
            let index = abi::proc::pid_slot_v1(pid);
            self.pid_exit_gates[index] = ExecutionLifecyclePidExitGateV1::ExitedExact { pid };
            #[cfg(test)]
            {
                self.pid_exit_prior_gates[index] = ExecutionLifecyclePidExitGateV1::Empty;
            }
        }
        for pid in exiting_pids.iter().copied() {
            self.release_exited_creator_history(pid);
        }
    }

    #[cfg(test)]
    fn reserve_pid_exit_cohort(
        &mut self,
        pids: &[u32],
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if self.pid_exit_reserved_len != 0 {
            return Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy);
        }
        self.preflight_pid_exit_cohort(pids)?;
        for (offset, pid) in pids.iter().copied().enumerate() {
            let index = abi::proc::pid_slot_v1(pid);
            self.pid_exit_prior_gates[index] = self.pid_exit_gates[index];
            self.pid_exit_reserved_order[offset] = index as u16;
            self.pid_exit_gates[index] = ExecutionLifecyclePidExitGateV1::Reserved { pid };
        }
        self.pid_exit_reserved_len = pids.len();
        Ok(())
    }

    #[cfg(test)]
    fn abort_pid_exit_cohort(&mut self) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if self.pid_exit_reserved_len == 0 || self.pid_exit_reserved_len > PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        for offset in 0..self.pid_exit_reserved_len {
            let index = usize::from(self.pid_exit_reserved_order[offset]);
            if index >= PID_SLOTS
                || !matches!(
                    self.pid_exit_gates[index],
                    ExecutionLifecyclePidExitGateV1::Reserved { pid }
                        if abi::proc::pid_slot_v1(pid) == index
                )
            {
                return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
            }
        }
        let mut offset = self.pid_exit_reserved_len;
        while offset != 0 {
            offset -= 1;
            let index = usize::from(self.pid_exit_reserved_order[offset]);
            self.pid_exit_gates[index] = self.pid_exit_prior_gates[index];
            self.pid_exit_prior_gates[index] = ExecutionLifecyclePidExitGateV1::Empty;
            self.pid_exit_reserved_order[offset] = 0;
        }
        self.pid_exit_reserved_len = 0;
        Ok(())
    }

    #[cfg(test)]
    fn reserved_pid_exit_cohort_matches(&self, pids: &[u32]) -> bool {
        self.pid_exit_reserved_len == pids.len()
            && !pids.is_empty()
            && pids.iter().copied().enumerate().all(|(offset, pid)| {
                let index = abi::proc::pid_slot_v1(pid);
                index < PID_SLOTS
                    && usize::from(self.pid_exit_reserved_order[offset]) == index
                    && self.pid_exit_gates[index]
                        == (ExecutionLifecyclePidExitGateV1::Reserved { pid })
            })
    }

    #[cfg(test)]
    fn preflight_pid_exit_cohort(&self, pids: &[u32]) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if pids.is_empty() {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        for (offset, pid) in pids.iter().copied().enumerate() {
            if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
                return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
            }
            if offset != 0 && pids[offset - 1] >= pid {
                return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
            }
            let index = abi::proc::pid_slot_v1(pid);
            if index >= PID_SLOTS {
                return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
            }
            if pids[..offset]
                .iter()
                .any(|prior| abi::proc::pid_slot_v1(*prior) == index)
            {
                return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
            }
            match self.pid_exit_gates[index] {
                ExecutionLifecyclePidExitGateV1::Reserved { .. } => {
                    return Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy);
                }
                ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited } if exited == pid => {
                    return Err(ExecutionLifecycleCoreErrorV1::PidExitAlreadyCommitted);
                }
                ExecutionLifecyclePidExitGateV1::ExitedExact { pid: exited }
                    if abi::proc::pid_generation_v1(pid) < abi::proc::pid_generation_v1(exited) =>
                {
                    return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
                }
                ExecutionLifecyclePidExitGateV1::Empty
                | ExecutionLifecyclePidExitGateV1::ExitedExact { .. } => {}
            }
        }
        for index in 0..MAILBOX {
            let Some((_, audience, _)) = self.pid_exit_cohort_invalidation_spec(index, pids)?
            else {
                continue;
            };
            let slot = &self.slots[index];
            let offer = slot
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            checked_next(slot.invalidation_counter)?;
            if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0
            {
                checked_next(slot.endpoint_delivery_counter)?;
                self.preflight_pid_exit_cohort_event_sequence(
                    index,
                    pids,
                    ExecutionLifecycleDeliveryLaneV1::Endpoint,
                    offer.endpoint_pid,
                    offer.binding_generation,
                )?;
            }
            if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                != 0
            {
                checked_next(slot.creator_delivery_counter)?;
                self.preflight_pid_exit_cohort_event_sequence(
                    index,
                    pids,
                    ExecutionLifecycleDeliveryLaneV1::Creator,
                    offer.creator_pid,
                    offer.binding_generation,
                )?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn preflight_pid_exit_cohort_event_sequence(
        &self,
        through_index: usize,
        exiting_pids: &[u32],
        lane: ExecutionLifecycleDeliveryLaneV1,
        owner_pid: u32,
        binding_generation: u64,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let ledger = match lane {
            ExecutionLifecycleDeliveryLaneV1::Endpoint => &self.endpoint_event_ledger,
            ExecutionLifecycleDeliveryLaneV1::Creator => &self.creator_event_ledger,
        };
        let owner_index = abi::proc::pid_slot_v1(owner_pid);
        if owner_index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        let base = match ledger[owner_index] {
            None => 0,
            Some(entry)
                if entry.owner_pid == owner_pid
                    && entry.binding_generation == binding_generation =>
            {
                entry.watermark
            }
            Some(_) => return Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
        };
        let mut ordinal = 0_u64;
        for index in 0..=through_index {
            let Some((_, audience, _)) =
                self.pid_exit_cohort_invalidation_spec(index, exiting_pids)?
            else {
                continue;
            };
            let offer = self.slots[index]
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let matches_lane = match lane {
                ExecutionLifecycleDeliveryLaneV1::Endpoint => {
                    audience
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                        != 0
                        && offer.endpoint_pid == owner_pid
                        && offer.binding_generation == binding_generation
                }
                ExecutionLifecycleDeliveryLaneV1::Creator => {
                    audience
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                        != 0
                        && offer.creator_pid == owner_pid
                        && offer.binding_generation == binding_generation
                }
            };
            if matches_lane {
                ordinal = ordinal
                    .checked_add(1)
                    .ok_or(ExecutionLifecycleCoreErrorV1::SequenceExhausted)?;
            }
        }
        base.checked_add(ordinal)
            .filter(|sequence| *sequence != 0)
            .ok_or(ExecutionLifecycleCoreErrorV1::SequenceExhausted)?;
        Ok(())
    }

    #[cfg(test)]
    fn pid_exit_cohort_invalidation_spec(
        &self,
        index: usize,
        exiting_pids: &[u32],
    ) -> Result<
        Option<(
            ExecutionLifecycleReasonV1,
            u16,
            ExecutionLifecycleInvalidationDigestSetV1,
        )>,
        ExecutionLifecycleCoreErrorV1,
    > {
        let slot = self
            .slots
            .get(index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let Some(offer) = slot.offer else {
            return Ok(None);
        };
        let target_exits = exiting_pids.binary_search(&offer.target_pid).is_ok();
        let endpoint_exits = exiting_pids.binary_search(&offer.endpoint_pid).is_ok();
        let creator_exits = exiting_pids.binary_search(&offer.creator_pid).is_ok();
        if thread_clone_closed_child_exit_v1(
            offer.operation,
            slot.phase,
            target_exits,
            endpoint_exits,
            creator_exits,
        ) {
            return Ok(None);
        }
        let (reason, mut audience) = if target_exits {
            (
                ExecutionLifecycleReasonV1::TargetTeardown,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                    | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            )
        } else if endpoint_exits {
            (
                ExecutionLifecycleReasonV1::EndpointLost,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            )
        } else if creator_exits {
            (
                ExecutionLifecycleReasonV1::CreatorLost,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
            )
        } else {
            return Ok(None);
        };
        if endpoint_exits || self.pid_is_exactly_exited(offer.endpoint_pid) {
            audience &=
                !abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
        }
        if creator_exits || self.pid_is_exactly_exited(offer.creator_pid) {
            audience &=
                !abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        }
        if slot.invalidation.is_some() {
            return Ok(None);
        }
        if is_post_admission_phase(slot.phase) {
            return Ok(None);
        }
        if !is_pre_admission_phase(slot.phase) {
            return Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition);
        }
        let context = slot
            .pid_exit_invalidation_context
            .ok_or(ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable)?;
        if context.slot_generation != slot.generation_counter
            || context.offer_digest != offer.offer_digest
            || context.phase != slot.phase
            || context.permit_digest
                != slot
                    .permit
                    .map_or(Digest256::zero(), |permit| permit.permit_digest)
        {
            return Err(ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable);
        }
        let digests = match reason {
            ExecutionLifecycleReasonV1::EndpointLost => context.endpoint_lost,
            ExecutionLifecycleReasonV1::CreatorLost => context.creator_lost,
            ExecutionLifecycleReasonV1::TargetTeardown => context.target_teardown,
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        validate_nonzero_digests(&[
            digests.invalidation_digest,
            digests.endpoint_event_digest,
            digests.endpoint_ack_digest,
            digests.creator_event_digest,
            digests.creator_ack_digest,
        ])?;
        Ok(Some((reason, audience, digests)))
    }

    #[cfg(test)]
    fn commit_pid_exit_cohort(
        &mut self,
        exiting_pids: &[u32],
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        self.preflight_reserved_pid_exit_cohort(exiting_pids)?;
        for index in 0..MAILBOX {
            let Some((reason, audience, digests)) =
                self.pid_exit_cohort_invalidation_spec(index, exiting_pids)?
            else {
                continue;
            };
            let offer = self.slots[index]
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let invalidation_generation = checked_next(self.slots[index].invalidation_counter)?;
            let endpoint_sequence = if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0
            {
                Some(self.reserve_endpoint_event_sequence(
                    offer.endpoint_pid,
                    offer.binding_generation,
                )?)
            } else {
                None
            };
            let creator_sequence =
                if audience
                    & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                    != 0
                {
                    Some(self.reserve_creator_event_sequence(
                        offer.creator_pid,
                        offer.binding_generation,
                    )?)
                } else {
                    None
                };
            let endpoint_event = endpoint_sequence.map(|reservation| RetainedEventIdentityV1 {
                delivery_generation: checked_next(self.slots[index].endpoint_delivery_counter)
                    .expect("PID-exit preflight reserved endpoint delivery generation"),
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.endpoint_event_digest,
                ack_digest: digests.endpoint_ack_digest,
            });
            let creator_event = creator_sequence.map(|reservation| RetainedEventIdentityV1 {
                delivery_generation: checked_next(self.slots[index].creator_delivery_counter)
                    .expect("PID-exit preflight reserved creator delivery generation"),
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.creator_event_digest,
                ack_digest: digests.creator_ack_digest,
            });
            commit_event_sequence_reservation(&mut self.endpoint_event_ledger, endpoint_sequence);
            commit_event_sequence_reservation(&mut self.creator_event_ledger, creator_sequence);
            let pending = PendingInvalidationV1 {
                reason,
                last_complete_transition: last_complete_transition_for_phase(
                    self.slots[index].phase,
                )?,
                target_disposition: invalidation_target_disposition(reason)?,
                audience,
                invalidation_generation,
                endpoint_event,
                creator_event,
                endpoint_sequence,
                creator_sequence,
                digests,
            };
            let slot = &mut self.slots[index];
            slot.phase = ExecutionLifecycleSlotPhaseV1::Invalidating;
            slot.pid_exit_invalidation_context = None;
            install_invalidation(slot, index, offer, pending);
            if audience == 0 {
                self.terminalize_slot(index);
            } else if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0
            {
                self.slots[index].phase =
                    ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable;
            } else {
                self.slots[index].phase =
                    ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable;
            }
        }
        for index in 0..MAILBOX {
            let Some(offer) = self.slots[index].offer else {
                continue;
            };
            if self.slots[index].invalidation.is_some() {
                let mut retired_audience = 0;
                if exiting_pids.binary_search(&offer.endpoint_pid).is_ok()
                    || self.pid_is_exactly_exited(offer.endpoint_pid)
                {
                    retired_audience |=
                        abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
                }
                if exiting_pids.binary_search(&offer.creator_pid).is_ok()
                    || self.pid_is_exactly_exited(offer.creator_pid)
                {
                    retired_audience |=
                        abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
                }
                retired_audience &= self.slots[index].invalidation_audience;
                if retired_audience != 0 {
                    let prior_audience = self.slots[index].invalidation_audience;
                    let invalidation = self.slots[index]
                        .invalidation
                        .expect("existing invalidation was checked above");
                    self.retire_pid_exit_invalidation_audience_infallible(
                        index,
                        prior_audience,
                        retired_audience,
                        invalidation,
                    );
                }
            } else if is_post_admission_phase(self.slots[index].phase)
                && (exiting_pids.binary_search(&offer.creator_pid).is_ok()
                    || exiting_pids.binary_search(&offer.target_pid).is_ok())
            {
                self.terminalize_slot(index);
            }
        }
        for mirror in &mut self.mirrors {
            let Some(current) = mirror.admitted.as_mut() else {
                continue;
            };
            if exiting_pids.binary_search(&current.target_pid).is_ok() {
                mirror.admitted = None;
                mirror.initial_publication = None;
            } else if exiting_pids.binary_search(&current.endpoint_pid).is_ok() {
                current.state = ExecutionLifecycleMirrorStateV1::EndpointLostPostAdmission;
            }
        }
        for pid in exiting_pids.iter().copied() {
            let index = abi::proc::pid_slot_v1(pid);
            self.pid_exit_gates[index] = ExecutionLifecyclePidExitGateV1::ExitedExact { pid };
            self.pid_exit_prior_gates[index] = ExecutionLifecyclePidExitGateV1::Empty;
        }
        for pid in exiting_pids.iter().copied() {
            self.release_exited_creator_history(pid);
        }
        for offset in 0..self.pid_exit_reserved_len {
            self.pid_exit_reserved_order[offset] = 0;
        }
        self.pid_exit_reserved_len = 0;
        Ok(())
    }

    #[cfg(test)]
    fn preflight_reserved_pid_exit_cohort(
        &self,
        exiting_pids: &[u32],
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if exiting_pids.is_empty() {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        if !self.reserved_pid_exit_cohort_matches(exiting_pids) {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        for (offset, pid) in exiting_pids.iter().copied().enumerate() {
            if !abi::proc::exact_pid_identity_is_valid_v1(pid)
                || (offset != 0 && exiting_pids[offset - 1] >= pid)
            {
                return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
            }
            let index = abi::proc::pid_slot_v1(pid);
            if index >= PID_SLOTS
                || exiting_pids[..offset]
                    .iter()
                    .any(|prior| abi::proc::pid_slot_v1(*prior) == index)
                || self.pid_exit_gates[index] != (ExecutionLifecyclePidExitGateV1::Reserved { pid })
            {
                return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
            }
        }
        for index in 0..MAILBOX {
            let Some((_, audience, _)) =
                self.pid_exit_cohort_invalidation_spec(index, exiting_pids)?
            else {
                continue;
            };
            let slot = &self.slots[index];
            let offer = slot
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            checked_next(slot.invalidation_counter)?;
            if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                != 0
            {
                checked_next(slot.endpoint_delivery_counter)?;
                self.preflight_pid_exit_cohort_event_sequence(
                    index,
                    exiting_pids,
                    ExecutionLifecycleDeliveryLaneV1::Endpoint,
                    offer.endpoint_pid,
                    offer.binding_generation,
                )?;
            }
            if audience
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                != 0
            {
                checked_next(slot.creator_delivery_counter)?;
                self.preflight_pid_exit_cohort_event_sequence(
                    index,
                    exiting_pids,
                    ExecutionLifecycleDeliveryLaneV1::Creator,
                    offer.creator_pid,
                    offer.binding_generation,
                )?;
            }
        }
        Ok(())
    }

    fn pid_is_exactly_exited(&self, pid: u32) -> bool {
        let index = abi::proc::pid_slot_v1(pid);
        index < PID_SLOTS
            && self.pid_exit_gates[index] == ExecutionLifecyclePidExitGateV1::ExitedExact { pid }
    }

    fn reserve_endpoint_event_sequence(
        &self,
        endpoint_pid: u32,
        binding_generation: u64,
    ) -> Result<EventSequenceReservationV1, ExecutionLifecycleCoreErrorV1> {
        reserve_event_sequence(
            &self.endpoint_event_ledger,
            endpoint_pid,
            binding_generation,
        )
    }

    fn reserve_creator_event_sequence(
        &self,
        creator_pid: u32,
        binding_generation: u64,
    ) -> Result<EventSequenceReservationV1, ExecutionLifecycleCoreErrorV1> {
        reserve_event_sequence(&self.creator_event_ledger, creator_pid, binding_generation)
    }

    pub(crate) fn reserve_initial_process_offer(
        &mut self,
        offer: ExecutionLifecycleOfferFactsV1,
    ) -> Result<
        ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        if offer.operation != ExecutionLifecycleOperationV1::InitialProcess {
            return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
        }
        self.reserve_offer(offer)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The Kernel-built clone offer, reserved at the parent's capture. The
    /// creator is the parked parent itself (Kernel-internal creator lane).
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn reserve_thread_clone_offer(
        &mut self,
        offer: ExecutionLifecycleOfferFactsV1,
    ) -> Result<
        ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        if offer.operation != ExecutionLifecycleOperationV1::ThreadClone {
            return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
        }
        self.reserve_offer(offer)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The sequence a Kernel-built offer of this creator must carry next.
    /// Read-only: only the offer reservation records the replay entry.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn next_creator_operation_sequence(
        &self,
        creator_pid: u32,
        binding_generation: u64,
    ) -> Result<u64, ExecutionLifecycleCoreErrorV1> {
        validate_endpoint_identity(creator_pid, binding_generation)?;
        let index = abi::proc::pid_slot_v1(creator_pid);
        if index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        match self.creator_replay[index] {
            None => Ok(1),
            Some(entry)
                if entry.creator_pid == creator_pid
                    && entry.binding_generation == binding_generation =>
            {
                checked_next(entry.operation_sequence)
            }
            Some(_) => Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
        }
    }

    fn reserve_offer(
        &mut self,
        offer: ExecutionLifecycleOfferFactsV1,
    ) -> Result<
        ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        validate_offer(offer)?;
        let creator_index = abi::proc::pid_slot_v1(offer.creator_pid);
        let target_index = abi::proc::pid_slot_v1(offer.target_pid);
        if creator_index >= PID_SLOTS || target_index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        self.ensure_pid_is_not_exiting(offer.creator_pid)?;
        self.ensure_pid_is_not_exiting(offer.target_pid)?;
        self.ensure_pid_is_not_exiting(offer.endpoint_pid)?;
        self.classify_offer_replay(offer, creator_index)?;
        if self.mirrors[target_index].admitted.is_some()
            || self.slots.iter().any(|slot| {
                slot.offer
                    .is_some_and(|current| current.target_pid == offer.target_pid)
            })
        {
            return Err(ExecutionLifecycleCoreErrorV1::TargetBusy);
        }
        let endpoint_sequence =
            self.reserve_endpoint_event_sequence(offer.endpoint_pid, offer.binding_generation)?;

        let mut selected = None;
        let mut saw_exhausted = false;
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.phase != ExecutionLifecycleSlotPhaseV1::Empty {
                continue;
            }
            if slot.generation_counter == u64::MAX || slot.endpoint_delivery_counter == u64::MAX {
                saw_exhausted = true;
                continue;
            }
            selected = Some(index);
            break;
        }
        let Some(index) = selected else {
            return Err(if saw_exhausted && self.occupied_slots() < MAILBOX {
                ExecutionLifecycleCoreErrorV1::SequenceExhausted
            } else {
                ExecutionLifecycleCoreErrorV1::CapacityExhausted
            });
        };
        let slot_generation = checked_next(self.slots[index].generation_counter)?;
        let endpoint_delivery_generation =
            checked_next(self.slots[index].endpoint_delivery_counter)?;
        self.slots[index].offer = Some(offer);
        self.slots[index].phase = ExecutionLifecycleSlotPhaseV1::OfferReserved;
        Ok(ExecutionLifecycleOfferReservationClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index,
                generation: slot_generation,
            },
            endpoint_delivery_generation,
            endpoint_sequence,
            creator_index,
            armed: true,
        })
    }

    fn classify_offer_replay(
        &self,
        offer: ExecutionLifecycleOfferFactsV1,
        creator_index: usize,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        for slot in &self.slots {
            if let Some(current) = slot.offer
                && current.creator_pid == offer.creator_pid
                && current.binding_generation == offer.binding_generation
                && current.operation_sequence == offer.operation_sequence
            {
                return Err(if current == offer {
                    ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
                } else {
                    ExecutionLifecycleCoreErrorV1::WrongDigest
                });
            }
            if let Some(tombstone) = slot.tombstone
                && tombstone.creator_pid == offer.creator_pid
                && tombstone.binding_generation == offer.binding_generation
                && tombstone.operation_sequence == offer.operation_sequence
            {
                return Err(if tombstone.offer_matches(offer) {
                    ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
                } else {
                    ExecutionLifecycleCoreErrorV1::WrongDigest
                });
            }
        }
        match self.creator_replay[creator_index] {
            None if offer.operation_sequence == 1 => Ok(()),
            None => Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition),
            Some(entry)
                if entry.creator_pid == offer.creator_pid
                    && entry.binding_generation == offer.binding_generation =>
            {
                if offer.operation_sequence == entry.operation_sequence {
                    Err(
                        if offer.operation == entry.operation
                            && offer.creation_transaction_generation
                                == entry.creation_transaction_generation
                            && offer.creation_endpoint_pid == entry.creation_endpoint_pid
                            && offer.creation_endpoint_binding_generation
                                == entry.creation_endpoint_binding_generation
                            && offer.creation_registration_nonce
                                == entry.creation_registration_nonce
                            && offer.creation_registration_digest
                                == entry.creation_registration_digest
                            && offer.correlation_nonce == entry.correlation_nonce
                            && offer.offer_digest == entry.offer_digest
                        {
                            ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
                        } else {
                            ExecutionLifecycleCoreErrorV1::WrongDigest
                        },
                    )
                } else if offer.operation_sequence < entry.operation_sequence {
                    Err(ExecutionLifecycleCoreErrorV1::StaleReplay)
                } else if entry.operation_sequence == u64::MAX {
                    Err(ExecutionLifecycleCoreErrorV1::SequenceExhausted)
                } else if offer.operation_sequence != entry.operation_sequence + 1 {
                    Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition)
                } else {
                    Ok(())
                }
            }
            Some(_) => Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
        }
    }

    pub(crate) fn claim_endpoint_event(
        &mut self,
        endpoint_pid: u32,
        binding_generation: u64,
    ) -> Result<
        ExecutionLifecycleEndpointDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        validate_endpoint_identity(endpoint_pid, binding_generation)?;
        let mut selected: Option<(usize, u64)> = None;
        for index in 0..MAILBOX {
            let slot = &self.slots[index];
            let Some(offer) = slot.offer else {
                continue;
            };
            if offer.endpoint_pid != endpoint_pid || offer.binding_generation != binding_generation
            {
                continue;
            }
            let Some(event_sequence) = endpoint_available_event_sequence(slot) else {
                continue;
            };
            if selected.is_none_or(|current| (event_sequence, index) < (current.1, current.0)) {
                selected = Some((index, event_sequence));
            }
        }
        let Some((index, _)) = selected else {
            return Err(ExecutionLifecycleCoreErrorV1::EmptyQueue);
        };
        let slot = &self.slots[index];
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let (event_kind, available, delivering, event) = match slot.phase {
            ExecutionLifecycleSlotPhaseV1::OfferAvailable => (
                ExecutionLifecycleEventKindV1::Offer,
                ExecutionLifecycleSlotPhaseV1::OfferAvailable,
                ExecutionLifecycleSlotPhaseV1::OfferDelivering,
                slot.endpoint_offer_event
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?,
            ),
            ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable => {
                let invalidation = slot
                    .invalidation
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
                (
                    ExecutionLifecycleEventKindV1::Invalidation,
                    ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable,
                    ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivering,
                    invalidation_endpoint_event(invalidation),
                )
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        let projection = delivery_projection(
            ExecutionLifecycleDeliveryLaneV1::Endpoint,
            event_kind,
            index,
            slot.generation_counter,
            event,
            offer,
            (event_kind == ExecutionLifecycleEventKindV1::Offer).then_some(offer.policy_envelope),
            None,
        );
        self.slots[index].phase = delivering;
        Ok(ExecutionLifecycleEndpointDeliveryClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index,
                generation: projection.slot_generation,
            },
            projection,
            available,
            delivering,
            armed: true,
        })
    }

    pub(crate) fn begin_permit_decision(
        &mut self,
        endpoint_pid: u32,
        decision: ExecutionLifecyclePermitDecisionFactsV1,
    ) -> Result<
        ExecutionLifecycleEndpointDecisionClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        validate_permit_decision_shape(decision)?;
        let slot = self
            .slots
            .get_mut(decision.slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.offer.is_none() {
            return Err(classify_terminal_decision(slot, decision)
                .unwrap_or(ExecutionLifecycleCoreErrorV1::StateMismatch));
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.phase != ExecutionLifecycleSlotPhaseV1::OfferDelivered {
            if slot.invalidation.is_some() && decision_matches_offer_event(slot, offer, decision) {
                return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
            }
            return Err(
                if slot.decision_digest == decision.decision_digest
                    && !decision.decision_digest.is_zero()
                {
                    ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
                } else {
                    ExecutionLifecycleCoreErrorV1::StateMismatch
                },
            );
        }
        validate_decision_identity(slot, offer, endpoint_pid, decision)?;
        let permit_generation = checked_next(slot.permit_counter)?;
        let creator_delivery_generation = checked_next(slot.creator_delivery_counter)?;
        let creator_sequence =
            self.reserve_creator_event_sequence(offer.creator_pid, offer.binding_generation)?;
        let slot = &mut self.slots[decision.slot_index];
        slot.phase = ExecutionLifecycleSlotPhaseV1::PolicyDecisionApplying;
        slot.mechanism_plan = Some(decision.mechanism_plan);
        slot.decision_digest = decision.decision_digest;
        Ok(ExecutionLifecycleEndpointDecisionClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: decision.slot_index,
                generation: decision.slot_generation,
            },
            permit_generation,
            creator_delivery_generation,
            creator_sequence,
            armed: true,
        })
    }

    pub(crate) fn begin_endpoint_rejection(
        &mut self,
        endpoint_pid: u32,
        decision: ExecutionLifecycleRejectDecisionFactsV1,
    ) -> Result<
        ExecutionLifecycleEndpointRejectionClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        validate_reject_decision_shape(decision)?;
        let slot = self
            .slots
            .get(decision.slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.offer.is_none() {
            return Err(classify_terminal_rejection(slot, decision)
                .unwrap_or(ExecutionLifecycleCoreErrorV1::StateMismatch));
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.phase != ExecutionLifecycleSlotPhaseV1::OfferDelivered {
            if rejection_matches_offer_event(slot, offer, decision) {
                if slot.decision_digest == decision.decision_digest
                    && slot.invalidation.is_some_and(|invalidation| {
                        invalidation.reason == decision.reason
                            && invalidation.target_disposition == decision.target_disposition
                    })
                {
                    return Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay);
                }
                if !slot.decision_digest.is_zero() {
                    return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
                }
                if slot.invalidation.is_some() {
                    return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
                }
            }
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        validate_rejection_identity(slot, offer, endpoint_pid, decision)?;

        let invalidation_generation = checked_next(slot.invalidation_counter)?;
        let endpoint_delivery_generation = checked_next(slot.endpoint_delivery_counter)?;
        let creator_delivery_generation = checked_next(slot.creator_delivery_counter)?;
        let prior_decision_digest = slot.decision_digest;
        let endpoint_sequence =
            self.reserve_endpoint_event_sequence(offer.endpoint_pid, offer.binding_generation)?;
        let creator_sequence =
            self.reserve_creator_event_sequence(offer.creator_pid, offer.binding_generation)?;
        let projection = ExecutionLifecycleInvalidationIdentityProjectionV1 {
            reason: decision.reason,
            last_complete_transition: ExecutionLifecycleLastTransitionV1::OfferDelivered,
            target_disposition: decision.target_disposition,
            audience_mask:
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                    | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            slot_index: decision.slot_index,
            creator_pid: offer.creator_pid,
            target_pid: offer.target_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: slot.generation_counter,
            binding_generation: offer.binding_generation,
            endpoint_delivery_generation,
            creator_delivery_generation,
            endpoint_event_sequence: endpoint_sequence.sequence,
            creator_event_sequence: creator_sequence.sequence,
            invalidation_generation,
            target_root: offer.target_root,
            target_address_space_incarnation: offer.target_address_space_incarnation,
            target_address_revision: offer.target_address_revision,
            offer_digest: offer.offer_digest,
            permit_digest: Digest256::zero(),
            registry_generation: 0,
            topology_sequence: 0,
            acceptance_eligible: false,
            release_proof: false,
        };
        let slot = &mut self.slots[decision.slot_index];
        slot.phase = ExecutionLifecycleSlotPhaseV1::Invalidating;
        slot.decision_digest = decision.decision_digest;
        Ok(ExecutionLifecycleEndpointRejectionClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: decision.slot_index,
                generation: decision.slot_generation,
            },
            prior_decision_digest,
            decision_digest: decision.decision_digest,
            endpoint_sequence,
            creator_sequence,
            projection,
            armed: true,
        })
    }

    pub(crate) fn claim_creator_event(
        &mut self,
        creator_pid: u32,
        binding_generation: u64,
    ) -> Result<
        ExecutionLifecycleCreatorDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
        }
        let mut selected: Option<(usize, u64)> = None;
        for index in 0..MAILBOX {
            let slot = &self.slots[index];
            let Some(offer) = slot.offer else {
                continue;
            };
            if offer.creator_pid != creator_pid || offer.binding_generation != binding_generation {
                continue;
            }
            let Some(event_sequence) = creator_available_event_sequence(slot) else {
                continue;
            };
            if selected.is_none_or(|current| (event_sequence, index) < (current.1, current.0)) {
                selected = Some((index, event_sequence));
            }
        }
        let Some((index, _)) = selected else {
            return Err(ExecutionLifecycleCoreErrorV1::EmptyQueue);
        };
        let slot = &self.slots[index];
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let (kind, available, delivering, event, plan) = match slot.phase {
            ExecutionLifecycleSlotPhaseV1::PermitAvailable => (
                ExecutionLifecycleEventKindV1::Permit,
                ExecutionLifecycleSlotPhaseV1::PermitAvailable,
                ExecutionLifecycleSlotPhaseV1::PermitDelivering,
                slot.creator_permit_event
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?,
                slot.mechanism_plan,
            ),
            ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable => (
                ExecutionLifecycleEventKindV1::AdmittedReceipt,
                ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable,
                ExecutionLifecycleSlotPhaseV1::AdmissionDelivering,
                slot.creator_admitted_event
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?,
                None,
            ),
            ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable => {
                let invalidation = slot
                    .invalidation
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
                (
                    ExecutionLifecycleEventKindV1::Invalidation,
                    ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable,
                    ExecutionLifecycleSlotPhaseV1::InvalidationCreatorDelivering,
                    invalidation_creator_event(invalidation),
                    None,
                )
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        let projection = delivery_projection(
            ExecutionLifecycleDeliveryLaneV1::Creator,
            kind,
            index,
            slot.generation_counter,
            event,
            offer,
            None,
            plan,
        );
        self.slots[index].phase = delivering;
        Ok(ExecutionLifecycleCreatorDeliveryClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index,
                generation: projection.slot_generation,
            },
            projection,
            available,
            delivering,
            armed: true,
        })
    }

    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 deliberately exposes no syscall-632 dynamic initial-image commit"
        )
    )]
    pub(crate) fn begin_commit(
        &mut self,
        creator_pid: u32,
        permit: ExecutionLifecyclePermitProjectionV1,
    ) -> Result<
        ExecutionLifecycleCommitClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        self.ensure_pid_is_not_exiting(creator_pid)?;
        self.ensure_pid_is_not_exiting(permit.target_pid)?;
        self.ensure_pid_is_not_exiting(permit.endpoint_pid)?;
        let slot = self
            .slots
            .get(permit.slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.offer.is_none() {
            let prospective = terminal_commit_projection(slot, creator_pid, permit)?;
            return Ok(ExecutionLifecycleCommitClaimV1 {
                core: self,
                key: SlotKeyV1 {
                    index: permit.slot_index,
                    generation: permit.slot_generation,
                },
                mirror_index: abi::proc::pid_slot_v1(permit.target_pid),
                mirror_generation: prospective.commit.admitted_mirror_generation,
                creator_delivery_generation: prospective.creator_delivery_generation,
                creator_sequence: None,
                permit,
                projection: prospective.commit,
                terminal_replay: true,
                creator_event_sequence: prospective.creator_event_sequence,
                armed: true,
            });
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.phase != ExecutionLifecycleSlotPhaseV1::PermitDelivered {
            if slot.invalidation.is_some() && slot.permit == Some(permit) {
                return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
            }
            return Err(if slot.permit == Some(permit) {
                ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
            } else {
                ExecutionLifecycleCoreErrorV1::StateMismatch
            });
        }
        validate_permit_identity(slot, offer, creator_pid, permit)?;
        let mirror_index = abi::proc::pid_slot_v1(offer.target_pid);
        if mirror_index >= PID_SLOTS {
            return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
        }
        if self.mirrors[mirror_index].admitted.is_some() {
            return Err(ExecutionLifecycleCoreErrorV1::TargetBusy);
        }
        let mirror_generation = checked_next(self.mirrors[mirror_index].generation_counter)?;
        let creator_delivery_generation = checked_next(slot.creator_delivery_counter)?;
        let creator_sequence =
            self.reserve_creator_event_sequence(offer.creator_pid, offer.binding_generation)?;
        let projection = ExecutionLifecycleCommitProjectionV1 {
            permit,
            target_pid: offer.target_pid,
            target_root: offer.target_root,
            target_address_space_incarnation: offer.target_address_space_incarnation,
            target_address_revision: offer.target_address_revision,
            creation_transaction_generation: offer.creation_transaction_generation,
            creation_endpoint_pid: offer.creation_endpoint_pid,
            creation_endpoint_binding_generation: offer.creation_endpoint_binding_generation,
            creation_registration_nonce: offer.creation_registration_nonce,
            creation_registration_digest: offer.creation_registration_digest,
            admitted_mirror_generation: mirror_generation,
            acceptance_eligible: false,
            release_proof: false,
        };
        let slot = &mut self.slots[permit.slot_index];
        slot.phase = ExecutionLifecycleSlotPhaseV1::CommitConsuming;
        Ok(ExecutionLifecycleCommitClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: permit.slot_index,
                generation: permit.slot_generation,
            },
            mirror_index,
            mirror_generation,
            creator_delivery_generation,
            creator_sequence: Some(creator_sequence),
            permit,
            projection,
            terminal_replay: false,
            creator_event_sequence: creator_sequence.sequence,
            armed: true,
        })
    }

    pub(crate) fn expected_creator_ack(
        &self,
        slot_index: usize,
    ) -> Result<ExecutionLifecycleAckProjectionV1, ExecutionLifecycleCoreErrorV1> {
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let (kind, payload, event, ack, delivery) = match slot.phase {
            ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered => {
                let event = slot
                    .creator_admitted_event
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
                (
                    ExecutionLifecycleEventKindV1::AdmittedReceipt,
                    event.payload_digest,
                    event.event_digest,
                    event.ack_digest,
                    event.delivery_generation,
                )
            }
            ExecutionLifecycleSlotPhaseV1::InvalidationCreatorDelivered => {
                let invalidation = slot
                    .invalidation
                    .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
                (
                    ExecutionLifecycleEventKindV1::Invalidation,
                    invalidation_creator_event(invalidation).payload_digest,
                    invalidation_creator_event(invalidation).event_digest,
                    invalidation_creator_event(invalidation).ack_digest,
                    invalidation_creator_event(invalidation).delivery_generation,
                )
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        Ok(ExecutionLifecycleAckProjectionV1 {
            lane: ExecutionLifecycleDeliveryLaneV1::Creator,
            event_kind: kind,
            slot_index,
            creator_pid: offer.creator_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: slot.generation_counter,
            binding_generation: offer.binding_generation,
            delivery_generation: delivery,
            event_digest: event,
            payload_digest: payload,
            ack_digest: ack,
            acceptance_eligible: false,
            release_proof: false,
        })
    }

    pub(crate) fn begin_creator_ack(
        &mut self,
        creator_pid: u32,
        ack: ExecutionLifecycleAckProjectionV1,
    ) -> Result<
        ExecutionLifecycleCreatorAckClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        if ack.lane != ExecutionLifecycleDeliveryLaneV1::Creator {
            return Err(ExecutionLifecycleCoreErrorV1::WrongLane);
        }
        let expected = self
            .expected_creator_ack(ack.slot_index)
            .or_else(|error| self.classify_terminal_ack(ack).map_or(Err(error), Err))?;
        if creator_pid != ack.creator_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
        }
        compare_ack(ack, expected)?;
        let slot = &mut self.slots[ack.slot_index];
        let prior = slot.phase;
        slot.phase = match prior {
            ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered => {
                ExecutionLifecycleSlotPhaseV1::CreatorAcking
            }
            ExecutionLifecycleSlotPhaseV1::InvalidationCreatorDelivered => {
                ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAcking
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        Ok(ExecutionLifecycleCreatorAckClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: ack.slot_index,
                generation: ack.slot_generation,
            },
            prior,
            armed: true,
        })
    }

    fn classify_terminal_ack(
        &self,
        ack: ExecutionLifecycleAckProjectionV1,
    ) -> Option<ExecutionLifecycleCoreErrorV1> {
        let slot = self.slots.get(ack.slot_index)?;
        let Some(tombstone) = slot.tombstone else {
            return (ack.slot_generation < slot.generation_counter)
                .then_some(ExecutionLifecycleCoreErrorV1::StaleReplay);
        };
        if ack.slot_generation < tombstone.slot_generation {
            return Some(ExecutionLifecycleCoreErrorV1::StaleReplay);
        }
        if ack.slot_generation != tombstone.slot_generation {
            return None;
        }
        let event = match (ack.lane, ack.event_kind) {
            (
                ExecutionLifecycleDeliveryLaneV1::Creator,
                ExecutionLifecycleEventKindV1::AdmittedReceipt,
            ) => tombstone.creator_admitted_event,
            (
                ExecutionLifecycleDeliveryLaneV1::Creator,
                ExecutionLifecycleEventKindV1::Invalidation,
            ) => tombstone.creator_invalidation_event,
            (
                ExecutionLifecycleDeliveryLaneV1::Endpoint,
                ExecutionLifecycleEventKindV1::Invalidation,
            ) => tombstone.endpoint_invalidation_event,
            _ => return Some(ExecutionLifecycleCoreErrorV1::WrongLane),
        };
        let Some(event) = event else {
            return Some(ExecutionLifecycleCoreErrorV1::StateMismatch);
        };
        let expected = ExecutionLifecycleAckProjectionV1 {
            lane: ack.lane,
            event_kind: ack.event_kind,
            slot_index: ack.slot_index,
            creator_pid: tombstone.creator_pid,
            endpoint_pid: tombstone.endpoint_pid,
            slot_generation: tombstone.slot_generation,
            binding_generation: tombstone.binding_generation,
            delivery_generation: event.delivery_generation,
            event_digest: event.event_digest,
            payload_digest: event.payload_digest,
            ack_digest: event.ack_digest,
            acceptance_eligible: false,
            release_proof: false,
        };
        Some(match compare_ack(ack, expected) {
            Ok(()) => ExecutionLifecycleCoreErrorV1::DuplicateOrReplay,
            Err(error) => error,
        })
    }

    #[cfg(test)]
    pub(crate) fn begin_endpoint_loss_invalidation(
        &mut self,
        slot_index: usize,
        endpoint_pid: u32,
        binding_generation: u64,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<
        ExecutionLifecycleInvalidationClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        self.begin_loss_invalidation(
            slot_index,
            endpoint_pid,
            binding_generation,
            ExecutionLifecycleReasonV1::EndpointLost,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            digests,
        )
    }

    #[cfg(test)]
    fn begin_loss_invalidation(
        &mut self,
        slot_index: usize,
        endpoint_pid: u32,
        binding_generation: u64,
        reason: ExecutionLifecycleReasonV1,
        audience: u16,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<
        ExecutionLifecycleInvalidationClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        validate_nonzero_digests(&[
            digests.invalidation_digest,
            digests.endpoint_event_digest,
            digests.endpoint_ack_digest,
            digests.creator_event_digest,
            digests.creator_ack_digest,
        ])?;
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if offer.endpoint_pid != endpoint_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
        }
        if offer.binding_generation != binding_generation {
            return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
        }
        if !is_pre_admission_phase(slot.phase) {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let prior = slot.phase;
        let last_complete_transition = last_complete_transition_for_phase(prior)?;
        let target_disposition = invalidation_target_disposition(reason)?;
        let invalidation_generation = checked_next(slot.invalidation_counter)?;
        let endpoint_sequence = if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            != 0
        {
            Some(
                self.reserve_endpoint_event_sequence(offer.endpoint_pid, offer.binding_generation)?,
            )
        } else {
            None
        };
        let creator_sequence = if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
            != 0
        {
            Some(self.reserve_creator_event_sequence(offer.creator_pid, offer.binding_generation)?)
        } else {
            None
        };
        let slot = &mut self.slots[slot_index];
        let endpoint_delivery_generation = if endpoint_sequence.is_some() {
            checked_next(slot.endpoint_delivery_counter)?
        } else {
            slot.endpoint_delivery_counter
        };
        let creator_delivery_generation = if creator_sequence.is_some() {
            checked_next(slot.creator_delivery_counter)?
        } else {
            slot.creator_delivery_counter
        };
        let slot_generation = slot.generation_counter;
        let prior_decision_digest = slot.decision_digest;
        slot.phase = ExecutionLifecycleSlotPhaseV1::Invalidating;
        Ok(ExecutionLifecycleInvalidationClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: slot_index,
                generation: slot_generation,
            },
            prior,
            prior_decision_digest,
            reason,
            last_complete_transition,
            target_disposition,
            audience,
            endpoint_delivery_generation,
            creator_delivery_generation,
            invalidation_generation,
            endpoint_sequence,
            creator_sequence,
            digests,
            armed: true,
        })
    }

    #[cfg(test)]
    fn record_pending_loss_invalidation(
        &mut self,
        key: SlotKeyV1,
        delivering: ExecutionLifecycleSlotPhaseV1,
        lost_pid: u32,
        binding_generation: u64,
        reason: ExecutionLifecycleReasonV1,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[
            digests.invalidation_digest,
            digests.endpoint_event_digest,
            digests.endpoint_ack_digest,
            digests.creator_event_digest,
            digests.creator_ack_digest,
        ])?;
        let slot = self
            .slots
            .get(key.index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.generation_counter != key.generation || slot.phase != delivering {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        if !matches!(
            delivering,
            ExecutionLifecycleSlotPhaseV1::OfferDelivering
                | ExecutionLifecycleSlotPhaseV1::PermitDelivering
        ) {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let audience = match reason {
            ExecutionLifecycleReasonV1::EndpointLost => {
                if lost_pid != offer.endpoint_pid {
                    return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
                }
                if binding_generation != offer.binding_generation {
                    return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
                }
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
            }
            ExecutionLifecycleReasonV1::CreatorLost => {
                if lost_pid != offer.creator_pid {
                    return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
                }
                if binding_generation != offer.binding_generation {
                    return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
                }
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
        };
        if let Some(pending) = slot.pending_invalidation {
            return Err(
                if pending.reason == reason
                    && pending.audience == audience
                    && pending.digests == digests
                {
                    ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
                } else {
                    ExecutionLifecycleCoreErrorV1::WrongDigest
                },
            );
        }
        let invalidation_generation = checked_next(slot.invalidation_counter)?;
        let endpoint_sequence = if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            != 0
        {
            Some(
                self.reserve_endpoint_event_sequence(offer.endpoint_pid, offer.binding_generation)?,
            )
        } else {
            None
        };
        let creator_sequence = if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
            != 0
        {
            Some(self.reserve_creator_event_sequence(offer.creator_pid, offer.binding_generation)?)
        } else {
            None
        };
        let slot = &self.slots[key.index];
        let endpoint_event = match endpoint_sequence {
            Some(reservation) => Some(RetainedEventIdentityV1 {
                delivery_generation: checked_next(slot.endpoint_delivery_counter)?,
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.endpoint_event_digest,
                ack_digest: digests.endpoint_ack_digest,
            }),
            None => None,
        };
        let creator_event = match creator_sequence {
            Some(reservation) => Some(RetainedEventIdentityV1 {
                delivery_generation: checked_next(slot.creator_delivery_counter)?,
                event_sequence: reservation.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.creator_event_digest,
                ack_digest: digests.creator_ack_digest,
            }),
            None => None,
        };
        self.slots[key.index].pending_invalidation = Some(PendingInvalidationV1 {
            reason,
            last_complete_transition: last_complete_transition_for_phase(delivering)?,
            target_disposition: invalidation_target_disposition(reason)?,
            audience,
            invalidation_generation,
            endpoint_event,
            creator_event,
            endpoint_sequence,
            creator_sequence,
            digests,
        });
        Ok(())
    }

    fn settle_pending_invalidation(
        &mut self,
        key: SlotKeyV1,
        delivering: ExecutionLifecycleSlotPhaseV1,
    ) -> Result<bool, ExecutionLifecycleCoreErrorV1> {
        let slot = self
            .slots
            .get(key.index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.generation_counter != key.generation || slot.phase != delivering {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let Some(pending) = slot.pending_invalidation else {
            return Ok(false);
        };
        validate_event_sequence_reservations(
            &self.endpoint_event_ledger,
            pending.endpoint_sequence,
            &self.creator_event_ledger,
            pending.creator_sequence,
        )?;
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        self.slots[key.index].phase = ExecutionLifecycleSlotPhaseV1::Invalidating;
        commit_event_sequence_reservation(
            &mut self.endpoint_event_ledger,
            pending.endpoint_sequence,
        );
        commit_event_sequence_reservation(&mut self.creator_event_ledger, pending.creator_sequence);
        let slot = &mut self.slots[key.index];
        install_invalidation(slot, key.index, offer, pending);
        Ok(true)
    }

    pub(crate) fn publish_invalidated_exact(
        &mut self,
        invalidation: ExecutionLifecycleInvalidationProjectionV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let slot_index = invalidation.slot_index;
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.phase != ExecutionLifecycleSlotPhaseV1::Invalidated
            || slot.generation_counter != invalidation.slot_generation
            || slot.invalidation != Some(invalidation)
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let audience = slot.invalidation_audience;
        if audience == 0 {
            self.terminalize_slot(slot_index);
            return Ok(());
        }
        self.slots[slot_index].phase = if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            != 0
        {
            ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable
        } else if audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
            != 0
        {
            ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable
        } else {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        };
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn publish_invalidated(
        &mut self,
        slot_index: usize,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let invalidation = self
            .slots
            .get(slot_index)
            .and_then(|slot| slot.invalidation)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        self.publish_invalidated_exact(invalidation)
    }

    pub(crate) fn expected_endpoint_invalidation_ack(
        &self,
        slot_index: usize,
    ) -> Result<ExecutionLifecycleAckProjectionV1, ExecutionLifecycleCoreErrorV1> {
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if slot.phase != ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivered {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let invalidation = slot
            .invalidation
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let event = invalidation_endpoint_event(invalidation);
        Ok(ExecutionLifecycleAckProjectionV1 {
            lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation,
            slot_index,
            creator_pid: offer.creator_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: slot.generation_counter,
            binding_generation: offer.binding_generation,
            delivery_generation: event.delivery_generation,
            event_digest: event.event_digest,
            payload_digest: event.payload_digest,
            ack_digest: event.ack_digest,
            acceptance_eligible: false,
            release_proof: false,
        })
    }

    pub(crate) fn begin_endpoint_invalidation_ack(
        &mut self,
        endpoint_pid: u32,
        ack: ExecutionLifecycleAckProjectionV1,
    ) -> Result<
        ExecutionLifecycleEndpointInvalidationAckClaimV1<'_, MAILBOX, PID_SLOTS>,
        ExecutionLifecycleCoreErrorV1,
    > {
        if ack.lane != ExecutionLifecycleDeliveryLaneV1::Endpoint {
            return Err(ExecutionLifecycleCoreErrorV1::WrongLane);
        }
        let expected = self
            .expected_endpoint_invalidation_ack(ack.slot_index)
            .or_else(|error| self.classify_terminal_ack(ack).map_or(Err(error), Err))?;
        if endpoint_pid != ack.endpoint_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
        }
        compare_ack(ack, expected)?;
        self.slots[ack.slot_index].phase =
            ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAcking;
        Ok(ExecutionLifecycleEndpointInvalidationAckClaimV1 {
            core: self,
            key: SlotKeyV1 {
                index: ack.slot_index,
                generation: ack.slot_generation,
            },
            armed: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn mark_endpoint_lost_post_admission(
        &mut self,
        target_pid: u32,
        endpoint_pid: u32,
        binding_generation: u64,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let mirror = self
            .mirrors
            .get_mut(abi::proc::pid_slot_v1(target_pid))
            .ok_or(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange)?;
        let current = mirror
            .admitted
            .as_mut()
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        if current.target_pid != target_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
        }
        if current.endpoint_pid != endpoint_pid {
            return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
        }
        if current.binding_generation != binding_generation {
            return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
        }
        current.state = ExecutionLifecycleMirrorStateV1::EndpointLostPostAdmission;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn retire_admitted_target(
        &mut self,
        target_pid: u32,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let mirror = self
            .mirrors
            .get_mut(abi::proc::pid_slot_v1(target_pid))
            .ok_or(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange)?;
        if mirror
            .admitted
            .is_none_or(|current| current.target_pid != target_pid)
        {
            return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
        }
        mirror.admitted = None;
        mirror.initial_publication = None;
        Ok(())
    }

    fn advance_after_invalidation_ack(&mut self, index: usize, audience: u16) {
        let slot = &mut self.slots[index];
        slot.invalidation_audience &= !audience;
        if slot.invalidation_audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            != 0
        {
            slot.phase = ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable;
        } else if slot.invalidation_audience
            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
            != 0
        {
            slot.phase = ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable;
        } else {
            self.terminalize_slot(index);
        }
    }

    /// Retire exactly the audience owned by exiting PIDs without replaying a
    /// surviving delivered event as available. The retained production core
    /// lock makes the current phase part of the prepared plan's exact state;
    /// any drift is an owner invariant violation, not a recoverable fallback.
    #[cfg(any(test, target_arch = "aarch64"))]
    fn retire_pid_exit_invalidation_audience_infallible(
        &mut self,
        index: usize,
        prior_audience: u16,
        retired_audience: u16,
        invalidation: ExecutionLifecycleInvalidationProjectionV1,
    ) {
        let slot = &self.slots[index];
        if slot.invalidation != Some(invalidation) || slot.invalidation_audience != prior_audience {
            execution_lifecycle_pid_exit_fail_stop();
        }
        let next_phase = match pid_exit_phase_after_invalidation_audience_retirement(
            slot.phase,
            prior_audience,
            retired_audience,
        ) {
            Ok(next_phase) => next_phase,
            Err(_) => execution_lifecycle_pid_exit_fail_stop(),
        };
        let remaining_audience = prior_audience & !retired_audience;
        if let Some(next_phase) = next_phase {
            let slot = &mut self.slots[index];
            slot.invalidation_audience = remaining_audience;
            slot.phase = next_phase;
        } else {
            self.terminalize_slot(index);
        }
    }

    fn terminalize_slot(&mut self, index: usize) {
        let creator_pid = self.slots[index].offer.map(|offer| offer.creator_pid);
        self.terminalize_slot_authority(index);
        if let Some(creator_pid) = creator_pid
            && self.pid_is_exactly_exited(creator_pid)
        {
            self.release_exited_creator_history(creator_pid);
        }
    }

    /// An exactly exited creator never receives another lifecycle event, so
    /// its replay and creator-lane ordering history is released once no live
    /// slot still names it. A later generation of the same PID slot (a clone
    /// parent is a short-lived thread) then starts a fresh history instead of
    /// colliding with the dead owner. While a slot still names the exited
    /// creator the history stays, and that later generation stays busy.
    fn release_exited_creator_history(&mut self, creator_pid: u32) {
        if self.slots.iter().any(|slot| {
            slot.phase != ExecutionLifecycleSlotPhaseV1::Empty
                && slot
                    .offer
                    .is_some_and(|offer| offer.creator_pid == creator_pid)
        }) {
            return;
        }
        let index = abi::proc::pid_slot_v1(creator_pid);
        if index >= PID_SLOTS {
            return;
        }
        if self.creator_replay[index].is_some_and(|entry| entry.creator_pid == creator_pid) {
            self.creator_replay[index] = None;
        }
        if self.creator_event_ledger[index].is_some_and(|entry| entry.owner_pid == creator_pid) {
            self.creator_event_ledger[index] = None;
        }
    }

    fn terminalize_slot_authority(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if let Some(offer) = slot.offer {
            let invalidation = slot.invalidation;
            slot.tombstone = Some(TerminalTombstoneV1 {
                slot_generation: slot.generation_counter,
                operation: offer.operation,
                creator_pid: offer.creator_pid,
                target_pid: offer.target_pid,
                endpoint_pid: offer.endpoint_pid,
                target_root: offer.target_root,
                target_address_space_incarnation: offer.target_address_space_incarnation,
                target_address_revision: offer.target_address_revision,
                creation_transaction_generation: offer.creation_transaction_generation,
                creation_endpoint_pid: offer.creation_endpoint_pid,
                creation_endpoint_binding_generation: offer.creation_endpoint_binding_generation,
                creation_registration_nonce: offer.creation_registration_nonce,
                creation_registration_digest: offer.creation_registration_digest,
                binding_generation: offer.binding_generation,
                operation_sequence: offer.operation_sequence,
                correlation_nonce: offer.correlation_nonce,
                offer_digest: offer.offer_digest,
                endpoint_binding_digest: offer.endpoint_binding_digest,
                policy_envelope_digest: offer.policy_envelope.envelope_digest,
                endpoint_offer_event: slot.endpoint_offer_event,
                mechanism_plan_digest: slot
                    .mechanism_plan
                    .map_or(Digest256::zero(), |plan| plan.envelope_digest),
                decision_digest: slot.decision_digest,
                permit_generation: slot.permit.map_or(0, |permit| permit.permit_generation),
                permit_digest: slot
                    .permit
                    .map_or(Digest256::zero(), |permit| permit.permit_digest),
                creator_permit_event: slot.creator_permit_event,
                admitted_mirror_generation: slot
                    .admitted
                    .map_or(0, |admitted| admitted.admitted_mirror_generation),
                admitted_receipt_digest: slot
                    .admitted
                    .map_or(Digest256::zero(), |admitted| admitted.admitted_receipt_digest),
                creator_admitted_event: slot.creator_admitted_event,
                invalidation_reason: invalidation
                    .map_or(ExecutionLifecycleReasonV1::None, |value| value.reason),
                invalidation_last_complete_transition: invalidation.map_or(
                    ExecutionLifecycleLastTransitionV1::Invalid,
                    |value| value.last_complete_transition,
                ),
                invalidation_target_disposition: invalidation.map_or(
                    ExecutionLifecycleTargetDispositionV1::Invalid,
                    |value| value.target_disposition,
                ),
                invalidation_generation: invalidation
                    .map_or(0, |invalidation| invalidation.invalidation_generation),
                invalidation_digest: invalidation.map_or(Digest256::zero(), |invalidation| {
                    invalidation.digests.invalidation_digest
                }),
                endpoint_invalidation_event: invalidation.and_then(|invalidation| {
                    (invalidation.audience_mask
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                        != 0)
                        .then(|| invalidation_endpoint_event(invalidation))
                }),
                creator_invalidation_event: invalidation.and_then(|invalidation| {
                    (invalidation.audience_mask
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                        != 0)
                        .then(|| invalidation_creator_event(invalidation))
                }),
            });
        }
        slot.clear_authority();
    }

    fn rollback_phase(
        &mut self,
        key: SlotKeyV1,
        expected: ExecutionLifecycleSlotPhaseV1,
        restore: ExecutionLifecycleSlotPhaseV1,
    ) {
        let Some(slot) = self.slots.get_mut(key.index) else {
            return;
        };
        if slot.generation_counter == key.generation && slot.phase == expected {
            slot.phase = restore;
        } else {
            slot.pid_exit_invalidation_context = None;
            slot.phase = ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
        }
    }
}

pub(super) type ProductionExecutionLifecycleCoreV1 = ExecutionLifecycleCoreV1<
    EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    { abi::proc::PID_SLOT_COUNT_V1 },
>;
pub(super) type ProductionExecutionLifecycleCoreGuardV1 =
    crate::sync::MutexGuard<'static, ProductionExecutionLifecycleCoreV1>;

static PRODUCTION_EXECUTION_LIFECYCLE_V1: crate::sync::Mutex<ProductionExecutionLifecycleCoreV1> =
    crate::sync::Mutex::new(ExecutionLifecycleCoreV1::new());

pub(super) fn lock_production_execution_lifecycle_v1() -> ProductionExecutionLifecycleCoreGuardV1 {
    PRODUCTION_EXECUTION_LIFECYCLE_V1.lock()
}

/// Dequeue output custody must follow wire/core custody, just as PID exit
/// acquires wire/core before MappingLease. Preparing output at the syscall
/// entry would retain MappingLease while waiting for the inverse order.
pub(super) fn with_production_execution_lifecycle_dequeue_output_v1<W, O, E, R>(
    wire: &crate::sync::Mutex<W>,
    prepare_output: impl FnOnce() -> Result<O, E>,
    operation: impl FnOnce(&W, &mut ProductionExecutionLifecycleCoreV1, &O) -> Result<R, E>,
) -> Result<R, E> {
    with_execution_lifecycle_dequeue_output_v1(
        wire,
        &PRODUCTION_EXECUTION_LIFECYCLE_V1,
        prepare_output,
        operation,
    )
}

fn with_execution_lifecycle_dequeue_output_v1<W, C, O, E, R>(
    wire: &crate::sync::Mutex<W>,
    core: &crate::sync::Mutex<C>,
    prepare_output: impl FnOnce() -> Result<O, E>,
    operation: impl FnOnce(&W, &mut C, &O) -> Result<R, E>,
) -> Result<R, E> {
    let wire = wire.lock();
    let mut core = core.lock();
    // This factory must not wait for an ExecutionUserAccess writer: an exit
    // writer may itself be waiting for wire. Binding-owner locks come later.
    let output = prepare_output()?;
    operation(&wire, &mut core, &output)
}

/// Execute one bounded lifecycle operation while the production core lock is
/// retained. Neither the mutex guard nor a transition claim can escape this
/// closure boundary.
pub(super) fn with_production_execution_lifecycle_v1<R>(
    operation: impl FnOnce(
        &mut ExecutionLifecycleCoreV1<
            EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
            { abi::proc::PID_SLOT_COUNT_V1 },
        >,
    ) -> R,
) -> R {
    let mut core = lock_production_execution_lifecycle_v1();
    operation(&mut core)
}

#[cfg(not(test))]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) type ExecutionLifecyclePidExitInvalidationOwnerV1 =
    super::execution_lifecycle_syscall::ExecutionLifecyclePidExitPreparedOwnerV1;

#[cfg(not(test))]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn begin_production_execution_lifecycle_pid_exit_v1(
    pid: u32,
) -> Result<ExecutionLifecyclePidExitInvalidationOwnerV1, ExecutionLifecycleCoreErrorV1> {
    super::execution_lifecycle_syscall::begin_production_execution_lifecycle_pid_exit_v1(pid)
}

/// Exact creator PIDs owed one `WAITSET_EXECUTION_LIFECYCLE` readiness bit
/// after the Kernel published creator events for them. The Kernel is the
/// only publisher of these events, so no libOS producer can ring this bit.
/// The set carries no event, Permit or authority; dequeue/ACK stay the only
/// consumers of the published records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LifecycleCreatorNotificationPidsV1<const CAPACITY: usize> {
    pids: [u32; CAPACITY],
    len: usize,
}

impl<const CAPACITY: usize> LifecycleCreatorNotificationPidsV1<CAPACITY> {
    pub(crate) const fn empty() -> Self {
        Self {
            pids: [0; CAPACITY],
            len: 0,
        }
    }

    /// One creator receives one bit however many of its slots changed.
    fn insert(&mut self, pid: u32) {
        if pid == 0 || self.as_slice().contains(&pid) {
            return;
        }
        if self.len == CAPACITY {
            execution_lifecycle_pid_exit_fail_stop();
        }
        self.pids[self.len] = pid;
        self.len += 1;
    }

    pub(crate) fn as_slice(&self) -> &[u32] {
        &self.pids[..self.len]
    }
}

/// A single endpoint decision or admitted commit published exactly one
/// creator event only when the whole publication returned `Ok`.
pub(crate) fn creator_notification_after_publish_v1<T, E, const CAPACITY: usize>(
    result: &Result<T, E>,
    creator_pid: u32,
) -> LifecycleCreatorNotificationPidsV1<CAPACITY> {
    let mut pids = LifecycleCreatorNotificationPidsV1::empty();
    if result.is_ok() {
        pids.insert(creator_pid);
    }
    pids
}

/// PID-exit publication creates a creator event only for a pre-admission
/// slot invalidated with the CREATOR audience. Post-admission clears and
/// audience retirements publish no creator event and owe no bit.
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) fn pid_exit_creator_notification_pids_v1<const MAILBOX: usize>(
    actions: &[ExecutionLifecyclePidExitSlotPlanV1; MAILBOX],
) -> LifecycleCreatorNotificationPidsV1<MAILBOX> {
    let mut pids = LifecycleCreatorNotificationPidsV1::empty();
    for action in actions {
        if let ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection) = action {
            if projection.audience_mask
                & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                != 0
            {
                pids.insert(projection.creator_pid);
            }
        }
    }
    pids
}

/// Deliver the owed bits. `signal` is the exact per-PID waitset signal and
/// returns whether it applied; a stale or retiring slot is never woken, and a
/// rejected bit cannot roll back or replay the already-published event.
pub(crate) fn notify_lifecycle_creator_pids_v1(
    pids: &[u32],
    mut signal: impl FnMut(u32) -> bool,
    mut wake: impl FnMut(u32),
) -> usize {
    let mut applied = 0;
    for pid in pids.iter().copied() {
        if signal(pid) {
            wake(pid);
            applied += 1;
        }
    }
    applied
}

/// A delivered ThreadClone offer's target is the Kernel-internal creator's
/// own closed child, which exits only when the creator's build fails. That
/// leaves the offer delivered for the endpoint's Reject (section 7.2), so no
/// TargetTeardown is published for the slot unless the endpoint or the
/// creator exits too.
#[cfg(any(test, target_arch = "aarch64"))]
fn thread_clone_closed_child_exit_v1(
    operation: ExecutionLifecycleOperationV1,
    phase: ExecutionLifecycleSlotPhaseV1,
    target_exits: bool,
    endpoint_exits: bool,
    creator_exits: bool,
) -> bool {
    operation == ExecutionLifecycleOperationV1::ThreadClone
        && phase == ExecutionLifecycleSlotPhaseV1::OfferDelivered
        && target_exits
        && !endpoint_exits
        && !creator_exits
}

#[cold]
#[track_caller]
pub(super) fn execution_lifecycle_pid_exit_fail_stop() -> ! {
    #[cfg(test)]
    panic!("execution lifecycle PID-exit owner invariant violated");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::LifecyclePidExit,
        &[],
    );
}

#[must_use = "dropping the reservation restores Empty without advancing generation or replay state"]
pub(crate) struct ExecutionLifecycleOfferReservationClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    endpoint_delivery_generation: u64,
    endpoint_sequence: EventSequenceReservationV1,
    creator_index: usize,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection(&self) -> ExecutionLifecycleOfferReservationProjectionV1 {
        let offer = self.core.slots[self.key.index]
            .offer
            .expect("live reservation retains its offer");
        ExecutionLifecycleOfferReservationProjectionV1 {
            slot_index: self.key.index,
            slot_generation: self.key.generation,
            endpoint_delivery_generation: self.endpoint_delivery_generation,
            endpoint_event_sequence: self.endpoint_sequence.sequence,
            offer_digest: offer.offer_digest,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    pub(crate) fn publish(
        mut self,
        canonical_mechanism_receipt_digest: Digest256,
        canonical_endpoint_event_digest: Digest256,
    ) -> Result<ExecutionLifecycleOfferReservationProjectionV1, ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[
            canonical_mechanism_receipt_digest,
            canonical_endpoint_event_digest,
        ])?;
        validate_event_sequence_reservation(
            &self.core.endpoint_event_ledger,
            self.endpoint_sequence,
        )?;
        let projection = self.projection();
        let slot = &mut self.core.slots[self.key.index];
        if slot.phase != ExecutionLifecycleSlotPhaseV1::OfferReserved {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let offer = slot.offer.expect("live reservation retains its offer");
        slot.generation_counter = self.key.generation;
        slot.endpoint_delivery_counter = self.endpoint_delivery_generation;
        slot.endpoint_offer_event = Some(RetainedEventIdentityV1 {
            delivery_generation: self.endpoint_delivery_generation,
            event_sequence: self.endpoint_sequence.sequence,
            payload_digest: canonical_mechanism_receipt_digest,
            event_digest: canonical_endpoint_event_digest,
            ack_digest: Digest256::zero(),
        });
        slot.phase = ExecutionLifecycleSlotPhaseV1::OfferAvailable;
        commit_event_sequence_reservation(
            &mut self.core.endpoint_event_ledger,
            Some(self.endpoint_sequence),
        );
        self.core.creator_replay[self.creator_index] = Some(CreatorReplayEntryV1 {
            operation: offer.operation,
            creator_pid: offer.creator_pid,
            binding_generation: offer.binding_generation,
            operation_sequence: offer.operation_sequence,
            creation_transaction_generation: offer.creation_transaction_generation,
            creation_endpoint_pid: offer.creation_endpoint_pid,
            creation_endpoint_binding_generation: offer.creation_endpoint_binding_generation,
            creation_registration_nonce: offer.creation_registration_nonce,
            creation_registration_digest: offer.creation_registration_digest,
            correlation_nonce: offer.correlation_nonce,
            offer_digest: offer.offer_digest,
            slot_generation: self.key.generation,
        });
        self.armed = false;
        Ok(projection)
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            let slot = &mut self.core.slots[self.key.index];
            if slot.phase == ExecutionLifecycleSlotPhaseV1::OfferReserved {
                slot.offer = None;
                slot.phase = ExecutionLifecycleSlotPhaseV1::Empty;
            } else {
                slot.phase = ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
            }
        }
    }
}

#[must_use = "dropping the claim restores the exact endpoint event"]
pub(crate) struct ExecutionLifecycleEndpointDeliveryClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    projection: ExecutionLifecycleDeliveryProjectionV1,
    available: ExecutionLifecycleSlotPhaseV1,
    delivering: ExecutionLifecycleSlotPhaseV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleEndpointDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection(&self) -> ExecutionLifecycleDeliveryProjectionV1 {
        self.projection
    }

    #[cfg(test)]
    pub(crate) fn record_endpoint_loss(
        &mut self,
        endpoint_pid: u32,
        binding_generation: u64,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        self.core.record_pending_loss_invalidation(
            self.key,
            self.delivering,
            endpoint_pid,
            binding_generation,
            ExecutionLifecycleReasonV1::EndpointLost,
            digests,
        )
    }

    pub(crate) fn complete(
        mut self,
    ) -> Result<ExecutionLifecycleDeliveryProjectionV1, ExecutionLifecycleCoreErrorV1> {
        match self
            .core
            .settle_pending_invalidation(self.key, self.delivering)
        {
            Ok(true) => {
                self.armed = false;
                return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
            }
            Ok(false) => {}
            Err(error) => {
                self.core.slots[self.key.index].phase =
                    ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
                self.armed = false;
                return Err(error);
            }
        }
        let slot = &mut self.core.slots[self.key.index];
        if slot.generation_counter != self.key.generation || slot.phase != self.delivering {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        slot.pid_exit_invalidation_context = None;
        slot.phase = match self.projection.event_kind {
            ExecutionLifecycleEventKindV1::Offer => ExecutionLifecycleSlotPhaseV1::OfferDelivered,
            ExecutionLifecycleEventKindV1::Invalidation => {
                ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivered
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::WrongLane),
        };
        self.armed = false;
        Ok(self.projection)
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleEndpointDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            if self.core.slots[self.key.index]
                .pending_invalidation
                .is_some()
            {
                if self
                    .core
                    .settle_pending_invalidation(self.key, self.delivering)
                    != Ok(true)
                {
                    self.core.slots[self.key.index].phase =
                        ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
                }
            } else {
                self.core
                    .rollback_phase(self.key, self.delivering, self.available);
            }
        }
    }
}

#[must_use = "dropping the claim restores OfferDelivered without a permit"]
pub(crate) struct ExecutionLifecycleEndpointDecisionClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    permit_generation: u64,
    creator_delivery_generation: u64,
    creator_sequence: EventSequenceReservationV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleEndpointDecisionClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection(&self) -> ExecutionLifecycleProspectivePermitProjectionV1 {
        let offer = self.core.slots[self.key.index]
            .offer
            .expect("live endpoint-decision claim retains its offer");
        ExecutionLifecycleProspectivePermitProjectionV1 {
            operation: offer.operation,
            slot_index: self.key.index,
            creator_pid: offer.creator_pid,
            target_pid: offer.target_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: self.key.generation,
            binding_generation: offer.binding_generation,
            endpoint_delivery_generation: self.core.slots[self.key.index].endpoint_delivery_counter,
            permit_generation: self.permit_generation,
            creator_delivery_generation: self.creator_delivery_generation,
            creator_event_sequence: self.creator_sequence.sequence,
            offer_digest: offer.offer_digest,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    pub(crate) fn commit(
        mut self,
        digests: ExecutionLifecyclePermitDigestSetV1,
    ) -> Result<ExecutionLifecyclePermitProjectionV1, ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[digests.permit_digest, digests.creator_event_digest])?;
        validate_event_sequence_reservation(
            &self.core.creator_event_ledger,
            self.creator_sequence,
        )?;
        let slot = &mut self.core.slots[self.key.index];
        if slot.generation_counter != self.key.generation
            || slot.phase != ExecutionLifecycleSlotPhaseV1::PolicyDecisionApplying
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let permit = ExecutionLifecyclePermitProjectionV1 {
            operation: offer.operation,
            slot_index: self.key.index,
            creator_pid: offer.creator_pid,
            target_pid: offer.target_pid,
            endpoint_pid: offer.endpoint_pid,
            slot_generation: self.key.generation,
            binding_generation: offer.binding_generation,
            endpoint_delivery_generation: slot.endpoint_delivery_counter,
            permit_generation: self.permit_generation,
            creator_delivery_generation: self.creator_delivery_generation,
            offer_digest: offer.offer_digest,
            permit_digest: digests.permit_digest,
            acceptance_eligible: false,
            release_proof: false,
        };
        slot.permit_counter = self.permit_generation;
        slot.creator_delivery_counter = self.creator_delivery_generation;
        slot.permit = Some(permit);
        slot.creator_permit_event = Some(RetainedEventIdentityV1 {
            delivery_generation: self.creator_delivery_generation,
            event_sequence: self.creator_sequence.sequence,
            payload_digest: digests.permit_digest,
            event_digest: digests.creator_event_digest,
            ack_digest: Digest256::zero(),
        });
        slot.pid_exit_invalidation_context = None;
        slot.phase = ExecutionLifecycleSlotPhaseV1::PermitAvailable;
        commit_event_sequence_reservation(
            &mut self.core.creator_event_ledger,
            Some(self.creator_sequence),
        );
        self.armed = false;
        Ok(permit)
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleEndpointDecisionClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            let slot = &mut self.core.slots[self.key.index];
            if slot.generation_counter == self.key.generation
                && slot.phase == ExecutionLifecycleSlotPhaseV1::PolicyDecisionApplying
            {
                slot.mechanism_plan = None;
                slot.decision_digest = Digest256::zero();
            }
            self.core.rollback_phase(
                self.key,
                ExecutionLifecycleSlotPhaseV1::PolicyDecisionApplying,
                ExecutionLifecycleSlotPhaseV1::OfferDelivered,
            );
        }
    }
}

#[must_use = "dropping the claim restores OfferDelivered without a permit or invalidation"]
pub(crate) struct ExecutionLifecycleEndpointRejectionClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    prior_decision_digest: Digest256,
    decision_digest: Digest256,
    endpoint_sequence: EventSequenceReservationV1,
    creator_sequence: EventSequenceReservationV1,
    projection: ExecutionLifecycleInvalidationIdentityProjectionV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleEndpointRejectionClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection_without_digests(
        &self,
    ) -> ExecutionLifecycleInvalidationIdentityProjectionV1 {
        self.projection
    }

    pub(crate) fn commit(
        mut self,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<ExecutionLifecycleInvalidationProjectionV1, ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[
            digests.invalidation_digest,
            digests.endpoint_event_digest,
            digests.endpoint_ack_digest,
            digests.creator_event_digest,
            digests.creator_ack_digest,
        ])?;
        validate_event_sequence_reservations(
            &self.core.endpoint_event_ledger,
            Some(self.endpoint_sequence),
            &self.core.creator_event_ledger,
            Some(self.creator_sequence),
        )?;
        let offer = {
            let slot = &self.core.slots[self.key.index];
            if slot.generation_counter != self.key.generation
                || slot.phase != ExecutionLifecycleSlotPhaseV1::Invalidating
                || slot.decision_digest != self.decision_digest
            {
                return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
            }
            slot.offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?
        };
        let pending = PendingInvalidationV1 {
            reason: self.projection.reason,
            last_complete_transition: self.projection.last_complete_transition,
            target_disposition: self.projection.target_disposition,
            audience: self.projection.audience_mask,
            invalidation_generation: self.projection.invalidation_generation,
            endpoint_event: Some(RetainedEventIdentityV1 {
                delivery_generation: self.projection.endpoint_delivery_generation,
                event_sequence: self.endpoint_sequence.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.endpoint_event_digest,
                ack_digest: digests.endpoint_ack_digest,
            }),
            creator_event: Some(RetainedEventIdentityV1 {
                delivery_generation: self.projection.creator_delivery_generation,
                event_sequence: self.creator_sequence.sequence,
                payload_digest: digests.invalidation_digest,
                event_digest: digests.creator_event_digest,
                ack_digest: digests.creator_ack_digest,
            }),
            endpoint_sequence: Some(self.endpoint_sequence),
            creator_sequence: Some(self.creator_sequence),
            digests,
        };
        commit_event_sequence_reservation(
            &mut self.core.endpoint_event_ledger,
            Some(self.endpoint_sequence),
        );
        commit_event_sequence_reservation(
            &mut self.core.creator_event_ledger,
            Some(self.creator_sequence),
        );
        let slot = &mut self.core.slots[self.key.index];
        let invalidation = install_invalidation(slot, self.key.index, offer, pending);
        self.armed = false;
        Ok(invalidation)
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleEndpointRejectionClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            let slot = &mut self.core.slots[self.key.index];
            if slot.generation_counter == self.key.generation
                && slot.phase == ExecutionLifecycleSlotPhaseV1::Invalidating
                && slot.decision_digest == self.decision_digest
            {
                slot.decision_digest = self.prior_decision_digest;
                slot.phase = ExecutionLifecycleSlotPhaseV1::OfferDelivered;
            } else {
                slot.pid_exit_invalidation_context = None;
                slot.phase = ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
            }
        }
    }
}

#[must_use = "dropping the claim restores the exact creator event"]
pub(crate) struct ExecutionLifecycleCreatorDeliveryClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    projection: ExecutionLifecycleDeliveryProjectionV1,
    available: ExecutionLifecycleSlotPhaseV1,
    delivering: ExecutionLifecycleSlotPhaseV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleCreatorDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection(&self) -> ExecutionLifecycleDeliveryProjectionV1 {
        self.projection
    }

    #[cfg(test)]
    pub(crate) fn record_creator_loss(
        &mut self,
        creator_pid: u32,
        binding_generation: u64,
        digests: ExecutionLifecycleInvalidationDigestSetV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        self.core.record_pending_loss_invalidation(
            self.key,
            self.delivering,
            creator_pid,
            binding_generation,
            ExecutionLifecycleReasonV1::CreatorLost,
            digests,
        )
    }

    pub(crate) fn complete(
        mut self,
    ) -> Result<ExecutionLifecycleDeliveryProjectionV1, ExecutionLifecycleCoreErrorV1> {
        match self
            .core
            .settle_pending_invalidation(self.key, self.delivering)
        {
            Ok(true) => {
                self.armed = false;
                return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
            }
            Ok(false) => {}
            Err(error) => {
                self.core.slots[self.key.index].phase =
                    ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
                self.armed = false;
                return Err(error);
            }
        }
        let slot = &mut self.core.slots[self.key.index];
        if slot.generation_counter != self.key.generation || slot.phase != self.delivering {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        slot.pid_exit_invalidation_context = None;
        slot.phase = match self.projection.event_kind {
            ExecutionLifecycleEventKindV1::Permit => ExecutionLifecycleSlotPhaseV1::PermitDelivered,
            ExecutionLifecycleEventKindV1::AdmittedReceipt => {
                ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
            }
            ExecutionLifecycleEventKindV1::Invalidation => {
                ExecutionLifecycleSlotPhaseV1::InvalidationCreatorDelivered
            }
            _ => return Err(ExecutionLifecycleCoreErrorV1::WrongLane),
        };
        self.armed = false;
        Ok(self.projection)
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleCreatorDeliveryClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            if self.core.slots[self.key.index]
                .pending_invalidation
                .is_some()
            {
                if self
                    .core
                    .settle_pending_invalidation(self.key, self.delivering)
                    != Ok(true)
                {
                    self.core.slots[self.key.index].phase =
                        ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
                }
            } else {
                self.core
                    .rollback_phase(self.key, self.delivering, self.available);
            }
        }
    }
}

#[must_use = "dropping the claim restores PermitDelivered and keeps the target closed"]
#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "x86_64 deliberately exposes no syscall-632 dynamic initial-image commit"
    )
)]
pub(crate) struct ExecutionLifecycleCommitClaimV1<'a, const MAILBOX: usize, const PID_SLOTS: usize>
{
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    mirror_index: usize,
    mirror_generation: u64,
    creator_delivery_generation: u64,
    creator_sequence: Option<EventSequenceReservationV1>,
    permit: ExecutionLifecyclePermitProjectionV1,
    projection: ExecutionLifecycleCommitProjectionV1,
    terminal_replay: bool,
    creator_event_sequence: u64,
    armed: bool,
}

#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "x86_64 deliberately exposes no syscall-632 dynamic initial-image commit"
    )
)]
impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleCommitClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn projection(&self) -> ExecutionLifecycleCommitProjectionV1 {
        self.projection
    }

    pub(crate) fn digest_projection(&self) -> ExecutionLifecycleProspectiveAdmissionProjectionV1 {
        ExecutionLifecycleProspectiveAdmissionProjectionV1 {
            commit: self.projection,
            creator_delivery_generation: self.creator_delivery_generation,
            creator_event_sequence: self.creator_event_sequence,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    pub(crate) fn commit(
        self,
        digests: ExecutionLifecycleAdmissionDigestSetV1,
    ) -> Result<ExecutionLifecycleAdmittedProjectionV1, ExecutionLifecycleCoreErrorV1> {
        self.commit_admission(digests, None)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Clone admission records the child's actual address facts, never the
    /// parent origin carried by the offer, and keeps no initial-image
    /// publication row: the clone child is admitted runnable by its seal.
    pub(crate) fn commit_thread_clone(
        self,
        digests: ExecutionLifecycleAdmissionDigestSetV1,
        child: ExecutionLifecycleCloneChildAddressV1,
    ) -> Result<ExecutionLifecycleCloneAdmissionV1, ExecutionLifecycleCoreErrorV1> {
        if child.root == 0
            || child.root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0
        {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidRoot);
        }
        if child.address_space_incarnation == 0 {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressSpaceIncarnation);
        }
        if child.address_revision == 0 {
            return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressRevision);
        }
        self.commit_admission(digests, Some(child))
            .map(|admitted| ExecutionLifecycleCloneAdmissionV1 { admitted })
    }

    fn commit_admission(
        mut self,
        digests: ExecutionLifecycleAdmissionDigestSetV1,
        child: Option<ExecutionLifecycleCloneChildAddressV1>,
    ) -> Result<ExecutionLifecycleAdmittedProjectionV1, ExecutionLifecycleCoreErrorV1> {
        validate_nonzero_digests(&[
            digests.admitted_receipt_digest,
            digests.creator_event_digest,
            digests.creator_ack_digest,
        ])?;
        if self.terminal_replay {
            self.armed = false;
            return Err(classify_terminal_commit_digests(
                &self.core.slots[self.key.index],
                digests,
            ));
        }
        let creator_sequence = self
            .creator_sequence
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        validate_event_sequence_reservation(&self.core.creator_event_ledger, creator_sequence)?;
        let slot = &mut self.core.slots[self.key.index];
        if slot.generation_counter != self.key.generation
            || slot.phase != ExecutionLifecycleSlotPhaseV1::CommitConsuming
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        if self.core.mirrors[self.mirror_index].admitted.is_some() {
            return Err(ExecutionLifecycleCoreErrorV1::TargetBusy);
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let address = match (offer.operation, child) {
            (ExecutionLifecycleOperationV1::InitialProcess, None) => {
                ExecutionLifecycleCloneChildAddressV1 {
                    root: offer.target_root,
                    address_space_incarnation: offer.target_address_space_incarnation,
                    address_revision: offer.target_address_revision,
                }
            }
            (ExecutionLifecycleOperationV1::ThreadClone, Some(child)) => child,
            _ => return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation),
        };
        let admitted = ExecutionLifecycleAdmittedProjectionV1 {
            permit: self.permit,
            target_root: address.root,
            target_address_space_incarnation: address.address_space_incarnation,
            target_address_revision: address.address_revision,
            admitted_mirror_generation: self.mirror_generation,
            admitted_receipt_digest: digests.admitted_receipt_digest,
            acceptance_eligible: false,
            release_proof: false,
        };
        let mirror = ExecutionLifecycleAdmittedMirrorProjectionV1 {
            target_pid: offer.target_pid,
            target_root: address.root,
            target_address_space_incarnation: address.address_space_incarnation,
            target_address_revision: address.address_revision,
            endpoint_pid: offer.endpoint_pid,
            binding_generation: offer.binding_generation,
            offer_digest: offer.offer_digest,
            permit_digest: self.permit.permit_digest,
            admitted_mirror_generation: self.mirror_generation,
            state: ExecutionLifecycleMirrorStateV1::Admitted,
            acceptance_eligible: false,
            release_proof: false,
        };
        self.core.mirrors[self.mirror_index].generation_counter = self.mirror_generation;
        self.core.mirrors[self.mirror_index].admitted = Some(mirror);
        self.core.mirrors[self.mirror_index].initial_publication = (offer.operation
            == ExecutionLifecycleOperationV1::InitialProcess)
            .then_some(InitialPublicationV1 {
                identity: self.projection,
                creator_ack_complete: false,
                phase: InitialPublicationPhaseV1::Unpublished,
            });
        slot.creator_delivery_counter = self.creator_delivery_generation;
        slot.admitted = Some(admitted);
        slot.creator_admitted_event = Some(RetainedEventIdentityV1 {
            delivery_generation: self.creator_delivery_generation,
            event_sequence: creator_sequence.sequence,
            payload_digest: digests.admitted_receipt_digest,
            event_digest: digests.creator_event_digest,
            ack_digest: digests.creator_ack_digest,
        });
        slot.pid_exit_invalidation_context = None;
        slot.phase = ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable;
        commit_event_sequence_reservation(
            &mut self.core.creator_event_ledger,
            Some(creator_sequence),
        );
        self.armed = false;
        Ok(admitted)
    }

    /// Sticky fail-closed consumption used only after the wider initial-image
    /// Ready composite has formed. Plain claim Drop remains retryable.
    pub(crate) fn quarantine_closed_infallible(mut self) {
        if self.terminal_replay {
            self.armed = false;
            return;
        }
        self.core.slots[self.key.index].pid_exit_invalidation_context = None;
        self.core.slots[self.key.index].phase = ExecutionLifecycleSlotPhaseV1::QuarantinedClosed;
        self.armed = false;
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleCommitClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed && !self.terminal_replay {
            self.core.rollback_phase(
                self.key,
                ExecutionLifecycleSlotPhaseV1::CommitConsuming,
                ExecutionLifecycleSlotPhaseV1::PermitDelivered,
            );
        }
    }
}

#[must_use = "dropping the claim restores the delivered creator event"]
pub(crate) struct ExecutionLifecycleCreatorAckClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    prior: ExecutionLifecycleSlotPhaseV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleCreatorAckClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn commit(mut self) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let expected = if self.prior == ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered {
            ExecutionLifecycleSlotPhaseV1::CreatorAcking
        } else {
            ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAcking
        };
        if self.core.slots[self.key.index].phase != expected
            || self.core.slots[self.key.index].generation_counter != self.key.generation
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        if self.prior == ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered {
            let slot = &self.core.slots[self.key.index];
            let offer = slot
                .offer
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let admitted = slot
                .admitted
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let mirror = self
                .core
                .mirrors
                .get_mut(abi::proc::pid_slot_v1(offer.target_pid))
                .ok_or(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange)?;
            if offer.operation == ExecutionLifecycleOperationV1::ThreadClone {
                if mirror.initial_publication.is_some()
                    || mirror.admitted.is_none_or(|v| {
                        v.target_pid != offer.target_pid
                            || v.admitted_mirror_generation != admitted.admitted_mirror_generation
                    })
                {
                    return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
                }
                self.core.terminalize_slot(self.key.index);
                self.armed = false;
                return Ok(());
            }
            let retained = mirror
                .initial_publication
                .as_mut()
                .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
            let expected = ExecutionLifecycleCommitProjectionV1 {
                permit: admitted.permit,
                target_pid: offer.target_pid,
                target_root: offer.target_root,
                target_address_space_incarnation: offer.target_address_space_incarnation,
                target_address_revision: offer.target_address_revision,
                creation_transaction_generation: offer.creation_transaction_generation,
                creation_endpoint_pid: offer.creation_endpoint_pid,
                creation_endpoint_binding_generation: offer.creation_endpoint_binding_generation,
                creation_registration_nonce: offer.creation_registration_nonce,
                creation_registration_digest: offer.creation_registration_digest,
                admitted_mirror_generation: admitted.admitted_mirror_generation,
                acceptance_eligible: false,
                release_proof: false,
            };
            if retained.identity != expected
                || retained.creator_ack_complete
                || mirror.admitted.is_none_or(|v| {
                    v.target_pid != offer.target_pid
                        || v.admitted_mirror_generation != admitted.admitted_mirror_generation
                })
            {
                return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
            }
            retained.creator_ack_complete = true;
            self.core.terminalize_slot(self.key.index);
        } else {
            self.core.advance_after_invalidation_ack(
                self.key.index,
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            );
        }
        self.armed = false;
        Ok(())
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleCreatorAckClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            let expected = if self.prior == ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
            {
                ExecutionLifecycleSlotPhaseV1::CreatorAcking
            } else {
                ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAcking
            };
            self.core.rollback_phase(self.key, expected, self.prior);
        }
    }
}

#[must_use = "dropping the claim restores the exact pre-invalidation phase"]
#[cfg(test)]
pub(crate) struct ExecutionLifecycleInvalidationClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    prior: ExecutionLifecycleSlotPhaseV1,
    prior_decision_digest: Digest256,
    reason: ExecutionLifecycleReasonV1,
    last_complete_transition: ExecutionLifecycleLastTransitionV1,
    target_disposition: ExecutionLifecycleTargetDispositionV1,
    audience: u16,
    endpoint_delivery_generation: u64,
    creator_delivery_generation: u64,
    invalidation_generation: u64,
    endpoint_sequence: Option<EventSequenceReservationV1>,
    creator_sequence: Option<EventSequenceReservationV1>,
    digests: ExecutionLifecycleInvalidationDigestSetV1,
    armed: bool,
}

#[cfg(test)]
impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleInvalidationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn commit(
        mut self,
    ) -> Result<ExecutionLifecycleInvalidationProjectionV1, ExecutionLifecycleCoreErrorV1> {
        validate_event_sequence_reservations(
            &self.core.endpoint_event_ledger,
            self.endpoint_sequence,
            &self.core.creator_event_ledger,
            self.creator_sequence,
        )?;
        let slot = &mut self.core.slots[self.key.index];
        if slot.phase != ExecutionLifecycleSlotPhaseV1::Invalidating
            || slot.generation_counter != self.key.generation
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        let offer = slot
            .offer
            .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
        let pending = PendingInvalidationV1 {
            reason: self.reason,
            last_complete_transition: self.last_complete_transition,
            target_disposition: self.target_disposition,
            audience: self.audience,
            invalidation_generation: self.invalidation_generation,
            endpoint_event: self
                .endpoint_sequence
                .map(|reservation| RetainedEventIdentityV1 {
                    delivery_generation: self.endpoint_delivery_generation,
                    event_sequence: reservation.sequence,
                    payload_digest: self.digests.invalidation_digest,
                    event_digest: self.digests.endpoint_event_digest,
                    ack_digest: self.digests.endpoint_ack_digest,
                }),
            creator_event: self
                .creator_sequence
                .map(|reservation| RetainedEventIdentityV1 {
                    delivery_generation: self.creator_delivery_generation,
                    event_sequence: reservation.sequence,
                    payload_digest: self.digests.invalidation_digest,
                    event_digest: self.digests.creator_event_digest,
                    ack_digest: self.digests.creator_ack_digest,
                }),
            endpoint_sequence: self.endpoint_sequence,
            creator_sequence: self.creator_sequence,
            digests: self.digests,
        };
        commit_event_sequence_reservation(
            &mut self.core.endpoint_event_ledger,
            self.endpoint_sequence,
        );
        commit_event_sequence_reservation(
            &mut self.core.creator_event_ledger,
            self.creator_sequence,
        );
        let slot = &mut self.core.slots[self.key.index];
        let invalidation = install_invalidation(slot, self.key.index, offer, pending);
        self.armed = false;
        Ok(invalidation)
    }
}

#[cfg(test)]
impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleInvalidationClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            let slot = &mut self.core.slots[self.key.index];
            if slot.generation_counter == self.key.generation
                && slot.phase == ExecutionLifecycleSlotPhaseV1::Invalidating
            {
                slot.decision_digest = self.prior_decision_digest;
            }
            self.core.rollback_phase(
                self.key,
                ExecutionLifecycleSlotPhaseV1::Invalidating,
                self.prior,
            );
        }
    }
}

#[must_use = "dropping the claim restores the delivered endpoint invalidation"]
pub(crate) struct ExecutionLifecycleEndpointInvalidationAckClaimV1<
    'a,
    const MAILBOX: usize,
    const PID_SLOTS: usize,
> {
    core: &'a mut ExecutionLifecycleCoreV1<MAILBOX, PID_SLOTS>,
    key: SlotKeyV1,
    armed: bool,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    ExecutionLifecycleEndpointInvalidationAckClaimV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn commit(mut self) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        if self.core.slots[self.key.index].phase
            != ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAcking
            || self.core.slots[self.key.index].generation_counter != self.key.generation
        {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        self.armed = false;
        self.core.advance_after_invalidation_ack(
            self.key.index,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
        );
        Ok(())
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for ExecutionLifecycleEndpointInvalidationAckClaimV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if self.armed {
            self.core.rollback_phase(
                self.key,
                ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAcking,
                ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivered,
            );
        }
    }
}

fn reserve_event_sequence<const PID_SLOTS: usize>(
    ledger: &[Option<EventSequenceLedgerEntryV1>; PID_SLOTS],
    owner_pid: u32,
    binding_generation: u64,
) -> Result<EventSequenceReservationV1, ExecutionLifecycleCoreErrorV1> {
    validate_endpoint_identity(owner_pid, binding_generation)?;
    let index = abi::proc::pid_slot_v1(owner_pid);
    if index >= PID_SLOTS {
        return Err(ExecutionLifecycleCoreErrorV1::MirrorOutOfRange);
    }
    let sequence = match ledger[index] {
        None => 1,
        Some(entry)
            if entry.owner_pid == owner_pid && entry.binding_generation == binding_generation =>
        {
            checked_next(entry.watermark)?
        }
        Some(_) => return Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
    };
    Ok(EventSequenceReservationV1 {
        index,
        owner_pid,
        binding_generation,
        sequence,
    })
}

fn validate_event_sequence_reservation<const PID_SLOTS: usize>(
    ledger: &[Option<EventSequenceLedgerEntryV1>; PID_SLOTS],
    reservation: EventSequenceReservationV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if reservation.index >= PID_SLOTS
        || reservation.index != abi::proc::pid_slot_v1(reservation.owner_pid)
        || reservation.sequence == 0
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidSequence);
    }
    let expected = match ledger[reservation.index] {
        None => 1,
        Some(entry)
            if entry.owner_pid == reservation.owner_pid
                && entry.binding_generation == reservation.binding_generation =>
        {
            checked_next(entry.watermark)?
        }
        Some(_) => return Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy),
    };
    if reservation.sequence != expected {
        return Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition);
    }
    Ok(())
}

fn validate_event_sequence_reservations<
    const ENDPOINT_PID_SLOTS: usize,
    const CREATOR_PID_SLOTS: usize,
>(
    endpoint_ledger: &[Option<EventSequenceLedgerEntryV1>; ENDPOINT_PID_SLOTS],
    endpoint: Option<EventSequenceReservationV1>,
    creator_ledger: &[Option<EventSequenceLedgerEntryV1>; CREATOR_PID_SLOTS],
    creator: Option<EventSequenceReservationV1>,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if let Some(reservation) = endpoint {
        validate_event_sequence_reservation(endpoint_ledger, reservation)?;
    }
    if let Some(reservation) = creator {
        validate_event_sequence_reservation(creator_ledger, reservation)?;
    }
    Ok(())
}

fn commit_event_sequence_reservation<const PID_SLOTS: usize>(
    ledger: &mut [Option<EventSequenceLedgerEntryV1>; PID_SLOTS],
    reservation: Option<EventSequenceReservationV1>,
) {
    if let Some(reservation) = reservation {
        ledger[reservation.index] = Some(EventSequenceLedgerEntryV1 {
            owner_pid: reservation.owner_pid,
            binding_generation: reservation.binding_generation,
            watermark: reservation.sequence,
        });
    }
}

fn endpoint_available_event_sequence(slot: &ExecutionLifecycleSlotV1) -> Option<u64> {
    match slot.phase {
        ExecutionLifecycleSlotPhaseV1::OfferAvailable => {
            slot.endpoint_offer_event.map(|event| event.event_sequence)
        }
        ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable => slot
            .invalidation
            .map(invalidation_endpoint_event)
            .map(|event| event.event_sequence),
        _ => None,
    }
}

fn creator_available_event_sequence(slot: &ExecutionLifecycleSlotV1) -> Option<u64> {
    match slot.phase {
        ExecutionLifecycleSlotPhaseV1::PermitAvailable => {
            slot.creator_permit_event.map(|event| event.event_sequence)
        }
        ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable => slot
            .creator_admitted_event
            .map(|event| event.event_sequence),
        ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable => slot
            .invalidation
            .map(invalidation_creator_event)
            .map(|event| event.event_sequence),
        _ => None,
    }
}

fn invalidation_endpoint_event(
    invalidation: ExecutionLifecycleInvalidationProjectionV1,
) -> RetainedEventIdentityV1 {
    RetainedEventIdentityV1 {
        delivery_generation: invalidation.endpoint_delivery_generation,
        event_sequence: invalidation.endpoint_event_sequence,
        payload_digest: invalidation.digests.invalidation_digest,
        event_digest: invalidation.digests.endpoint_event_digest,
        ack_digest: invalidation.digests.endpoint_ack_digest,
    }
}

fn invalidation_creator_event(
    invalidation: ExecutionLifecycleInvalidationProjectionV1,
) -> RetainedEventIdentityV1 {
    RetainedEventIdentityV1 {
        delivery_generation: invalidation.creator_delivery_generation,
        event_sequence: invalidation.creator_event_sequence,
        payload_digest: invalidation.digests.invalidation_digest,
        event_digest: invalidation.digests.creator_event_digest,
        ack_digest: invalidation.digests.creator_ack_digest,
    }
}

fn install_invalidation(
    slot: &mut ExecutionLifecycleSlotV1,
    slot_index: usize,
    offer: ExecutionLifecycleOfferFactsV1,
    pending: PendingInvalidationV1,
) -> ExecutionLifecycleInvalidationProjectionV1 {
    let endpoint_delivery_generation = pending
        .endpoint_event
        .map_or(slot.endpoint_delivery_counter, |event| {
            event.delivery_generation
        });
    let creator_delivery_generation = pending
        .creator_event
        .map_or(slot.creator_delivery_counter, |event| {
            event.delivery_generation
        });
    let invalidation = ExecutionLifecycleInvalidationProjectionV1 {
        reason: pending.reason,
        last_complete_transition: pending.last_complete_transition,
        target_disposition: pending.target_disposition,
        audience_mask: pending.audience,
        slot_index,
        creator_pid: offer.creator_pid,
        target_pid: offer.target_pid,
        endpoint_pid: offer.endpoint_pid,
        slot_generation: slot.generation_counter,
        binding_generation: offer.binding_generation,
        endpoint_delivery_generation,
        creator_delivery_generation,
        endpoint_event_sequence: pending
            .endpoint_event
            .map_or(0, |event| event.event_sequence),
        creator_event_sequence: pending
            .creator_event
            .map_or(0, |event| event.event_sequence),
        invalidation_generation: pending.invalidation_generation,
        target_root: offer.target_root,
        target_address_space_incarnation: offer.target_address_space_incarnation,
        target_address_revision: offer.target_address_revision,
        offer_digest: offer.offer_digest,
        permit_digest: slot
            .permit
            .map_or(Digest256::zero(), |permit| permit.permit_digest),
        digests: pending.digests,
        acceptance_eligible: false,
        release_proof: false,
    };
    slot.endpoint_delivery_counter = endpoint_delivery_generation;
    slot.creator_delivery_counter = creator_delivery_generation;
    slot.invalidation_counter = pending.invalidation_generation;
    slot.invalidation = Some(invalidation);
    slot.invalidation_audience = pending.audience;
    slot.pending_invalidation = None;
    slot.pid_exit_invalidation_context = None;
    slot.phase = ExecutionLifecycleSlotPhaseV1::Invalidated;
    invalidation
}

fn decision_matches_offer_event(
    slot: &ExecutionLifecycleSlotV1,
    offer: ExecutionLifecycleOfferFactsV1,
    decision: ExecutionLifecyclePermitDecisionFactsV1,
) -> bool {
    let Some(event) = slot.endpoint_offer_event else {
        return false;
    };
    decision.operation == offer.operation
        && decision.creator_pid == offer.creator_pid
        && decision.target_pid == offer.target_pid
        && decision.endpoint_pid == offer.endpoint_pid
        && decision.slot_generation == slot.generation_counter
        && decision.binding_generation == offer.binding_generation
        && decision.endpoint_delivery_generation == event.delivery_generation
        && decision.endpoint_event_sequence == event.event_sequence
        && decision.offer_digest == offer.offer_digest
        && decision.endpoint_event_digest == event.event_digest
}

fn rejection_matches_offer_event(
    slot: &ExecutionLifecycleSlotV1,
    offer: ExecutionLifecycleOfferFactsV1,
    decision: ExecutionLifecycleRejectDecisionFactsV1,
) -> bool {
    let Some(event) = slot.endpoint_offer_event else {
        return false;
    };
    decision.operation == offer.operation
        && decision.creator_pid == offer.creator_pid
        && decision.target_pid == offer.target_pid
        && decision.endpoint_pid == offer.endpoint_pid
        && decision.slot_generation == slot.generation_counter
        && decision.binding_generation == offer.binding_generation
        && decision.endpoint_delivery_generation == event.delivery_generation
        && decision.offer_digest == offer.offer_digest
        && decision.endpoint_event_digest == event.event_digest
}

fn classify_terminal_decision(
    slot: &ExecutionLifecycleSlotV1,
    decision: ExecutionLifecyclePermitDecisionFactsV1,
) -> Option<ExecutionLifecycleCoreErrorV1> {
    let Some(tombstone) = slot.tombstone else {
        return (decision.slot_generation < slot.generation_counter)
            .then_some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    };
    if decision.slot_generation < tombstone.slot_generation {
        return Some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    }
    if decision.slot_generation != tombstone.slot_generation {
        return None;
    }
    if decision.creator_pid != tombstone.creator_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if decision.target_pid != tombstone.target_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    if decision.endpoint_pid != tombstone.endpoint_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    let Some(endpoint_event) = tombstone.endpoint_offer_event else {
        return Some(ExecutionLifecycleCoreErrorV1::StateMismatch);
    };
    if decision.binding_generation != tombstone.binding_generation
        || decision.endpoint_delivery_generation != endpoint_event.delivery_generation
        || decision.endpoint_event_sequence != endpoint_event.event_sequence
    {
        return Some(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if decision.offer_digest != tombstone.offer_digest
        || decision.endpoint_event_digest != endpoint_event.event_digest
    {
        return Some(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    if tombstone.decision_digest.is_zero() {
        return Some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    }
    Some(
        if decision.mechanism_plan.envelope_digest == tombstone.mechanism_plan_digest
            && decision.decision_digest == tombstone.decision_digest
        {
            ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
        } else {
            ExecutionLifecycleCoreErrorV1::WrongDigest
        },
    )
}

fn classify_terminal_rejection(
    slot: &ExecutionLifecycleSlotV1,
    decision: ExecutionLifecycleRejectDecisionFactsV1,
) -> Option<ExecutionLifecycleCoreErrorV1> {
    let Some(tombstone) = slot.tombstone else {
        return (decision.slot_generation < slot.generation_counter)
            .then_some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    };
    if decision.slot_generation < tombstone.slot_generation {
        return Some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    }
    if decision.slot_generation != tombstone.slot_generation {
        return None;
    }
    if decision.creator_pid != tombstone.creator_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if decision.target_pid != tombstone.target_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    if decision.endpoint_pid != tombstone.endpoint_pid {
        return Some(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    let Some(endpoint_event) = tombstone.endpoint_offer_event else {
        return Some(ExecutionLifecycleCoreErrorV1::StateMismatch);
    };
    if decision.binding_generation != tombstone.binding_generation
        || decision.endpoint_delivery_generation != endpoint_event.delivery_generation
    {
        return Some(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if decision.offer_digest != tombstone.offer_digest
        || decision.endpoint_event_digest != endpoint_event.event_digest
    {
        return Some(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    if tombstone.decision_digest.is_zero() {
        return Some(ExecutionLifecycleCoreErrorV1::StaleReplay);
    }
    Some(
        if decision.decision_digest == tombstone.decision_digest
            && decision.reason == tombstone.invalidation_reason
            && decision.target_disposition == tombstone.invalidation_target_disposition
            && tombstone.invalidation_last_complete_transition
                == ExecutionLifecycleLastTransitionV1::OfferDelivered
        {
            ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
        } else {
            ExecutionLifecycleCoreErrorV1::WrongDigest
        },
    )
}

#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "terminal commit replay is part of the AArch64 syscall-632 path"
    )
)]
fn terminal_commit_projection(
    slot: &ExecutionLifecycleSlotV1,
    creator_pid: u32,
    permit: ExecutionLifecyclePermitProjectionV1,
) -> Result<ExecutionLifecycleProspectiveAdmissionProjectionV1, ExecutionLifecycleCoreErrorV1> {
    let Some(tombstone) = slot.tombstone else {
        return Err(if permit.slot_generation < slot.generation_counter {
            ExecutionLifecycleCoreErrorV1::StaleReplay
        } else {
            ExecutionLifecycleCoreErrorV1::StateMismatch
        });
    };
    if permit.slot_generation < tombstone.slot_generation {
        return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
    }
    if permit.slot_generation != tombstone.slot_generation {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    if creator_pid != permit.creator_pid || permit.creator_pid != tombstone.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if permit.target_pid != tombstone.target_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    if permit.endpoint_pid != tombstone.endpoint_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    let Some(endpoint_event) = tombstone.endpoint_offer_event else {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    };
    let Some(permit_event) = tombstone.creator_permit_event else {
        return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
    };
    if permit.binding_generation != tombstone.binding_generation
        || permit.endpoint_delivery_generation != endpoint_event.delivery_generation
        || permit.permit_generation != tombstone.permit_generation
        || permit.creator_delivery_generation != permit_event.delivery_generation
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if permit.offer_digest != tombstone.offer_digest
        || permit.permit_digest != tombstone.permit_digest
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    let Some(admitted_event) = tombstone.creator_admitted_event else {
        return Err(ExecutionLifecycleCoreErrorV1::StaleReplay);
    };
    Ok(ExecutionLifecycleProspectiveAdmissionProjectionV1 {
        commit: ExecutionLifecycleCommitProjectionV1 {
            permit,
            target_pid: tombstone.target_pid,
            target_root: tombstone.target_root,
            target_address_space_incarnation: tombstone.target_address_space_incarnation,
            target_address_revision: tombstone.target_address_revision,
            creation_transaction_generation: tombstone.creation_transaction_generation,
            creation_endpoint_pid: tombstone.creation_endpoint_pid,
            creation_endpoint_binding_generation: tombstone.creation_endpoint_binding_generation,
            creation_registration_nonce: tombstone.creation_registration_nonce,
            creation_registration_digest: tombstone.creation_registration_digest,
            admitted_mirror_generation: tombstone.admitted_mirror_generation,
            acceptance_eligible: false,
            release_proof: false,
        },
        creator_delivery_generation: admitted_event.delivery_generation,
        creator_event_sequence: admitted_event.event_sequence,
        acceptance_eligible: false,
        release_proof: false,
    })
}

#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "terminal commit replay is part of the AArch64 syscall-632 path"
    )
)]
fn classify_terminal_commit_digests(
    slot: &ExecutionLifecycleSlotV1,
    digests: ExecutionLifecycleAdmissionDigestSetV1,
) -> ExecutionLifecycleCoreErrorV1 {
    let Some(tombstone) = slot.tombstone else {
        return ExecutionLifecycleCoreErrorV1::StateMismatch;
    };
    let Some(admitted_event) = tombstone.creator_admitted_event else {
        return ExecutionLifecycleCoreErrorV1::StaleReplay;
    };
    if digests.admitted_receipt_digest == tombstone.admitted_receipt_digest
        && digests.creator_event_digest == admitted_event.event_digest
        && digests.creator_ack_digest == admitted_event.ack_digest
    {
        ExecutionLifecycleCoreErrorV1::DuplicateOrReplay
    } else {
        ExecutionLifecycleCoreErrorV1::WrongDigest
    }
}

fn validate_offer(
    offer: ExecutionLifecycleOfferFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    match offer.operation {
        ExecutionLifecycleOperationV1::InitialProcess => validate_initial_process_offer(offer),
        ExecutionLifecycleOperationV1::ThreadClone => validate_thread_clone_offer(offer),
        ExecutionLifecycleOperationV1::Invalid => {
            Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        }
    }
}

/// A clone offer is built by the Kernel at the parent's capture
/// (`ThreadParentCapturedClosed`): the creator is the parked parent, the
/// target the reserved closed child, and the target address facts are the
/// parent's captured origin. It carries no creation binding, so every
/// creation field is zero, and the opaque policy payload must name exactly
/// the same parent, child and origin.
fn validate_thread_clone_offer(
    offer: ExecutionLifecycleOfferFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if !abi::proc::is_dynamic_pid_v1(offer.creator_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(offer.endpoint_pid)
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
    }
    if !abi::proc::is_dynamic_pid_v1(offer.target_pid) {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidTargetIdentity);
    }
    if offer.creator_pid == offer.target_pid
        || offer.endpoint_pid == offer.target_pid
        || offer.creator_pid == offer.endpoint_pid
    {
        return Err(ExecutionLifecycleCoreErrorV1::AliasedIdentity);
    }
    if offer.target_root == 0
        || offer.target_root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidRoot);
    }
    if offer.target_address_space_incarnation == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressSpaceIncarnation);
    }
    if offer.target_address_revision == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressRevision);
    }
    if offer.creation_transaction_generation != 0
        || offer.creation_endpoint_pid != 0
        || offer.creation_endpoint_binding_generation != 0
        || !offer.creation_registration_nonce.is_zero()
        || !offer.creation_registration_digest.is_zero()
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
    }
    if offer.binding_generation == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidGeneration);
    }
    if offer.operation_sequence == 0 || offer.correlation_nonce.is_zero() {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidSequence);
    }
    validate_nonzero_digests(&[offer.offer_digest, offer.endpoint_binding_digest])?;
    validate_policy_envelope(offer.policy_envelope)?;
    let payload =
        ExecutionLifecycleThreadClonePolicyPayloadV1::from_le_bytes(&offer.policy_envelope.payload)
            .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
    if payload.parent_pid != offer.creator_pid
        || payload.child_pid != offer.target_pid
        || payload.parent_root != offer.target_root
        || payload.parent_address_space_incarnation != offer.target_address_space_incarnation
        || payload.parent_address_revision != offer.target_address_revision
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidEnvelope);
    }
    Ok(())
}

fn validate_initial_process_offer(
    offer: ExecutionLifecycleOfferFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(offer.creator_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(offer.endpoint_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(offer.creation_endpoint_pid)
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
    }
    if !abi::proc::is_dynamic_pid_v1(offer.target_pid) {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidTargetIdentity);
    }
    if offer.creator_pid == offer.target_pid
        || offer.endpoint_pid == offer.target_pid
        || offer.creator_pid == offer.endpoint_pid
        || offer.creation_endpoint_pid == offer.target_pid
    {
        return Err(ExecutionLifecycleCoreErrorV1::AliasedIdentity);
    }
    if offer.target_root == 0
        || offer.target_root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidRoot);
    }
    if offer.target_address_space_incarnation == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressSpaceIncarnation);
    }
    if offer.target_address_revision == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidAddressRevision);
    }
    if offer.creation_transaction_generation == 0
        || offer.binding_generation == 0
        || offer.creation_endpoint_binding_generation == 0
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidGeneration);
    }
    if offer.operation_sequence == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidSequence);
    }
    if offer.correlation_nonce.is_zero() || offer.creation_registration_nonce.is_zero() {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidSequence);
    }
    validate_nonzero_digests(&[
        offer.offer_digest,
        offer.endpoint_binding_digest,
        offer.creation_registration_digest,
    ])?;
    validate_policy_envelope(offer.policy_envelope)
}

fn validate_policy_envelope(
    envelope: ExecutionLifecyclePolicyEnvelopeV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    let thread_clone = envelope.operation == ExecutionLifecycleOperationV1::ThreadClone as u16;
    let (schema, payload_len) = if thread_clone {
        (
            EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
            EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
        )
    } else if envelope.operation == ExecutionLifecycleOperationV1::InitialProcess as u16 {
        (
            EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
            EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
        )
    } else {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidEnvelope);
    };
    if envelope.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1
        || envelope.schema != schema
        || envelope.payload_len != payload_len
        || envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.reserved1 != [0; 32]
        || envelope.payload[usize::from(payload_len)..]
            .iter()
            .any(|byte| *byte != 0)
        || envelope.envelope_digest.is_zero()
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidEnvelope);
    }
    if thread_clone {
        let payload =
            ExecutionLifecycleThreadClonePolicyPayloadV1::from_le_bytes(&envelope.payload)
                .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
        abi::execution_lifecycle_clone::validate_thread_clone_policy_payload_v1(&payload)
            .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
    }
    Ok(())
}

fn validate_mechanism_plan(
    envelope: ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    let thread_clone = envelope.operation == ExecutionLifecycleOperationV1::ThreadClone as u16;
    let (schema, payload_len) = if thread_clone {
        (
            EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
            EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
        )
    } else if envelope.operation == ExecutionLifecycleOperationV1::InitialProcess as u16 {
        (
            EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1,
            EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
        )
    } else {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidEnvelope);
    };
    if envelope.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1
        || envelope.schema != schema
        || envelope.payload_len != payload_len
        || envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.reserved1 != [0; 32]
        || envelope.payload[usize::from(payload_len)..]
            .iter()
            .any(|byte| *byte != 0)
        || envelope.envelope_digest.is_zero()
    {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidEnvelope);
    }
    if thread_clone {
        let plan = ExecutionCloneMechanismPlanPayloadV1::from_le_bytes(&envelope.payload)
            .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
        abi::execution_lifecycle_clone::validate_execution_clone_mechanism_plan_payload_v1(&plan)
            .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
    }
    Ok(())
}

fn validate_permit_decision_shape(
    decision: ExecutionLifecyclePermitDecisionFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if decision.lane != ExecutionLifecycleDeliveryLaneV1::Endpoint {
        return Err(ExecutionLifecycleCoreErrorV1::WrongLane);
    }
    if !matches!(
        decision.operation,
        ExecutionLifecycleOperationV1::InitialProcess | ExecutionLifecycleOperationV1::ThreadClone
    ) || decision.mechanism_plan.operation != decision.operation as u16
    {
        return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
    }
    if decision.acceptance_eligible || decision.release_proof {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    if decision.endpoint_event_sequence == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidSequence);
    }
    validate_nonzero_digests(&[
        decision.offer_digest,
        decision.endpoint_event_digest,
        decision.mechanism_plan.envelope_digest,
        decision.decision_digest,
    ])?;
    validate_mechanism_plan(decision.mechanism_plan)
}

fn validate_reject_decision_shape(
    decision: ExecutionLifecycleRejectDecisionFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if !matches!(
        decision.operation,
        ExecutionLifecycleOperationV1::InitialProcess | ExecutionLifecycleOperationV1::ThreadClone
    ) {
        return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
    }
    if decision.acceptance_eligible || decision.release_proof {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    validate_nonzero_digests(&[
        decision.offer_digest,
        decision.endpoint_event_digest,
        decision.decision_digest,
    ])?;
    if !linux_reject_reason_disposition_is_valid(decision.reason, decision.target_disposition) {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    Ok(())
}

fn validate_decision_identity(
    slot: &ExecutionLifecycleSlotV1,
    offer: ExecutionLifecycleOfferFactsV1,
    endpoint_pid: u32,
    decision: ExecutionLifecyclePermitDecisionFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if decision.operation != offer.operation {
        return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
    }
    if endpoint_pid != decision.endpoint_pid || decision.endpoint_pid != offer.endpoint_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    if decision.creator_pid != offer.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if decision.target_pid != offer.target_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    let endpoint_event = slot
        .endpoint_offer_event
        .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
    if decision.slot_generation != slot.generation_counter
        || decision.binding_generation != offer.binding_generation
        || decision.endpoint_delivery_generation != endpoint_event.delivery_generation
        || decision.endpoint_event_sequence != endpoint_event.event_sequence
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if decision.offer_digest != offer.offer_digest
        || decision.endpoint_event_digest != endpoint_event.event_digest
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    if offer.operation == ExecutionLifecycleOperationV1::ThreadClone {
        validate_clone_plan_binds_offer(offer, decision.mechanism_plan)?;
    }
    Ok(())
}

/// The clone plan names exactly the offered child and parked parent and is
/// bound to this offer, its opaque policy envelope and endpoint binding.
fn validate_clone_plan_binds_offer(
    offer: ExecutionLifecycleOfferFactsV1,
    envelope: ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    let plan = ExecutionCloneMechanismPlanPayloadV1::from_le_bytes(&envelope.payload)
        .map_err(|_| ExecutionLifecycleCoreErrorV1::InvalidEnvelope)?;
    if plan.child_pid != offer.target_pid || plan.parent_pid != offer.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    if plan.endpoint_binding_generation != offer.binding_generation {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if plan.offer_digest != offer.offer_digest
        || plan.policy_envelope_digest != offer.policy_envelope.envelope_digest
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    Ok(())
}

fn validate_rejection_identity(
    slot: &ExecutionLifecycleSlotV1,
    offer: ExecutionLifecycleOfferFactsV1,
    endpoint_pid: u32,
    decision: ExecutionLifecycleRejectDecisionFactsV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if decision.operation != offer.operation {
        return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
    }
    if endpoint_pid != decision.endpoint_pid || decision.endpoint_pid != offer.endpoint_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    if decision.creator_pid != offer.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if decision.target_pid != offer.target_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    let endpoint_event = slot
        .endpoint_offer_event
        .ok_or(ExecutionLifecycleCoreErrorV1::StateMismatch)?;
    if decision.slot_generation != slot.generation_counter
        || decision.binding_generation != offer.binding_generation
        || decision.endpoint_delivery_generation != endpoint_event.delivery_generation
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if decision.offer_digest != offer.offer_digest
        || decision.endpoint_event_digest != endpoint_event.event_digest
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    Ok(())
}

fn linux_reject_reason_disposition_is_valid(
    reason: ExecutionLifecycleReasonV1,
    disposition: ExecutionLifecycleTargetDispositionV1,
) -> bool {
    matches!(
        (reason, disposition),
        (
            ExecutionLifecycleReasonV1::PolicyRejected
                | ExecutionLifecycleReasonV1::RegistryConflict
                | ExecutionLifecycleReasonV1::MechanismRejected
                | ExecutionLifecycleReasonV1::PayloadInvalid,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
        ) | (
            ExecutionLifecycleReasonV1::TargetQuarantined,
            ExecutionLifecycleTargetDispositionV1::OutcomeUnknown,
        ) | (
            ExecutionLifecycleReasonV1::TargetAbsent,
            ExecutionLifecycleTargetDispositionV1::TargetAbsent,
        )
    )
}

#[cfg(any(test, target_arch = "aarch64"))]
fn invalidation_target_disposition(
    reason: ExecutionLifecycleReasonV1,
) -> Result<ExecutionLifecycleTargetDispositionV1, ExecutionLifecycleCoreErrorV1> {
    match reason {
        ExecutionLifecycleReasonV1::PolicyRejected
        | ExecutionLifecycleReasonV1::EndpointLost
        | ExecutionLifecycleReasonV1::CreatorLost
        | ExecutionLifecycleReasonV1::RegistryConflict
        | ExecutionLifecycleReasonV1::MechanismRejected
        | ExecutionLifecycleReasonV1::PayloadInvalid => {
            Ok(ExecutionLifecycleTargetDispositionV1::ClosedPresent)
        }
        ExecutionLifecycleReasonV1::TargetTeardown | ExecutionLifecycleReasonV1::TargetAbsent => {
            Ok(ExecutionLifecycleTargetDispositionV1::TargetAbsent)
        }
        ExecutionLifecycleReasonV1::TargetQuarantined => {
            Ok(ExecutionLifecycleTargetDispositionV1::OutcomeUnknown)
        }
        _ => Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn last_complete_transition_for_phase(
    phase: ExecutionLifecycleSlotPhaseV1,
) -> Result<ExecutionLifecycleLastTransitionV1, ExecutionLifecycleCoreErrorV1> {
    match phase {
        ExecutionLifecycleSlotPhaseV1::OfferReserved => {
            Ok(ExecutionLifecycleLastTransitionV1::OfferReserved)
        }
        ExecutionLifecycleSlotPhaseV1::OfferAvailable
        | ExecutionLifecycleSlotPhaseV1::OfferDelivering => {
            Ok(ExecutionLifecycleLastTransitionV1::OfferAvailable)
        }
        ExecutionLifecycleSlotPhaseV1::OfferDelivered
        | ExecutionLifecycleSlotPhaseV1::PolicyDecisionApplying => {
            Ok(ExecutionLifecycleLastTransitionV1::OfferDelivered)
        }
        ExecutionLifecycleSlotPhaseV1::PermitAvailable
        | ExecutionLifecycleSlotPhaseV1::PermitDelivering => {
            Ok(ExecutionLifecycleLastTransitionV1::PermitAvailable)
        }
        ExecutionLifecycleSlotPhaseV1::PermitDelivered
        | ExecutionLifecycleSlotPhaseV1::CommitConsuming => {
            Ok(ExecutionLifecycleLastTransitionV1::PermitDelivered)
        }
        ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable
        | ExecutionLifecycleSlotPhaseV1::AdmissionDelivering => {
            Ok(ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable)
        }
        ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
        | ExecutionLifecycleSlotPhaseV1::CreatorAcking => {
            Ok(ExecutionLifecycleLastTransitionV1::AdmittedReceiptDelivered)
        }
        _ => Err(ExecutionLifecycleCoreErrorV1::StateMismatch),
    }
}

#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "permit commit validation is part of the AArch64 syscall-632 path"
    )
)]
fn validate_permit_identity(
    slot: &ExecutionLifecycleSlotV1,
    offer: ExecutionLifecycleOfferFactsV1,
    creator_pid: u32,
    permit: ExecutionLifecyclePermitProjectionV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if permit.operation != offer.operation
        || permit.operation == ExecutionLifecycleOperationV1::Invalid
    {
        return Err(ExecutionLifecycleCoreErrorV1::UnsupportedOperation);
    }
    if permit.acceptance_eligible || permit.release_proof {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    if creator_pid != permit.creator_pid || permit.creator_pid != offer.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if permit.target_pid != offer.target_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongTarget);
    }
    if permit.endpoint_pid != offer.endpoint_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    if permit.slot_generation != slot.generation_counter
        || permit.binding_generation != offer.binding_generation
        || permit.endpoint_delivery_generation != slot.endpoint_delivery_counter
        || permit.permit_generation != slot.permit_counter
        || permit.creator_delivery_generation != slot.creator_delivery_counter
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if permit.offer_digest != offer.offer_digest || slot.permit != Some(permit) {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    Ok(())
}

fn validate_endpoint_identity(
    endpoint_pid: u32,
    binding_generation: u64,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(endpoint_pid) {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
    }
    if binding_generation == 0 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidGeneration);
    }
    Ok(())
}

fn validate_nonzero_digests(digests: &[Digest256]) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if digests.iter().any(Digest256::is_zero) {
        Err(ExecutionLifecycleCoreErrorV1::ZeroDigest)
    } else {
        Ok(())
    }
}

fn compare_ack(
    actual: ExecutionLifecycleAckProjectionV1,
    expected: ExecutionLifecycleAckProjectionV1,
) -> Result<(), ExecutionLifecycleCoreErrorV1> {
    if actual.lane != expected.lane || actual.event_kind != expected.event_kind {
        return Err(ExecutionLifecycleCoreErrorV1::WrongLane);
    }
    if actual.creator_pid != expected.creator_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongCreator);
    }
    if actual.endpoint_pid != expected.endpoint_pid {
        return Err(ExecutionLifecycleCoreErrorV1::WrongEndpoint);
    }
    if actual.slot_index != expected.slot_index
        || actual.slot_generation != expected.slot_generation
        || actual.binding_generation != expected.binding_generation
        || actual.delivery_generation != expected.delivery_generation
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongGeneration);
    }
    if actual.event_digest != expected.event_digest
        || actual.payload_digest != expected.payload_digest
        || actual.ack_digest != expected.ack_digest
    {
        return Err(ExecutionLifecycleCoreErrorV1::WrongDigest);
    }
    if actual.acceptance_eligible || actual.release_proof {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn delivery_projection(
    lane: ExecutionLifecycleDeliveryLaneV1,
    event_kind: ExecutionLifecycleEventKindV1,
    slot_index: usize,
    slot_generation: u64,
    event: RetainedEventIdentityV1,
    offer: ExecutionLifecycleOfferFactsV1,
    policy_envelope: Option<ExecutionLifecyclePolicyEnvelopeV1>,
    mechanism_plan: Option<ExecutionLifecycleMechanismPlanEnvelopeV1>,
) -> ExecutionLifecycleDeliveryProjectionV1 {
    ExecutionLifecycleDeliveryProjectionV1 {
        lane,
        event_kind,
        operation: offer.operation,
        slot_index,
        creator_pid: offer.creator_pid,
        target_pid: offer.target_pid,
        endpoint_pid: offer.endpoint_pid,
        slot_generation,
        binding_generation: offer.binding_generation,
        delivery_generation: event.delivery_generation,
        event_sequence: event.event_sequence,
        offer_digest: offer.offer_digest,
        payload_digest: event.payload_digest,
        event_digest: event.event_digest,
        policy_envelope,
        mechanism_plan,
        acceptance_eligible: false,
        release_proof: false,
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn is_pre_admission_phase(phase: ExecutionLifecycleSlotPhaseV1) -> bool {
    matches!(
        phase,
        ExecutionLifecycleSlotPhaseV1::OfferAvailable
            | ExecutionLifecycleSlotPhaseV1::OfferDelivered
            | ExecutionLifecycleSlotPhaseV1::PermitAvailable
            | ExecutionLifecycleSlotPhaseV1::PermitDelivered
    )
}

#[cfg(any(test, target_arch = "aarch64"))]
fn retained_mechanism_registry_topology_v1(
    slot: &ExecutionLifecycleSlotV1,
) -> Result<(u64, u64), ExecutionLifecycleCoreErrorV1> {
    let Some(plan) = slot.mechanism_plan else {
        return if slot.permit.is_none() {
            Ok((0, 0))
        } else {
            Err(ExecutionLifecycleCoreErrorV1::StateMismatch)
        };
    };
    if slot.permit.is_none() {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    validate_mechanism_plan(plan)?;
    let mut registry_bytes = [0_u8; 8];
    registry_bytes.copy_from_slice(&plan.payload[40..48]);
    let mut topology_bytes = [0_u8; 8];
    topology_bytes.copy_from_slice(&plan.payload[48..56]);
    let registry_generation = u64::from_le_bytes(registry_bytes);
    let topology_sequence = u64::from_le_bytes(topology_bytes);
    if (registry_generation == 0) != (topology_sequence == 0) {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    Ok((registry_generation, topology_sequence))
}

#[cfg(any(test, target_arch = "aarch64"))]
fn pid_exit_phase_after_invalidation_audience_retirement(
    phase: ExecutionLifecycleSlotPhaseV1,
    prior_audience: u16,
    retired_audience: u16,
) -> Result<Option<ExecutionLifecycleSlotPhaseV1>, ExecutionLifecycleCoreErrorV1> {
    let endpoint = abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
    let creator = abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
    let known = endpoint | creator;
    if prior_audience == 0
        || prior_audience & !known != 0
        || retired_audience == 0
        || retired_audience & !prior_audience != 0
    {
        return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
    }
    let remaining = prior_audience & !retired_audience;
    match phase {
        ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable
        | ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivered
            if prior_audience & endpoint != 0 =>
        {
            if remaining == 0 {
                Ok(None)
            } else if remaining & endpoint != 0 {
                Ok(Some(phase))
            } else if remaining == creator {
                Ok(Some(
                    ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable,
                ))
            } else {
                Err(ExecutionLifecycleCoreErrorV1::StateMismatch)
            }
        }
        ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable
        | ExecutionLifecycleSlotPhaseV1::InvalidationCreatorDelivered
            if prior_audience == creator =>
        {
            if remaining == 0 {
                Ok(None)
            } else if remaining == creator {
                Ok(Some(phase))
            } else {
                Err(ExecutionLifecycleCoreErrorV1::StateMismatch)
            }
        }
        _ => Err(ExecutionLifecycleCoreErrorV1::ReorderedTransition),
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn is_post_admission_phase(phase: ExecutionLifecycleSlotPhaseV1) -> bool {
    matches!(
        phase,
        ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable
            | ExecutionLifecycleSlotPhaseV1::AdmissionDelivering
            | ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
            | ExecutionLifecycleSlotPhaseV1::CreatorAcking
    )
}

fn checked_next(current: u64) -> Result<u64, ExecutionLifecycleCoreErrorV1> {
    current
        .checked_add(1)
        .filter(|next| *next != 0)
        .ok_or(ExecutionLifecycleCoreErrorV1::SequenceExhausted)
}

const _: () = {
    assert!(EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 == 64);
    assert!(EXECUTION_LIFECYCLE_PER_PID_MIRROR_CAPACITY_V1 == abi::proc::PID_SLOT_COUNT_V1);
    assert!(
        core::mem::size_of::<
            ExecutionLifecycleCoreV1<
                EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
                { abi::proc::PID_SLOT_COUNT_V1 },
            >,
        >() <= abi::execution_lifecycle::EXECUTION_LIFECYCLE_CORE_MAX_BYTES_V1
    );
};

#[cfg(test)]
mod tests {
    use super::*;

    type TestCore = ExecutionLifecycleCoreV1<64, 128>;

    fn reserve_single_pid_exit(
        core: &mut TestCore,
        pid: u32,
    ) -> Result<ExecutionLifecyclePidExitGateV1, ExecutionLifecycleCoreErrorV1> {
        let prior = core.pid_exit_gates[abi::proc::pid_slot_v1(pid)];
        core.reserve_pid_exit_cohort(core::slice::from_ref(&pid))?;
        Ok(prior)
    }

    fn abort_single_pid_exit(
        core: &mut TestCore,
        pid: u32,
        prior: ExecutionLifecyclePidExitGateV1,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        let index = abi::proc::pid_slot_v1(pid);
        if core.pid_exit_prior_gates[index] != prior {
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        }
        core.abort_pid_exit_cohort()
    }

    fn commit_single_pid_exit(
        core: &mut TestCore,
        pid: u32,
    ) -> Result<(), ExecutionLifecycleCoreErrorV1> {
        core.commit_pid_exit_cohort(core::slice::from_ref(&pid))
    }

    fn dynamic_pid(slot: u32) -> u32 {
        dynamic_pid_generation(slot, 1)
    }

    fn dynamic_pid_generation(slot: u32, generation: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | slot
    }

    fn digest(byte: u8) -> Digest256 {
        Digest256::from_bytes([byte; 32])
    }

    fn policy_envelope(byte: u8) -> ExecutionLifecyclePolicyEnvelopeV1 {
        ExecutionLifecyclePolicyEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            payload_len: EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: digest(byte),
            reserved1: [0; 32],
        }
    }

    fn mechanism_plan(byte: u8) -> ExecutionLifecycleMechanismPlanEnvelopeV1 {
        ExecutionLifecycleMechanismPlanEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            payload_len: EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: digest(byte),
            reserved1: [0; 32],
        }
    }

    fn offer(sequence: u64, target_slot: u32, byte: u8) -> ExecutionLifecycleOfferFactsV1 {
        ExecutionLifecycleOfferFactsV1 {
            operation: ExecutionLifecycleOperationV1::InitialProcess,
            creator_pid: 1,
            target_pid: dynamic_pid(target_slot),
            endpoint_pid: 2,
            target_root: 0x4000,
            target_address_space_incarnation: 9,
            target_address_revision: 11,
            creation_transaction_generation: sequence,
            creation_endpoint_pid: 1,
            creation_endpoint_binding_generation: 13,
            creation_registration_nonce: Correlation128::from_u128(
                u128::from(sequence) | (1 << 96),
            ),
            creation_registration_digest: digest(byte.wrapping_add(0x31)),
            binding_generation: 7,
            operation_sequence: sequence,
            correlation_nonce: Correlation128::from_u128(u128::from(sequence)),
            offer_digest: digest(byte),
            endpoint_binding_digest: digest(0xE1),
            policy_envelope: policy_envelope(byte.wrapping_add(1)),
        }
    }

    fn publish_offer(
        core: &mut TestCore,
        offer: ExecutionLifecycleOfferFactsV1,
        event_byte: u8,
    ) -> ExecutionLifecycleOfferReservationProjectionV1 {
        core.reserve_initial_process_offer(offer)
            .unwrap()
            .publish(digest(event_byte.wrapping_add(0x40)), digest(event_byte))
            .unwrap()
    }

    fn deliver_offer(core: &mut TestCore) -> ExecutionLifecycleDeliveryProjectionV1 {
        let claim = core.claim_endpoint_event(2, 7).unwrap();
        let projection = claim.projection();
        assert!(projection.policy_envelope.is_some());
        claim.complete().unwrap()
    }

    fn permit_decision(
        event: ExecutionLifecycleDeliveryProjectionV1,
        byte: u8,
    ) -> ExecutionLifecyclePermitDecisionFactsV1 {
        ExecutionLifecyclePermitDecisionFactsV1 {
            lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
            operation: ExecutionLifecycleOperationV1::InitialProcess,
            slot_index: event.slot_index,
            creator_pid: event.creator_pid,
            target_pid: event.target_pid,
            endpoint_pid: event.endpoint_pid,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.delivery_generation,
            endpoint_event_sequence: event.event_sequence,
            offer_digest: event.offer_digest,
            endpoint_event_digest: event.event_digest,
            mechanism_plan: mechanism_plan(byte),
            decision_digest: digest(byte.wrapping_add(1)),
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    fn permit_digests(byte: u8) -> ExecutionLifecyclePermitDigestSetV1 {
        ExecutionLifecyclePermitDigestSetV1 {
            permit_digest: digest(byte.wrapping_add(2)),
            creator_event_digest: digest(byte.wrapping_add(3)),
        }
    }

    fn reject_decision(
        event: ExecutionLifecycleDeliveryProjectionV1,
        reason: ExecutionLifecycleReasonV1,
        target_disposition: ExecutionLifecycleTargetDispositionV1,
        byte: u8,
    ) -> ExecutionLifecycleRejectDecisionFactsV1 {
        ExecutionLifecycleRejectDecisionFactsV1 {
            operation: ExecutionLifecycleOperationV1::InitialProcess,
            slot_index: event.slot_index,
            creator_pid: event.creator_pid,
            target_pid: event.target_pid,
            endpoint_pid: event.endpoint_pid,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.delivery_generation,
            offer_digest: event.offer_digest,
            endpoint_event_digest: event.event_digest,
            reason,
            target_disposition,
            decision_digest: digest(byte),
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    fn install_permit(
        core: &mut TestCore,
        decision: ExecutionLifecyclePermitDecisionFactsV1,
        byte: u8,
    ) -> ExecutionLifecyclePermitProjectionV1 {
        let claim = core.begin_permit_decision(2, decision).unwrap();
        let projection = claim.projection();
        assert_ne!(projection.permit_generation, 0);
        assert_ne!(projection.creator_delivery_generation, 0);
        assert_ne!(projection.creator_event_sequence, 0);
        claim.commit(permit_digests(byte)).unwrap()
    }

    fn deliver_permit(core: &mut TestCore) {
        let claim = core.claim_creator_event(1, 7).unwrap();
        assert_eq!(
            claim.projection().event_kind,
            ExecutionLifecycleEventKindV1::Permit
        );
        assert!(claim.projection().mechanism_plan.is_some());
        claim.complete().unwrap();
    }

    fn admission_digests(byte: u8) -> ExecutionLifecycleAdmissionDigestSetV1 {
        ExecutionLifecycleAdmissionDigestSetV1 {
            admitted_receipt_digest: digest(byte),
            creator_event_digest: digest(byte.wrapping_add(1)),
            creator_ack_digest: digest(byte.wrapping_add(2)),
        }
    }

    fn invalidation_digests(byte: u8) -> ExecutionLifecycleInvalidationDigestSetV1 {
        ExecutionLifecycleInvalidationDigestSetV1 {
            invalidation_digest: digest(byte),
            endpoint_event_digest: digest(byte.wrapping_add(1)),
            endpoint_ack_digest: digest(byte.wrapping_add(2)),
            creator_event_digest: digest(byte.wrapping_add(3)),
            creator_ack_digest: digest(byte.wrapping_add(4)),
        }
    }

    fn pid_exit_context(
        core: &TestCore,
        projection: ExecutionLifecycleOfferReservationProjectionV1,
        offer_digest: Digest256,
        byte: u8,
    ) -> ExecutionLifecyclePidExitInvalidationContextV1 {
        let slot = &core.slots[projection.slot_index];
        ExecutionLifecyclePidExitInvalidationContextV1 {
            slot_generation: projection.slot_generation,
            offer_digest,
            phase: slot.phase,
            permit_digest: slot
                .permit
                .map_or(Digest256::zero(), |permit| permit.permit_digest),
            endpoint_lost: invalidation_digests(byte),
            creator_lost: invalidation_digests(byte.wrapping_add(0x10)),
            target_teardown: invalidation_digests(byte.wrapping_add(0x20)),
        }
    }

    fn complete_next_initial_process(
        core: &mut TestCore,
        decision_byte: u8,
        admission_byte: u8,
    ) -> (
        ExecutionLifecyclePermitDecisionFactsV1,
        ExecutionLifecyclePermitProjectionV1,
        ExecutionLifecycleAdmissionDigestSetV1,
        ExecutionLifecycleAckProjectionV1,
    ) {
        let offer_event = {
            let claim = core.claim_endpoint_event(2, 7).unwrap();
            assert_eq!(
                claim.projection().event_kind,
                ExecutionLifecycleEventKindV1::Offer
            );
            claim.complete().unwrap()
        };
        let decision = permit_decision(offer_event, decision_byte);
        let permit = install_permit(core, decision, decision_byte);
        deliver_permit(core);
        let digests = admission_digests(admission_byte);
        core.begin_commit(1, permit)
            .unwrap()
            .commit(digests)
            .unwrap();
        core.claim_creator_event(1, 7).unwrap().complete().unwrap();
        let ack = core.expected_creator_ack(permit.slot_index).unwrap();
        core.begin_creator_ack(1, ack).unwrap().commit().unwrap();
        (decision, permit, digests, ack)
    }

    const CLONE_PARENT_SLOT: u32 = 20;
    const CLONE_PARENT_ROOT: u64 = 0x6b1b_7000;

    fn thread_clone_policy_envelope(
        parent_pid: u32,
        child_pid: u32,
        byte: u8,
    ) -> ExecutionLifecyclePolicyEnvelopeV1 {
        let payload = ExecutionLifecycleThreadClonePolicyPayloadV1 {
            version: abi::execution_lifecycle_clone::EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            syscall_nr: abi::execution_lifecycle_clone::LINUX_CLONE_SYSCALL_NR_V1,
            parent_pid,
            child_pid,
            raw_flags: 0x11,
            parent_root: CLONE_PARENT_ROOT,
            parent_address_space_incarnation: 9,
            parent_address_revision: 11,
            parent_trap_generation: 3,
            ..Default::default()
        };
        let mut envelope = policy_envelope(byte);
        envelope.schema = EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1;
        envelope.operation = ExecutionLifecycleOperationV1::ThreadClone as u16;
        envelope.payload_len = EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1;
        envelope.payload[..usize::from(EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1)]
            .copy_from_slice(&payload.to_le_bytes());
        envelope
    }

    /// The Kernel-built offer of a fork-style clone captured at the parked
    /// parent: no creation binding, the target address is the parent origin.
    fn thread_clone_offer(
        sequence: u64,
        child_slot: u32,
        byte: u8,
    ) -> ExecutionLifecycleOfferFactsV1 {
        let parent_pid = dynamic_pid(CLONE_PARENT_SLOT);
        let child_pid = dynamic_pid(child_slot);
        ExecutionLifecycleOfferFactsV1 {
            operation: ExecutionLifecycleOperationV1::ThreadClone,
            creator_pid: parent_pid,
            target_pid: child_pid,
            endpoint_pid: 2,
            target_root: CLONE_PARENT_ROOT,
            target_address_space_incarnation: 9,
            target_address_revision: 11,
            creation_transaction_generation: 0,
            creation_endpoint_pid: 0,
            creation_endpoint_binding_generation: 0,
            creation_registration_nonce: Correlation128::zero(),
            creation_registration_digest: Digest256::zero(),
            binding_generation: 7,
            operation_sequence: sequence,
            correlation_nonce: Correlation128::from_u128(u128::from(sequence)),
            offer_digest: digest(byte),
            endpoint_binding_digest: digest(0xE1),
            policy_envelope: thread_clone_policy_envelope(
                parent_pid,
                child_pid,
                byte.wrapping_add(1),
            ),
        }
    }

    fn clone_plan(offer: ExecutionLifecycleOfferFactsV1) -> ExecutionCloneMechanismPlanPayloadV1 {
        ExecutionCloneMechanismPlanPayloadV1 {
            version: abi::execution_lifecycle_clone::EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            flags: 0,
            child_pid: offer.target_pid,
            parent_pid: offer.creator_pid,
            address_space_mode:
                abi::execution_lifecycle_clone::ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
                    as u16,
            parent_disposition:
                abi::execution_lifecycle_clone::ExecutionCloneParentDispositionV1::ResumeWithChildTid
                    as u16,
            resource_operation_mask:
                abi::execution_lifecycle_clone::EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1,
            linux_group_id: offer.target_pid,
            linux_parent_group_id: offer.creator_pid,
            child_stack: 0,
            child_tls: 0,
            parent_tid_addr: 0,
            child_tid_addr: 0,
            clear_child_tid_addr: 0,
            parent_tid_value: 0,
            child_tid_value: 0,
            exit_signal: 17,
            plan_bits: 0,
            registry_generation: 3,
            topology_sequence: 4,
            endpoint_binding_generation: offer.binding_generation,
            mechanism_receipt_digest: digest(0x5A),
            policy_envelope_digest: offer.policy_envelope.envelope_digest,
            offer_digest: offer.offer_digest,
            reserved0: [0; 48],
        }
    }

    fn clone_plan_envelope(
        plan: ExecutionCloneMechanismPlanPayloadV1,
        byte: u8,
    ) -> ExecutionLifecycleMechanismPlanEnvelopeV1 {
        let mut envelope = mechanism_plan(byte);
        envelope.schema = EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1;
        envelope.operation = ExecutionLifecycleOperationV1::ThreadClone as u16;
        envelope.payload_len = EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1;
        envelope.payload[..usize::from(EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1)]
            .copy_from_slice(&plan.to_le_bytes());
        envelope
    }

    fn clone_permit_decision(
        event: ExecutionLifecycleDeliveryProjectionV1,
        plan: ExecutionCloneMechanismPlanPayloadV1,
        byte: u8,
    ) -> ExecutionLifecyclePermitDecisionFactsV1 {
        let mut decision = permit_decision(event, byte);
        decision.operation = ExecutionLifecycleOperationV1::ThreadClone;
        decision.mechanism_plan = clone_plan_envelope(plan, byte);
        decision
    }

    fn publish_thread_clone_offer(
        core: &mut TestCore,
        offer: ExecutionLifecycleOfferFactsV1,
        event_byte: u8,
    ) -> ExecutionLifecycleOfferReservationProjectionV1 {
        core.reserve_thread_clone_offer(offer)
            .unwrap()
            .publish(digest(event_byte.wrapping_add(0x40)), digest(event_byte))
            .unwrap()
    }

    fn cow_child_address() -> ExecutionLifecycleCloneChildAddressV1 {
        ExecutionLifecycleCloneChildAddressV1 {
            root: 0x7c2a_9000,
            address_space_incarnation: 21,
            address_revision: 1,
        }
    }

    #[test]
    fn endpoint_reject_is_permitless_shared_invalidation_with_exact_replay_tombstone() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0x24);
        let published = publish_offer(&mut core, original, 0x34);
        assert_ne!(published.endpoint_event_sequence, 0);
        let event = deliver_offer(&mut core);
        assert_ne!(event.payload_digest, event.offer_digest);
        let decision = reject_decision(
            event,
            ExecutionLifecycleReasonV1::PolicyRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            0x44,
        );
        let claim = core
            .begin_endpoint_rejection(original.endpoint_pid, decision)
            .unwrap();
        let prospective = claim.projection_without_digests();
        assert_eq!(
            prospective.last_complete_transition,
            ExecutionLifecycleLastTransitionV1::OfferDelivered
        );
        assert_eq!(
            prospective.target_disposition,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent
        );
        assert_eq!(
            prospective.audience_mask,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
        );
        assert_eq!(
            (
                prospective.registry_generation,
                prospective.topology_sequence
            ),
            (0, 0),
            "pre-permit invalidation must not invent registry/topology custody"
        );
        assert_ne!(prospective.invalidation_generation, 0);
        assert_ne!(prospective.endpoint_delivery_generation, 0);
        assert_ne!(prospective.creator_delivery_generation, 0);
        assert_ne!(prospective.endpoint_event_sequence, 0);
        assert_ne!(prospective.creator_event_sequence, 0);
        assert!(prospective.permit_digest.is_zero());
        assert!(!prospective.acceptance_eligible && !prospective.release_proof);
        let digests = invalidation_digests(0x54);
        let invalidation = claim.commit(digests).unwrap();
        assert_eq!(invalidation.digests, digests);
        assert_eq!(
            invalidation.last_complete_transition,
            ExecutionLifecycleLastTransitionV1::OfferDelivered
        );
        assert_eq!(
            invalidation.target_disposition,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent
        );
        assert!(core.slots[0].permit.is_none());
        assert_eq!(core.slots[0].decision_digest, decision.decision_digest);
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, decision)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );

        assert_eq!(
            core.claim_endpoint_event(original.endpoint_pid, original.binding_generation)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::EmptyQueue),
            "the core must not expose invalidation before the wire publication suffix"
        );
        let mut wrong_publication = invalidation;
        wrong_publication.slot_generation += 1;
        assert_eq!(
            core.publish_invalidated_exact(wrong_publication),
            Err(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::Invalidated),
            "wrong wire publication identity must be mutation-zero"
        );
        core.publish_invalidated_exact(invalidation).unwrap();
        core.claim_endpoint_event(original.endpoint_pid, original.binding_generation)
            .unwrap()
            .complete()
            .unwrap();
        let endpoint_ack = core.expected_endpoint_invalidation_ack(0).unwrap();
        core.begin_endpoint_invalidation_ack(original.endpoint_pid, endpoint_ack)
            .unwrap()
            .commit()
            .unwrap();
        core.claim_creator_event(original.creator_pid, original.binding_generation)
            .unwrap()
            .complete()
            .unwrap();
        let creator_ack = core.expected_creator_ack(0).unwrap();
        core.begin_creator_ack(original.creator_pid, creator_ack)
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, decision)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut wrong_digest = decision;
        wrong_digest.decision_digest = digest(0xFE);
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, wrong_digest)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
    }

    #[test]
    fn endpoint_reject_missing_transition_identity_and_reason_pairs_are_mutation_zero() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0x25);
        publish_offer(&mut core, original, 0x35);
        let undelivered_event = {
            let claim = core
                .claim_endpoint_event(original.endpoint_pid, original.binding_generation)
                .unwrap();
            claim.projection()
        };
        let exact = reject_decision(
            undelivered_event,
            ExecutionLifecycleReasonV1::RegistryConflict,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            0x45,
        );
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, exact)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferAvailable)
        );

        let event = deliver_offer(&mut core);
        let exact = reject_decision(
            event,
            ExecutionLifecycleReasonV1::TargetAbsent,
            ExecutionLifecycleTargetDispositionV1::TargetAbsent,
            0x46,
        );
        let mut wrong_pair = exact;
        wrong_pair.target_disposition = ExecutionLifecycleTargetDispositionV1::ClosedPresent;
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, wrong_pair)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        let mut disallowed_reason = exact;
        disallowed_reason.reason = ExecutionLifecycleReasonV1::EndpointLost;
        disallowed_reason.target_disposition = ExecutionLifecycleTargetDispositionV1::ClosedPresent;
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, disallowed_reason)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        let mut wrong_generation = exact;
        wrong_generation.slot_generation += 1;
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, wrong_generation)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongGeneration)
        );
        let mut wrong_identity = exact;
        wrong_identity.creator_pid = dynamic_pid(9);
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, wrong_identity)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongCreator)
        );
        let mut wrong_event = exact;
        wrong_event.endpoint_event_digest = digest(0xFD);
        assert_eq!(
            core.begin_endpoint_rejection(original.endpoint_pid, wrong_event)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
        assert!(core.slots[0].permit.is_none());
        assert!(core.slots[0].invalidation.is_none());

        {
            let claim = core
                .begin_endpoint_rejection(original.endpoint_pid, exact)
                .unwrap();
            assert_eq!(
                claim.projection_without_digests().target_disposition,
                ExecutionLifecycleTargetDispositionV1::TargetAbsent
            );
        }
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
        assert!(core.slots[0].decision_digest.is_zero());
    }

    #[test]
    fn missing_transition_keeps_target_closed() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x12), 0x32);
        let fabricated = ExecutionLifecyclePermitProjectionV1 {
            operation: ExecutionLifecycleOperationV1::InitialProcess,
            slot_index: 0,
            creator_pid: 1,
            target_pid: dynamic_pid(6),
            endpoint_pid: 2,
            slot_generation: 1,
            binding_generation: 7,
            endpoint_delivery_generation: 1,
            permit_generation: 1,
            creator_delivery_generation: 1,
            offer_digest: digest(0x12),
            permit_digest: digest(0x42),
            acceptance_eligible: false,
            release_proof: false,
        };
        assert_eq!(
            core.begin_commit(1, fabricated).err(),
            Some(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        assert_eq!(
            core.expected_creator_ack(0),
            Err(ExecutionLifecycleCoreErrorV1::StateMismatch)
        );
        assert!(core.admitted_mirror(dynamic_pid(6)).is_none());
    }

    #[test]
    fn ready_loss_consumes_commit_claim_into_sticky_quarantine() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x22), 0x32);
        let event = deliver_offer(&mut core);
        let permit = install_permit(&mut core, permit_decision(event, 0x42), 0x42);
        deliver_permit(&mut core);
        core.begin_commit(1, permit)
            .unwrap()
            .quarantine_closed_infallible();
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::QuarantinedClosed)
        );
        assert!(core.admitted_mirror(dynamic_pid(6)).is_none());
        assert_eq!(
            core.begin_commit(1, permit).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
    }

    #[test]
    fn wrong_lane_identity_generation_and_digest_are_mutation_zero() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x13), 0x33);
        let event = deliver_offer(&mut core);
        let decision = permit_decision(event, 0x43);
        let mut wrong = decision;
        wrong.lane = ExecutionLifecycleDeliveryLaneV1::Creator;
        assert_eq!(
            core.begin_permit_decision(2, wrong).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongLane)
        );
        let mut wrong = decision;
        wrong.endpoint_pid = 3;
        assert_eq!(
            core.begin_permit_decision(2, wrong).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongEndpoint)
        );
        let mut wrong = decision;
        wrong.slot_generation += 1;
        assert_eq!(
            core.begin_permit_decision(2, wrong).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongGeneration)
        );
        let mut wrong = decision;
        wrong.endpoint_event_digest = digest(0x99);
        assert_eq!(
            core.begin_permit_decision(2, wrong).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
    }

    #[test]
    fn duplicate_replay_and_sequence_gap_do_not_consume_live_state() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0x14);
        publish_offer(&mut core, original, 0x34);
        assert_eq!(
            core.reserve_initial_process_offer(original).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut altered_registration = original;
        altered_registration.creation_registration_nonce = Correlation128::from_u128(0xFEED);
        assert_eq!(
            core.reserve_initial_process_offer(altered_registration)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        let mut altered = offer(1, 7, 0x15);
        altered.policy_envelope = original.policy_envelope;
        assert_eq!(
            core.reserve_initial_process_offer(altered).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        assert_eq!(
            core.reserve_initial_process_offer(offer(3, 7, 0x16)).err(),
            Some(ExecutionLifecycleCoreErrorV1::ReorderedTransition)
        );
        let event = deliver_offer(&mut core);
        let decision = permit_decision(event, 0x44);
        install_permit(&mut core, decision, 0x44);
        assert_eq!(
            core.begin_permit_decision(2, decision).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
    }

    #[test]
    fn sixty_fifth_offer_fails_without_advancing_any_existing_slot() {
        let mut core = TestCore::new();
        for ordinal in 0..64 {
            let published = publish_offer(
                &mut core,
                offer(ordinal + 1, 6 + ordinal as u32, 0x20 + ordinal as u8),
                0x80 + ordinal as u8,
            );
            assert_eq!(published.slot_index, ordinal as usize);
        }
        assert_eq!(
            core.reserve_initial_process_offer(offer(65, 70, 0x70))
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::CapacityExhausted)
        );
        assert_eq!(core.occupied_slots(), 64);
    }

    #[test]
    fn every_reversible_claim_drop_restores_exact_state_and_generation() {
        let mut core = TestCore::new();
        {
            let reservation = core
                .reserve_initial_process_offer(offer(1, 6, 0x17))
                .unwrap();
            assert_eq!(reservation.projection().slot_generation, 1);
        }
        assert_eq!(core.occupied_slots(), 0);
        publish_offer(&mut core, offer(1, 6, 0x17), 0x37);
        let first = {
            let claim = core.claim_endpoint_event(2, 7).unwrap();
            claim.projection()
        };
        let retry = core.claim_endpoint_event(2, 7).unwrap();
        assert_eq!(retry.projection(), first);
        retry.complete().unwrap();
        let decision = permit_decision(first, 0x47);
        drop(core.begin_permit_decision(2, decision).unwrap());
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
        let permit = install_permit(&mut core, decision, 0x47);
        let first_permit = {
            let claim = core.claim_creator_event(1, 7).unwrap();
            claim.projection()
        };
        let retry = core.claim_creator_event(1, 7).unwrap();
        assert_eq!(retry.projection(), first_permit);
        retry.complete().unwrap();
        drop(core.begin_commit(1, permit).unwrap());
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::PermitDelivered)
        );
    }

    #[test]
    fn dequeue_output_fault_preserves_each_lane_and_releases_custody_before_lifecycle() {
        use core::cell::Cell;

        struct Output<'a> {
            wire: &'a crate::sync::Mutex<()>,
            core: &'a crate::sync::Mutex<TestCore>,
            mapping: crate::sync::MutexGuard<'a, ()>,
            dropped: &'a Cell<bool>,
        }
        impl Drop for Output<'_> {
            fn drop(&mut self) {
                assert!(self.wire.try_lock().is_none());
                assert!(self.core.try_lock().is_none());
                let _ = &self.mapping;
                self.dropped.set(true);
            }
        }

        for creator in [false, true] {
            let mut state = TestCore::new();
            publish_offer(&mut state, offer(1, 6, 0x75), 0x85);
            if creator {
                let event = deliver_offer(&mut state);
                install_permit(&mut state, permit_decision(event, 0x93), 0x93);
            }
            let core = crate::sync::Mutex::new(state);
            let wire = crate::sync::Mutex::new(());
            let mapping = crate::sync::Mutex::new(());
            let dropped = Cell::new(false);
            let prepare = || {
                assert!(wire.try_lock().is_none(), "wire must precede output");
                assert!(core.try_lock().is_none(), "core must precede output");
                Ok::<_, ()>(Output {
                    wire: &wire,
                    core: &core,
                    mapping: mapping.lock(),
                    dropped: &dropped,
                })
            };
            let failed_prepare = with_execution_lifecycle_dequeue_output_v1(
                &wire,
                &core,
                || Err::<(), _>(()),
                |_, _, _| -> Result<(), ()> { panic!("failed output must not claim an event") },
            );
            assert_eq!(failed_prepare, Err(()));

            let expected = Cell::new(None);
            let failed_copy =
                with_execution_lifecycle_dequeue_output_v1(&wire, &core, prepare, |_, state, _| {
                    assert!(mapping.try_lock().is_none());
                    let projection = if creator {
                        state.claim_creator_event(1, 7).unwrap().projection()
                    } else {
                        state.claim_endpoint_event(2, 7).unwrap().projection()
                    };
                    expected.set(Some(projection));
                    Err::<(), _>(()) // claim Drop restores the same event.
                });
            assert_eq!(failed_copy, Err(()));
            assert!(dropped.replace(false));
            assert!(mapping.try_lock().is_some());

            let delivered =
                with_execution_lifecycle_dequeue_output_v1(&wire, &core, prepare, |_, state, _| {
                    if creator {
                        let claim = state.claim_creator_event(1, 7).unwrap();
                        assert_eq!(Some(claim.projection()), expected.get());
                        claim.complete().map_err(|_| ())
                    } else {
                        let claim = state.claim_endpoint_event(2, 7).unwrap();
                        assert_eq!(Some(claim.projection()), expected.get());
                        claim.complete().map_err(|_| ())
                    }
                })
                .unwrap();
            assert_eq!(Some(delivered), expected.get());
            assert!(dropped.get());
            let mut state = core.lock();
            let next = if creator {
                state.claim_creator_event(1, 7).err()
            } else {
                state.claim_endpoint_event(2, 7).err()
            };
            assert_eq!(next, Some(ExecutionLifecycleCoreErrorV1::EmptyQueue));
            assert!(wire.try_lock().is_some());
            assert!(mapping.try_lock().is_some());
        }
    }

    #[test]
    fn endpoint_dequeue_uses_binding_sequence_then_slot_index() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x72), 0x82);
        publish_offer(&mut core, offer(2, 7, 0x73), 0x83);
        complete_next_initial_process(&mut core, 0x92, 0xA2);
        let reused = publish_offer(&mut core, offer(3, 8, 0x74), 0x84);
        assert_eq!(reused.slot_index, 0);

        let older = core.claim_endpoint_event(2, 7).unwrap();
        let older_projection = older.projection();
        assert_eq!(older_projection.slot_index, 1);
        assert_eq!(older_projection.event_sequence, 2);
        drop(older);
        let retry = core.claim_endpoint_event(2, 7).unwrap();
        assert_eq!(retry.projection(), older_projection);
        drop(retry);

        let tie_sequence = core.slots[1].endpoint_offer_event.unwrap().event_sequence;
        core.slots[0]
            .endpoint_offer_event
            .as_mut()
            .unwrap()
            .event_sequence = tie_sequence;
        let tied = core.claim_endpoint_event(2, 7).unwrap();
        assert_eq!(tied.projection().slot_index, 0);
    }

    #[test]
    fn terminal_tombstone_classifies_operation_specific_replays() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0x79);
        publish_offer(&mut core, original, 0x89);
        let (decision, permit, digests, ack) = complete_next_initial_process(&mut core, 0x96, 0xA6);

        assert_eq!(
            core.reserve_initial_process_offer(original).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut wrong_offer = original;
        wrong_offer.correlation_nonce = Correlation128::from_u128(99);
        assert_eq!(
            core.reserve_initial_process_offer(wrong_offer).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        let mut wrong_registration = original;
        wrong_registration.creation_registration_digest = digest(0xFE);
        assert_eq!(
            core.reserve_initial_process_offer(wrong_registration).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        let mut wrong_creation_endpoint = original;
        wrong_creation_endpoint.creation_endpoint_pid = 3;
        assert_eq!(
            core.reserve_initial_process_offer(wrong_creation_endpoint)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        let mut wrong_creation_generation = original;
        wrong_creation_generation.creation_endpoint_binding_generation += 1;
        assert_eq!(
            core.reserve_initial_process_offer(wrong_creation_generation)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        assert_eq!(
            core.begin_permit_decision(2, decision).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut wrong_decision = decision;
        wrong_decision.decision_digest = digest(0xFE);
        assert_eq!(
            core.begin_permit_decision(2, wrong_decision).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        let replay = core.begin_commit(1, permit).unwrap();
        assert_eq!(
            replay.projection().creation_endpoint_pid,
            original.creation_endpoint_pid
        );
        assert_eq!(
            replay.projection().creation_endpoint_binding_generation,
            original.creation_endpoint_binding_generation
        );
        assert_eq!(
            replay.commit(digests).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut wrong_admission = digests;
        wrong_admission.creator_ack_digest = digest(0xFD);
        assert_eq!(
            core.begin_commit(1, permit)
                .unwrap()
                .commit(wrong_admission)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );
        assert_eq!(
            core.begin_creator_ack(1, ack).err(),
            Some(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        let mut wrong_ack = ack;
        wrong_ack.ack_digest = digest(0xFC);
        assert_eq!(
            core.begin_creator_ack(1, wrong_ack).err(),
            Some(ExecutionLifecycleCoreErrorV1::WrongDigest)
        );

        publish_offer(&mut core, offer(2, 7, 0x7A), 0x8A);
        complete_next_initial_process(&mut core, 0x97, 0xA7);
        assert_eq!(
            core.begin_creator_ack(1, ack).err(),
            Some(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
    }

    #[test]
    fn pending_loss_on_offer_complete_supersedes_old_transition() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x7B), 0x8B);
        let mut claim = core.claim_endpoint_event(2, 7).unwrap();
        let old_offer = claim.projection();
        let digests = invalidation_digests(0xB1);
        claim.record_endpoint_loss(2, 7, digests).unwrap();
        assert_eq!(
            claim.record_endpoint_loss(2, 7, digests),
            Err(ExecutionLifecycleCoreErrorV1::DuplicateOrReplay)
        );
        assert_eq!(
            claim.complete(),
            Err(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::Invalidated)
        );
        let invalidation = core.slots[0].invalidation.unwrap();
        assert_eq!(
            invalidation.last_complete_transition,
            ExecutionLifecycleLastTransitionV1::OfferAvailable
        );
        assert_eq!(
            invalidation.target_disposition,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent
        );
        let old_decision = permit_decision(old_offer, 0x98);
        assert_eq!(
            core.begin_permit_decision(2, old_decision).err(),
            Some(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
        core.publish_invalidated(0).unwrap();
        let invalidation = core.claim_creator_event(1, 7).unwrap();
        assert_eq!(
            invalidation.projection().event_kind,
            ExecutionLifecycleEventKindV1::Invalidation
        );
        invalidation.complete().unwrap();
        let ack = core.expected_creator_ack(0).unwrap();
        core.begin_creator_ack(1, ack).unwrap().commit().unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert_eq!(
            core.begin_permit_decision(2, old_decision).err(),
            Some(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
    }

    #[test]
    fn pending_loss_on_permit_drop_never_restores_old_event() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x7C), 0x8C);
        let event = deliver_offer(&mut core);
        let permit = install_permit(&mut core, permit_decision(event, 0x99), 0x99);
        {
            let mut claim = core.claim_creator_event(1, 7).unwrap();
            assert_eq!(
                claim.projection().event_kind,
                ExecutionLifecycleEventKindV1::Permit
            );
            claim
                .record_creator_loss(1, 7, invalidation_digests(0xB2))
                .unwrap();
        }
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::Invalidated)
        );
        let invalidation = core.slots[0].invalidation.unwrap();
        assert_eq!(
            invalidation.last_complete_transition,
            ExecutionLifecycleLastTransitionV1::PermitAvailable
        );
        assert_eq!(
            invalidation.target_disposition,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent
        );
        assert_eq!(
            core.begin_commit(1, permit).err(),
            Some(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
        core.publish_invalidated(0).unwrap();
        core.claim_endpoint_event(2, 7).unwrap().complete().unwrap();
        let ack = core.expected_endpoint_invalidation_ack(0).unwrap();
        core.begin_endpoint_invalidation_ack(2, ack)
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert_eq!(
            core.begin_commit(1, permit).err(),
            Some(ExecutionLifecycleCoreErrorV1::StaleReplay)
        );
    }

    #[test]
    fn creator_ack_releases_mailbox_and_retains_exact_pid_mirror() {
        let mut core = TestCore::new();
        publish_offer(&mut core, offer(1, 6, 0x18), 0x38);
        let event = deliver_offer(&mut core);
        let permit = install_permit(&mut core, permit_decision(event, 0x48), 0x48);
        deliver_permit(&mut core);
        core.begin_commit(1, permit)
            .unwrap()
            .commit(admission_digests(0x58))
            .unwrap();
        let index = abi::proc::pid_slot_v1(dynamic_pid(6));
        let before = core.mirrors[index].initial_publication.unwrap();
        assert!(!before.creator_ack_complete);
        assert_eq!(before.identity.permit.creator_pid, 1);
        assert_eq!(before.identity.target_pid, dynamic_pid(6));
        let query = |core: &TestCore| {
            core.initial_publication_ready_projection(
                1,
                dynamic_pid(6),
                before.identity.creation_transaction_generation,
                before.identity.admitted_mirror_generation,
            )
        };
        assert!(query(&core).is_err());
        core.claim_creator_event(1, 7).unwrap().complete().unwrap();
        let ack = core.expected_creator_ack(0).unwrap();
        assert!(core.begin_creator_ack(2, ack).is_err());
        drop(core.begin_creator_ack(1, ack).unwrap());
        assert_eq!(core.mirrors[index].initial_publication, Some(before));
        core.begin_creator_ack(1, ack).unwrap().commit().unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.admitted_mirror(dynamic_pid(6)).is_some());
        let after = core.mirrors[index].initial_publication.unwrap();
        assert!(after.creator_ack_complete);
        assert_eq!(after.identity, before.identity);
        assert_eq!(query(&core), Ok(before.identity));
        assert!(
            core.initial_publication_ready_projection(
                2,
                dynamic_pid(6),
                before.identity.creation_transaction_generation,
                before.identity.admitted_mirror_generation,
            )
            .is_err()
        );
        assert!(
            core.initial_publication_ready_projection(
                1,
                dynamic_pid(6),
                before.identity.creation_transaction_generation + 1,
                before.identity.admitted_mirror_generation,
            )
            .is_err()
        );
        assert!(
            core.initial_publication_ready_projection(
                1,
                dynamic_pid(6),
                before.identity.creation_transaction_generation,
                before.identity.admitted_mirror_generation + 1,
            )
            .is_err()
        );
        assert!(core.begin_creator_ack(1, ack).is_err());
        assert_eq!(core.mirrors[index].initial_publication, Some(after));
        core.mark_endpoint_lost_post_admission(dynamic_pid(6), 2, 7)
            .unwrap();
        assert!(query(&core).is_err());
        assert_eq!(
            core.admitted_mirror(dynamic_pid(6)).unwrap().state,
            ExecutionLifecycleMirrorStateV1::EndpointLostPostAdmission
        );
        core.retire_admitted_target(dynamic_pid(6)).unwrap();
        assert!(core.mirrors[index].initial_publication.is_none());
        assert!(query(&core).is_err());
    }

    #[test]
    fn initial_publication_once_claim_preserves_identity_and_unknown_never_replays() {
        for mode in 0..4 {
            let mut core = TestCore::new();
            publish_offer(&mut core, offer(1, 6, 0x18), 0x38);
            let event = deliver_offer(&mut core);
            let permit = install_permit(&mut core, permit_decision(event, 0x48), 0x48);
            deliver_permit(&mut core);
            core.begin_commit(1, permit)
                .unwrap()
                .commit(admission_digests(0x58))
                .unwrap();
            let index = abi::proc::pid_slot_v1(dynamic_pid(6));
            let identity = core.mirrors[index].initial_publication.unwrap().identity;
            assert!(
                core.begin_initial_publication(
                    1,
                    dynamic_pid(6),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation,
                )
                .is_err()
            );
            core.claim_creator_event(1, 7).unwrap().complete().unwrap();
            let ack = core.expected_creator_ack(0).unwrap();
            core.begin_creator_ack(1, ack).unwrap().commit().unwrap();
            for (creator, pid, tx, generation) in [
                (
                    2,
                    dynamic_pid(6),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation,
                ),
                (
                    1,
                    dynamic_pid(7),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation,
                ),
                (
                    1,
                    dynamic_pid(6),
                    identity.creation_transaction_generation + 1,
                    identity.admitted_mirror_generation,
                ),
                (
                    1,
                    dynamic_pid(6),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation + 1,
                ),
            ] {
                assert!(
                    core.begin_initial_publication(creator, pid, tx, generation)
                        .is_err()
                );
                assert_eq!(
                    core.mirrors[index].initial_publication.unwrap().phase,
                    InitialPublicationPhaseV1::Unpublished
                );
            }
            let claim = core
                .begin_initial_publication(
                    1,
                    dynamic_pid(6),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation,
                )
                .unwrap();
            let mut effects = 0;
            match mode {
                0 => drop(claim),
                1 => assert!(
                    claim
                        .publish_with(
                            |actual| {
                                assert_eq!(actual.projection(), identity);
                                effects += 1;
                                Err::<(), _>(ExecutionLifecycleCoreErrorV1::StateMismatch)
                            },
                            |_, _| panic!("failed queue suffix cannot open execution")
                        )
                        .is_err()
                ),
                _ => assert_eq!(
                    claim.publish_with(
                        |actual| {
                            assert_eq!(actual.projection(), identity);
                            effects += 1;
                            Ok(17)
                        },
                        |value, published| {
                            assert_eq!(published.projection(), identity);
                            value
                        }
                    ),
                    Ok(17)
                ),
            }
            assert_eq!(effects, if mode == 0 { 0 } else { 1 });
            assert_eq!(
                core.mirrors[index].initial_publication.unwrap().phase,
                if mode >= 2 {
                    InitialPublicationPhaseV1::Published
                } else {
                    InitialPublicationPhaseV1::Unknown
                }
            );
            if mode == 3 {
                // A later output-copy failure cannot roll the already completed
                // publication back into a replayable source transition.
                let copyout: Result<(), i32> = Err(-abi::errno::EFAULT as i32);
                assert!(copyout.is_err());
                assert_eq!(
                    core.mirrors[index].initial_publication.unwrap().phase,
                    InitialPublicationPhaseV1::Published
                );
            }
            assert!(
                core.begin_initial_publication(
                    1,
                    dynamic_pid(6),
                    identity.creation_transaction_generation,
                    identity.admitted_mirror_generation,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn operation_entry_mismatch_and_bad_envelope_are_rejected_before_reservation() {
        let mut core = TestCore::new();
        let mut unsupported = offer(1, 6, 0x1B);
        unsupported.operation = ExecutionLifecycleOperationV1::ThreadClone;
        assert_eq!(
            core.reserve_initial_process_offer(unsupported).err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        assert_eq!(
            core.reserve_initial_process_offer(thread_clone_offer(1, 6, 0x1B))
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        assert_eq!(
            core.reserve_thread_clone_offer(offer(1, 6, 0x1B)).err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        let mut malformed = offer(1, 6, 0x1C);
        malformed.policy_envelope.release_proof = 1;
        assert_eq!(
            core.reserve_initial_process_offer(malformed).err(),
            Some(ExecutionLifecycleCoreErrorV1::InvalidEnvelope)
        );
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.creator_replay.iter().all(Option::is_none));
    }

    #[test]
    fn thread_clone_admits_kernel_built_child_address_without_initial_publication() {
        let mut core = TestCore::new();
        let offer = thread_clone_offer(1, 6, 0x61);
        let parent_pid = offer.creator_pid;
        let child_pid = offer.target_pid;
        let published = publish_thread_clone_offer(&mut core, offer, 0x71);
        assert!(!published.acceptance_eligible && !published.release_proof);
        let event = {
            let claim = core.claim_endpoint_event(2, 7).unwrap();
            let projection = claim.projection();
            assert_eq!(
                projection.operation,
                ExecutionLifecycleOperationV1::ThreadClone
            );
            assert_eq!(projection.policy_envelope, Some(offer.policy_envelope));
            claim.complete().unwrap()
        };
        let plan = clone_plan(offer);
        let permit = install_permit(&mut core, clone_permit_decision(event, plan, 0x81), 0x81);
        assert_eq!(permit.operation, ExecutionLifecycleOperationV1::ThreadClone);
        assert_eq!(permit.creator_pid, parent_pid);
        {
            let claim = core.claim_creator_event(parent_pid, 7).unwrap();
            assert_eq!(
                claim.projection().mechanism_plan,
                Some(clone_plan_envelope(plan, 0x81))
            );
            claim.complete().unwrap();
        }
        assert_eq!(
            core.begin_commit(parent_pid, permit)
                .unwrap()
                .commit(admission_digests(0x91))
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        let mut misaligned = cow_child_address();
        misaligned.root += 8;
        assert_eq!(
            core.begin_commit(parent_pid, permit)
                .unwrap()
                .commit_thread_clone(admission_digests(0x91), misaligned)
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::InvalidRoot)
        );
        assert!(core.admitted_mirror(child_pid).is_none());
        let child = cow_child_address();
        let admission = core
            .begin_commit(parent_pid, permit)
            .unwrap()
            .commit_thread_clone(admission_digests(0x91), child)
            .unwrap();
        assert_eq!(admission.child_pid(), child_pid);
        assert_eq!(admission.child_address(), child);
        let index = abi::proc::pid_slot_v1(child_pid);
        assert!(core.mirrors[index].initial_publication.is_none());
        core.claim_creator_event(parent_pid, 7)
            .unwrap()
            .complete()
            .unwrap();
        let ack = core.expected_creator_ack(published.slot_index).unwrap();
        core.begin_creator_ack(parent_pid, ack)
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(
            core.slot_phase(published.slot_index),
            Some(ExecutionLifecycleSlotPhaseV1::Empty)
        );
        let mirror = core.admitted_mirror(child_pid).unwrap();
        assert_eq!(mirror.state, ExecutionLifecycleMirrorStateV1::Admitted);
        assert_eq!(mirror.permit_digest, permit.permit_digest);
        assert_eq!(mirror.target_root, child.root);
        assert_eq!(
            mirror.target_address_space_incarnation,
            child.address_space_incarnation
        );
        assert_eq!(mirror.target_address_revision, child.address_revision);
        assert!(core.mirrors[index].initial_publication.is_none());
    }

    #[test]
    fn thread_clone_closed_child_exit_leaves_the_delivered_offer_for_the_reject() {
        let mut core = TestCore::new();
        let offer = thread_clone_offer(1, 6, 0x6a);
        let child_pid = offer.target_pid;
        publish_thread_clone_offer(&mut core, offer, 0x7a);
        core.claim_endpoint_event(2, 7).unwrap().complete().unwrap();
        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&child_pid), &mut plan)
            .unwrap();
        assert_eq!(plan[0], ExecutionLifecyclePidExitSlotPlanV1::Unchanged);
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
        // The endpoint's exit, alone or with the closed child, still
        // invalidates the delivered offer.
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&offer.endpoint_pid), &mut plan)
            .unwrap();
        assert!(matches!(
            plan[0],
            ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection)
                if projection.reason == ExecutionLifecycleReasonV1::EndpointLost
        ));
        let mut cohort = [child_pid, offer.endpoint_pid];
        cohort.sort_unstable();
        core.prepare_pid_exit_cohort_plan(&cohort, &mut plan)
            .unwrap();
        assert!(matches!(
            plan[0],
            ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection)
                if projection.reason == ExecutionLifecycleReasonV1::TargetTeardown
        ));
        // An InitialProcess target still publishes TargetTeardown.
        let mut initial = TestCore::new();
        let initial_offer = self::offer(1, 6, 0x6b);
        publish_offer(&mut initial, initial_offer, 0x7b);
        initial
            .claim_endpoint_event(2, 7)
            .unwrap()
            .complete()
            .unwrap();
        initial
            .prepare_pid_exit_cohort_plan(
                core::slice::from_ref(&initial_offer.target_pid),
                &mut plan,
            )
            .unwrap();
        assert!(matches!(
            plan[0],
            ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection)
                if projection.reason == ExecutionLifecycleReasonV1::TargetTeardown
        ));
    }

    #[test]
    fn creator_readiness_is_owed_only_for_published_creator_events() {
        // Endpoint decision / admitted commit: Ok publishes exactly one
        // creator event; Err publishes none and owes no bit.
        let published: Result<(), ExecutionLifecycleCoreErrorV1> = Ok(());
        let rejected: Result<(), ExecutionLifecycleCoreErrorV1> =
            Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        assert_eq!(
            creator_notification_after_publish_v1::<_, _, 4>(&published, 1).as_slice(),
            &[1]
        );
        assert!(
            creator_notification_after_publish_v1::<_, _, 4>(&rejected, 1)
                .as_slice()
                .is_empty()
        );
        assert!(
            creator_notification_after_publish_v1::<_, _, 4>(&published, 0)
                .as_slice()
                .is_empty()
        );

        // PID exit of a pre-admission target publishes the creator event.
        let mut core = TestCore::new();
        let offer = self::offer(1, 6, 0x6c);
        publish_offer(&mut core, offer, 0x7c);
        core.claim_endpoint_event(2, 7).unwrap().complete().unwrap();
        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&offer.target_pid), &mut plan)
            .unwrap();
        assert_eq!(
            pid_exit_creator_notification_pids_v1(&plan).as_slice(),
            &[offer.creator_pid]
        );
        // The endpoint's exit also reaches the creator, once.
        let mut cohort = [offer.target_pid, offer.endpoint_pid];
        cohort.sort_unstable();
        core.prepare_pid_exit_cohort_plan(&cohort, &mut plan)
            .unwrap();
        assert_eq!(
            pid_exit_creator_notification_pids_v1(&plan).as_slice(),
            &[offer.creator_pid]
        );
        // An exiting creator is not an audience and owes nothing.
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&offer.creator_pid), &mut plan)
            .unwrap();
        assert!(
            pid_exit_creator_notification_pids_v1(&plan)
                .as_slice()
                .is_empty()
        );
        let unchanged = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        assert!(
            pid_exit_creator_notification_pids_v1(&unchanged)
                .as_slice()
                .is_empty()
        );

        // Only an applied signal wakes; a rejected one neither wakes nor
        // retries.
        let mut signalled = [0u32; 2];
        let mut signal_count = 0;
        let mut woken = [0u32; 2];
        let mut wake_count = 0;
        let applied = notify_lifecycle_creator_pids_v1(
            &[1, 9],
            |pid| {
                signalled[signal_count] = pid;
                signal_count += 1;
                pid == 1
            },
            |pid| {
                woken[wake_count] = pid;
                wake_count += 1;
            },
        );
        assert_eq!(applied, 1);
        assert_eq!(&signalled[..signal_count], &[1, 9]);
        assert_eq!(&woken[..wake_count], &[1]);
    }

    #[test]
    fn thread_clone_offer_requires_exact_kernel_capture_identity() {
        let mut core = TestCore::new();
        let mut creation_bound = thread_clone_offer(1, 6, 0x62);
        creation_bound.creation_transaction_generation = 1;
        let mut static_parent = thread_clone_offer(1, 6, 0x63);
        static_parent.creator_pid = 1;
        let mut payload_child = thread_clone_offer(1, 6, 0x64);
        payload_child.target_pid = dynamic_pid(7);
        let mut payload_origin = thread_clone_offer(1, 6, 0x65);
        payload_origin.target_address_revision = 12;
        let mut initial_envelope = thread_clone_offer(1, 6, 0x66);
        initial_envelope.policy_envelope = policy_envelope(0x67);
        let mut zero_digest = thread_clone_offer(1, 6, 0x68);
        zero_digest.endpoint_binding_digest = Digest256::zero();
        for (offer, expected) in [
            (
                creation_bound,
                ExecutionLifecycleCoreErrorV1::InvalidIdentity,
            ),
            (
                static_parent,
                ExecutionLifecycleCoreErrorV1::InvalidIdentity,
            ),
            (
                payload_child,
                ExecutionLifecycleCoreErrorV1::InvalidEnvelope,
            ),
            (
                payload_origin,
                ExecutionLifecycleCoreErrorV1::InvalidEnvelope,
            ),
            (
                initial_envelope,
                ExecutionLifecycleCoreErrorV1::InvalidEnvelope,
            ),
            (zero_digest, ExecutionLifecycleCoreErrorV1::ZeroDigest),
        ] {
            assert_eq!(core.reserve_thread_clone_offer(offer).err(), Some(expected));
        }
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.creator_replay.iter().all(Option::is_none));
    }

    #[test]
    fn thread_clone_decision_binds_operation_and_plan_to_the_offer() {
        let mut core = TestCore::new();
        let offer = thread_clone_offer(1, 6, 0x69);
        publish_thread_clone_offer(&mut core, offer, 0x79);
        let event = core.claim_endpoint_event(2, 7).unwrap().complete().unwrap();
        let plan = clone_plan(offer);
        let mut wrong_child = plan;
        wrong_child.child_pid = dynamic_pid(7);
        wrong_child.linux_group_id = dynamic_pid(7);
        let mut wrong_generation = plan;
        wrong_generation.endpoint_binding_generation = 8;
        let mut wrong_offer = plan;
        wrong_offer.offer_digest = digest(0x6A);
        let mut wrong_policy = plan;
        wrong_policy.policy_envelope_digest = digest(0x6B);
        for (decision, expected) in [
            (
                permit_decision(event, 0x8A),
                ExecutionLifecycleCoreErrorV1::UnsupportedOperation,
            ),
            (
                clone_permit_decision(event, wrong_child, 0x8B),
                ExecutionLifecycleCoreErrorV1::WrongTarget,
            ),
            (
                clone_permit_decision(event, wrong_generation, 0x8C),
                ExecutionLifecycleCoreErrorV1::WrongGeneration,
            ),
            (
                clone_permit_decision(event, wrong_offer, 0x8D),
                ExecutionLifecycleCoreErrorV1::WrongDigest,
            ),
            (
                clone_permit_decision(event, wrong_policy, 0x8E),
                ExecutionLifecycleCoreErrorV1::WrongDigest,
            ),
        ] {
            assert_eq!(
                core.begin_permit_decision(2, decision).err(),
                Some(expected)
            );
        }
        let mut initial_plan = clone_permit_decision(event, plan, 0x8F);
        initial_plan.mechanism_plan = mechanism_plan(0x8F);
        assert_eq!(
            core.begin_permit_decision(2, initial_plan).err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        let mut reject = reject_decision(
            event,
            ExecutionLifecycleReasonV1::PolicyRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            0x90,
        );
        assert_eq!(
            core.begin_endpoint_rejection(2, reject).err(),
            Some(ExecutionLifecycleCoreErrorV1::UnsupportedOperation)
        );
        reject.operation = ExecutionLifecycleOperationV1::ThreadClone;
        drop(core.begin_endpoint_rejection(2, reject).unwrap());
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::OfferDelivered)
        );
        install_permit(&mut core, clone_permit_decision(event, plan, 0x91), 0x91);
    }

    #[test]
    fn exited_clone_parent_history_is_released_only_after_its_last_slot_terminalizes() {
        let mut core = TestCore::new();
        let original = thread_clone_offer(1, 6, 0x6C);
        let parent = original.creator_pid;
        let projection = publish_thread_clone_offer(&mut core, original, 0x7C);
        let context = pid_exit_context(&core, projection, original.offer_digest, 0xC0);
        core.retain_pid_exit_invalidation_context(projection.slot_index, context)
            .unwrap();
        reserve_single_pid_exit(&mut core, parent).unwrap();
        commit_single_pid_exit(&mut core, parent).unwrap();
        assert_eq!(
            core.slots[projection.slot_index]
                .invalidation
                .unwrap()
                .audience_mask,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
        );
        let parent_index = abi::proc::pid_slot_v1(parent);
        assert!(core.creator_replay[parent_index].is_some());

        let reincarnated = dynamic_pid_generation(CLONE_PARENT_SLOT, 2);
        let mut next = thread_clone_offer(1, 7, 0x6D);
        next.creator_pid = reincarnated;
        next.policy_envelope = thread_clone_policy_envelope(reincarnated, next.target_pid, 0x6E);
        assert_eq!(
            core.reserve_thread_clone_offer(next).err(),
            Some(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy)
        );
        assert_eq!(
            core.next_creator_operation_sequence(reincarnated, 7),
            Err(ExecutionLifecycleCoreErrorV1::EventSequenceOwnerBusy)
        );

        core.claim_endpoint_event(original.endpoint_pid, original.binding_generation)
            .unwrap()
            .complete()
            .unwrap();
        let endpoint_ack = core
            .expected_endpoint_invalidation_ack(projection.slot_index)
            .unwrap();
        core.begin_endpoint_invalidation_ack(original.endpoint_pid, endpoint_ack)
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.creator_replay[parent_index].is_none());
        assert!(core.creator_event_ledger[parent_index].is_none());
        assert_eq!(core.next_creator_operation_sequence(reincarnated, 7), Ok(1));
        publish_thread_clone_offer(&mut core, next, 0x7D);
        assert_eq!(core.next_creator_operation_sequence(reincarnated, 7), Ok(2));
        assert_eq!(
            core.creator_replay[parent_index].map(|entry| entry.creator_pid),
            Some(reincarnated)
        );
    }

    #[test]
    fn pid_exit_reservation_blocks_offer_and_commit_then_drop_equivalent_restores_gate() {
        let mut core = TestCore::new();
        let future_target = dynamic_pid(20);
        let prior = reserve_single_pid_exit(&mut core, future_target).unwrap();
        let blocked_offer = offer(1, 20, 0xA4);
        assert_eq!(
            core.reserve_initial_process_offer(blocked_offer).err(),
            Some(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy)
        );
        abort_single_pid_exit(&mut core, future_target, prior).unwrap();
        assert!(core.reserve_initial_process_offer(blocked_offer).is_ok());

        let mut core = TestCore::new();
        let original = offer(1, 6, 0xA5);
        let projection = publish_offer(&mut core, original, 0xA6);
        let event = deliver_offer(&mut core);
        let permit = install_permit(&mut core, permit_decision(event, 0xA7), 0xA7);
        deliver_permit(&mut core);
        core.retain_pid_exit_invalidation_context(
            projection.slot_index,
            pid_exit_context(&core, projection, original.offer_digest, 0xC0),
        )
        .unwrap();
        let prior = reserve_single_pid_exit(&mut core, original.creator_pid).unwrap();
        assert_eq!(
            core.begin_commit(1, permit).err(),
            Some(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy)
        );
        abort_single_pid_exit(&mut core, original.creator_pid, prior).unwrap();
        assert!(core.begin_commit(1, permit).is_ok());
    }

    #[test]
    fn pid_exit_removes_exact_existing_invalidation_audience_and_terminalizes_zero() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0xAC);
        publish_offer(&mut core, original, 0xAD);
        core.begin_loss_invalidation(
            0,
            original.endpoint_pid,
            original.binding_generation,
            ExecutionLifecycleReasonV1::TargetTeardown,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            invalidation_digests(0xF0),
        )
        .unwrap()
        .commit()
        .unwrap();
        core.publish_invalidated(0).unwrap();
        core.claim_endpoint_event(original.endpoint_pid, original.binding_generation)
            .unwrap()
            .complete()
            .unwrap();
        let retired_endpoint_ack = core.expected_endpoint_invalidation_ack(0).unwrap();
        let invalidation = core.slots[0].invalidation.unwrap();

        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&original.endpoint_pid), &mut plan)
            .unwrap();
        assert_eq!(
            plan[0],
            ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                prior_audience:
                    abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                        | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
                retired_audience:
                    abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
                invalidation,
                registry_generation: 0,
                topology_sequence: 0,
            }
        );
        core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&original.endpoint_pid),
            &plan,
            &[None; 64],
        );
        assert_eq!(
            core.slots[0].invalidation_audience,
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
        );
        assert_eq!(
            core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::InvalidationCreatorAvailable)
        );
        assert!(
            core.begin_endpoint_invalidation_ack(original.endpoint_pid, retired_endpoint_ack)
                .is_err(),
            "a PID-exit-retired endpoint ACK must not replay into the remaining creator lane"
        );

        let mut terminal_plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(
            core::slice::from_ref(&original.creator_pid),
            &mut terminal_plan,
        )
        .unwrap();
        assert_eq!(
            terminal_plan[0],
            ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                prior_audience:
                    abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
                retired_audience:
                    abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
                invalidation,
                registry_generation: 0,
                topology_sequence: 0,
            }
        );
        core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&original.creator_pid),
            &terminal_plan,
            &[None; 64],
        );
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.slots[0].tombstone.is_some());
    }

    #[test]
    fn pid_exit_audience_retirement_preserves_surviving_endpoint_available_and_delivered() {
        let endpoint =
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
        let creator =
            abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;

        let mut available_core = TestCore::new();
        let available_offer = offer(1, 6, 0xD2);
        publish_offer(&mut available_core, available_offer, 0xD3);
        available_core
            .begin_loss_invalidation(
                0,
                available_offer.endpoint_pid,
                available_offer.binding_generation,
                ExecutionLifecycleReasonV1::TargetTeardown,
                endpoint | creator,
                invalidation_digests(0xD4),
            )
            .unwrap()
            .commit()
            .unwrap();
        available_core.publish_invalidated(0).unwrap();
        let mut available_plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        available_core
            .prepare_pid_exit_cohort_plan(
                core::slice::from_ref(&available_offer.creator_pid),
                &mut available_plan,
            )
            .unwrap();
        available_core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&available_offer.creator_pid),
            &available_plan,
            &[None; 64],
        );
        assert_eq!(available_core.slots[0].invalidation_audience, endpoint);
        assert_eq!(
            available_core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable)
        );

        let mut delivered_core = TestCore::new();
        let delivered_offer = offer(1, 6, 0xD5);
        publish_offer(&mut delivered_core, delivered_offer, 0xD6);
        delivered_core
            .begin_loss_invalidation(
                0,
                delivered_offer.endpoint_pid,
                delivered_offer.binding_generation,
                ExecutionLifecycleReasonV1::TargetTeardown,
                endpoint | creator,
                invalidation_digests(0xD7),
            )
            .unwrap()
            .commit()
            .unwrap();
        delivered_core.publish_invalidated(0).unwrap();
        delivered_core
            .claim_endpoint_event(
                delivered_offer.endpoint_pid,
                delivered_offer.binding_generation,
            )
            .unwrap()
            .complete()
            .unwrap();
        let endpoint_ack = delivered_core
            .expected_endpoint_invalidation_ack(0)
            .unwrap();
        let mut delivered_plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        delivered_core
            .prepare_pid_exit_cohort_plan(
                core::slice::from_ref(&delivered_offer.creator_pid),
                &mut delivered_plan,
            )
            .unwrap();
        delivered_core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&delivered_offer.creator_pid),
            &delivered_plan,
            &[None; 64],
        );
        assert_eq!(delivered_core.slots[0].invalidation_audience, endpoint);
        assert_eq!(
            delivered_core.slot_phase(0),
            Some(ExecutionLifecycleSlotPhaseV1::InvalidationEndpointDelivered)
        );
        assert_eq!(
            delivered_core
                .claim_endpoint_event(
                    delivered_offer.endpoint_pid,
                    delivered_offer.binding_generation,
                )
                .err(),
            Some(ExecutionLifecycleCoreErrorV1::EmptyQueue),
            "retiring the creator must not redeliver the surviving endpoint event"
        );
        delivered_core
            .begin_endpoint_invalidation_ack(delivered_offer.endpoint_pid, endpoint_ack)
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(delivered_core.occupied_slots(), 0);
        assert!(
            delivered_core
                .begin_endpoint_invalidation_ack(delivered_offer.endpoint_pid, endpoint_ack)
                .is_err(),
            "the exact surviving ACK remains single-consumption"
        );
        assert_eq!(
            delivered_core.prepare_pid_exit_cohort_plan(
                core::slice::from_ref(&delivered_offer.creator_pid),
                &mut [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64],
            ),
            Err(ExecutionLifecycleCoreErrorV1::PidExitAlreadyCommitted)
        );
    }

    #[test]
    fn prepared_post_admission_clear_is_exact_and_projection_mutations_are_zero() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0xDB);
        publish_offer(&mut core, original, 0xDC);
        let offer_event = deliver_offer(&mut core);
        let permit = install_permit(&mut core, permit_decision(offer_event, 0xDD), 0xDD);
        deliver_permit(&mut core);
        core.begin_commit(original.creator_pid, permit)
            .unwrap()
            .commit(admission_digests(0xDE))
            .unwrap();
        let phase_before = core.slot_phase(0);
        let admitted_before = core.slots[0].admitted;
        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&original.creator_pid), &mut plan)
            .unwrap();
        let ExecutionLifecyclePidExitSlotPlanV1::ClearPostAdmission(projection) = plan[0] else {
            panic!("creator exit must carry an exact post-admission clear projection");
        };
        assert!(core.pid_exit_post_admission_clear_matches(projection));
        let mut wrong_slot_generation = projection;
        wrong_slot_generation.slot_generation += 1;
        assert!(!core.pid_exit_post_admission_clear_matches(wrong_slot_generation));
        let mut wrong_target = projection;
        wrong_target.target_pid = dynamic_pid(7);
        assert!(!core.pid_exit_post_admission_clear_matches(wrong_target));
        let mut wrong_binding = projection;
        wrong_binding.binding_generation += 1;
        assert!(!core.pid_exit_post_admission_clear_matches(wrong_binding));
        let mut wrong_phase = projection;
        wrong_phase.phase = ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered;
        assert!(!core.pid_exit_post_admission_clear_matches(wrong_phase));
        assert_eq!(core.slot_phase(0), phase_before);
        assert_eq!(core.slots[0].admitted, admitted_before);

        core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&original.creator_pid),
            &plan,
            &[None; 64],
        );
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.slots[0].tombstone.is_some());
    }

    #[test]
    fn prepared_pid_exit_invalidation_binds_retained_registry_topology_tuple() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0xDF);
        let published = publish_offer(&mut core, original, 0xE0);
        let offer_event = deliver_offer(&mut core);
        let mut decision = permit_decision(offer_event, 0xE1);
        let registry_generation = 0x1122_3344_5566_7788_u64;
        let topology_sequence = 0x8877_6655_4433_2211_u64;
        decision.mechanism_plan.payload[40..48].copy_from_slice(&registry_generation.to_le_bytes());
        decision.mechanism_plan.payload[48..56].copy_from_slice(&topology_sequence.to_le_bytes());
        install_permit(&mut core, decision, 0xE1);
        deliver_permit(&mut core);
        core.retain_pid_exit_invalidation_context(
            published.slot_index,
            pid_exit_context(&core, published, original.offer_digest, 0xE2),
        )
        .unwrap();

        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&original.creator_pid), &mut plan)
            .unwrap();
        let ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection) = plan[0] else {
            panic!("creator exit must prepare an endpoint invalidation");
        };
        assert_eq!(projection.registry_generation, registry_generation);
        assert_eq!(projection.topology_sequence, topology_sequence);
    }

    #[test]
    fn prepared_pid_exit_plan_fixes_multi_slot_event_order_before_publish() {
        let mut core = TestCore::new();
        let first = offer(1, 6, 0xC1);
        let second = offer(2, 7, 0xC2);
        let first_projection = publish_offer(&mut core, first, 0xC3);
        let second_projection = publish_offer(&mut core, second, 0xC4);
        let phases_before = [
            core.slot_phase(first_projection.slot_index),
            core.slot_phase(second_projection.slot_index),
        ];
        let mut plan = [ExecutionLifecyclePidExitSlotPlanV1::Unchanged; 64];
        core.prepare_pid_exit_cohort_plan(core::slice::from_ref(&first.creator_pid), &mut plan)
            .unwrap();
        assert_eq!(
            [
                core.slot_phase(first_projection.slot_index),
                core.slot_phase(second_projection.slot_index),
            ],
            phases_before,
            "prepare must be mutation zero across every slot"
        );
        let ExecutionLifecyclePidExitSlotPlanV1::Invalidate(first_invalidation) =
            plan[first_projection.slot_index]
        else {
            panic!("first slot must carry a fixed invalidation plan");
        };
        let ExecutionLifecyclePidExitSlotPlanV1::Invalidate(second_invalidation) =
            plan[second_projection.slot_index]
        else {
            panic!("second slot must carry a fixed invalidation plan");
        };
        assert_eq!(
            first_invalidation.endpoint_event_sequence + 1,
            second_invalidation.endpoint_event_sequence
        );
        assert_eq!(first_invalidation.creator_event_sequence, 0);
        assert_eq!(second_invalidation.creator_event_sequence, 0);

        let mut digests = [None; 64];
        digests[first_projection.slot_index] = Some(invalidation_digests(0xD1));
        digests[second_projection.slot_index] = Some(invalidation_digests(0xE1));
        core.publish_prepared_pid_exit_cohort_infallible(
            core::slice::from_ref(&first.creator_pid),
            &plan,
            &digests,
        );
        assert_eq!(
            core.slot_phase(first_projection.slot_index),
            Some(ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable)
        );
        assert_eq!(
            core.slot_phase(second_projection.slot_index),
            Some(ExecutionLifecycleSlotPhaseV1::InvalidationEndpointAvailable)
        );
    }

    #[test]
    fn zero_audience_publish_is_terminal_not_state_mismatch() {
        let mut core = TestCore::new();
        let original = offer(1, 6, 0xAE);
        publish_offer(&mut core, original, 0xAF);
        core.begin_endpoint_loss_invalidation(
            0,
            original.endpoint_pid,
            original.binding_generation,
            invalidation_digests(0xB8),
        )
        .unwrap()
        .commit()
        .unwrap();
        core.slots[0].invalidation_audience = 0;
        core.publish_invalidated(0).unwrap();
        assert_eq!(core.occupied_slots(), 0);
        assert!(core.slots[0].tombstone.is_some());
    }
}

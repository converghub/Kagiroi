//! Fixed syscall/wire adapter for the production execution-lifecycle core.
//!
//! The state core intentionally owns no ABI parsing or digest construction.
//! This module is the sole bounded adapter that correlates copied wire records
//! with retained creation, endpoint, mapping, and mailbox custody.  It keeps a
//! fixed non-authoritative wire cache only so later dequeue/ACK operations can
//! reproduce the complete records whose digests the core retained.

use crate::sync::Mutex;
use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1, EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1, EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1, EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1, EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
    ExecutionLifecycleAdmittedReceiptV1, ExecutionLifecycleCreatorAckKindV1,
    ExecutionLifecycleCreatorAckV1, ExecutionLifecycleCreatorEventV1,
    ExecutionLifecycleDecisionKindV1, ExecutionLifecycleDigestContextV1,
    ExecutionLifecycleDigestLaneV1, ExecutionLifecycleDigestRecordKindV1,
    ExecutionLifecycleEndpointBindRequestV1, ExecutionLifecycleEndpointBindResultV1,
    ExecutionLifecycleEndpointDecisionV1, ExecutionLifecycleEndpointEventV1,
    ExecutionLifecycleEventKindV1, ExecutionLifecycleInvalidationV1,
    ExecutionLifecycleLastTransitionV1, ExecutionLifecycleMechanismPlanEnvelopeV1,
    ExecutionLifecycleMechanismReceiptV1, ExecutionLifecycleObservedClosedPhaseV1,
    ExecutionLifecycleOfferSubmitV1, ExecutionLifecycleOperationV1,
    ExecutionLifecyclePermitSelectorV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1,
};
#[cfg(kagiroi_linux_personality_active)]
use abi::execution_lifecycle_clone::ExecutionLifecycleThreadClonePolicyPayloadV1;
use abi::execution_lifecycle_digest::{
    encode_execution_lifecycle_admitted_receipt_v1, encode_execution_lifecycle_invalidation_v1,
    encode_execution_lifecycle_mechanism_receipt_v1, encode_execution_lifecycle_offer_submit_v1,
    encode_execution_lifecycle_permit_selector_v1, execution_lifecycle_admitted_receipt_digest_v1,
    execution_lifecycle_creator_ack_digest_v1, execution_lifecycle_creator_event_digest_v1,
    execution_lifecycle_endpoint_decision_digest_v1, execution_lifecycle_endpoint_event_digest_v1,
    execution_lifecycle_invalidation_digest_v1,
    execution_lifecycle_mechanism_plan_envelope_digest_v1,
    execution_lifecycle_mechanism_receipt_digest_v1, execution_lifecycle_offer_digest_v1,
    execution_lifecycle_permit_digest_v1, execution_lifecycle_policy_envelope_digest_v1,
};
use abi::proof::Digest256;

use super::execution_lifecycle::{
    ExecutionLifecycleAckProjectionV1, ExecutionLifecycleAdmissionDigestSetV1,
    ExecutionLifecycleCoreErrorV1, ExecutionLifecycleDeliveryLaneV1,
    ExecutionLifecycleDeliveryProjectionV1, ExecutionLifecycleInvalidationDigestSetV1,
    ExecutionLifecycleInvalidationIdentityProjectionV1, ExecutionLifecycleOfferFactsV1,
    ExecutionLifecycleOfferReservationClaimV1, ExecutionLifecycleOfferReservationProjectionV1,
    ExecutionLifecyclePermitDecisionFactsV1, ExecutionLifecyclePermitDigestSetV1,
    ExecutionLifecycleRejectDecisionFactsV1, with_production_execution_lifecycle_dequeue_output_v1,
    with_production_execution_lifecycle_v1,
};
#[cfg(target_arch = "aarch64")]
use super::execution_lifecycle::{
    ExecutionLifecyclePidExitPostAdmissionClearProjectionV1, ExecutionLifecyclePidExitSlotPlanV1,
    ProductionExecutionLifecycleCoreGuardV1, execution_lifecycle_pid_exit_fail_stop,
    lock_production_execution_lifecycle_v1,
};
use crate::protected_endpoint::ExecutionLifecycleBindingProjectionV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleSyscallErrorV1 {
    InvalidArgument,
    CopyFault,
    PermissionDenied,
    Stale,
    Empty,
    Full,
    Busy,
    Duplicate,
    Unsupported,
    Invariant,
}

impl ExecutionLifecycleSyscallErrorV1 {
    pub(crate) const fn errno(self) -> isize {
        match self {
            Self::InvalidArgument => abi::errno::EINVAL,
            Self::CopyFault => abi::errno::EFAULT,
            Self::PermissionDenied => abi::errno::EPERM,
            Self::Stale => abi::errno::ESTALE,
            Self::Empty => abi::errno::EAGAIN,
            Self::Full => abi::errno::ENOSPC,
            Self::Busy => abi::errno::EBUSY,
            Self::Duplicate => abi::errno::EALREADY,
            Self::Unsupported => abi::errno::EOPNOTSUPP,
            Self::Invariant => abi::errno::EIO,
        }
    }
}

fn map_core_error(error: ExecutionLifecycleCoreErrorV1) -> ExecutionLifecycleSyscallErrorV1 {
    use ExecutionLifecycleCoreErrorV1 as Core;
    match error {
        Core::EmptyQueue => ExecutionLifecycleSyscallErrorV1::Empty,
        Core::CapacityExhausted => ExecutionLifecycleSyscallErrorV1::Full,
        Core::DuplicateOrReplay => ExecutionLifecycleSyscallErrorV1::Duplicate,
        Core::StaleReplay
        | Core::WrongGeneration
        | Core::WrongDigest
        | Core::WrongEndpoint
        | Core::WrongCreator
        | Core::WrongTarget => ExecutionLifecycleSyscallErrorV1::Stale,
        Core::UnsupportedOperation => ExecutionLifecycleSyscallErrorV1::Unsupported,
        Core::InvalidIdentity
        | Core::InvalidTargetIdentity
        | Core::AliasedIdentity
        | Core::InvalidRoot
        | Core::InvalidAddressSpaceIncarnation
        | Core::InvalidAddressRevision
        | Core::InvalidGeneration
        | Core::InvalidSequence
        | Core::InvalidEnvelope
        | Core::ZeroDigest
        | Core::WrongLane
        | Core::ReorderedTransition => ExecutionLifecycleSyscallErrorV1::InvalidArgument,
        Core::TargetBusy
        | Core::EventSequenceOwnerBusy
        | Core::PidExitOwnerBusy
        | Core::PidExitAlreadyCommitted => ExecutionLifecycleSyscallErrorV1::Busy,
        Core::SequenceExhausted
        | Core::StateMismatch
        | Core::MirrorOutOfRange
        | Core::CanonicalInvalidationContextUnavailable => {
            ExecutionLifecycleSyscallErrorV1::Invariant
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExecutionIdentityV1 {
    pid: u32,
    root: u64,
    address_revision: u64,
    address_space_incarnation: u64,
}

fn execution_identity_exact_v1(
    pid: u32,
) -> Result<ExecutionIdentityV1, ExecutionLifecycleSyscallErrorV1> {
    let proc_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    let (mapping_root, address_space_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
            .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    if proc_identity.pid != pid
        || proc_identity.root != mapping_root
        || proc_identity.root == 0
        || proc_identity.address_revision == 0
        || address_space_incarnation == 0
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    Ok(ExecutionIdentityV1 {
        pid,
        root: proc_identity.root,
        address_revision: proc_identity.address_revision,
        address_space_incarnation,
    })
}

#[derive(Clone, Copy)]
struct DigestIdentityV1 {
    slot_index: u32,
    target_pid: u32,
    creator_pid: u32,
    endpoint_pid: u32,
    slot_generation: u64,
    binding_generation: u64,
    endpoint_delivery_generation: u64,
    creator_delivery_generation: u64,
    permit_generation: u64,
    transaction_generation: u64,
}

fn digest_context_v1(
    lane: ExecutionLifecycleDigestLaneV1,
    record_kind: ExecutionLifecycleDigestRecordKindV1,
    current_pid: u32,
    current_identity: Option<ExecutionIdentityV1>,
    endpoint_authority: Option<ExecutionLifecycleBindingProjectionV1>,
    identity: DigestIdentityV1,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    digest_context_for_operation_v1(
        ExecutionLifecycleOperationV1::InitialProcess,
        lane,
        record_kind,
        current_pid,
        current_identity,
        endpoint_authority,
        identity,
        outer_digest,
        secondary_outer_digest,
    )
}

/// The digest context names the record's operation, so a ThreadClone record
/// can never verify under an InitialProcess context or the reverse.
#[allow(
    clippy::too_many_arguments,
    reason = "the canonical digest context binds every listed identity field"
)]
fn digest_context_for_operation_v1(
    operation: ExecutionLifecycleOperationV1,
    lane: ExecutionLifecycleDigestLaneV1,
    record_kind: ExecutionLifecycleDigestRecordKindV1,
    current_pid: u32,
    current_identity: Option<ExecutionIdentityV1>,
    endpoint_authority: Option<ExecutionLifecycleBindingProjectionV1>,
    identity: DigestIdentityV1,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    let (current_root, current_address_revision, current_address_space_incarnation) =
        current_identity.map_or((0, 0, 0), |current| {
            (
                current.root,
                current.address_revision,
                current.address_space_incarnation,
            )
        });
    let (resource_id, resource_authority_generation, resource_incarnation) = endpoint_authority
        .map_or((0, 0, 0), |binding| {
            (
                binding.resource_id,
                binding.resource_authority_generation,
                binding.resource_incarnation,
            )
        });
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: lane as u16,
        record_kind: record_kind as u16,
        operation: operation as u16,
        slot_index: identity.slot_index,
        current_pid,
        target_pid: identity.target_pid,
        creator_pid: identity.creator_pid,
        endpoint_pid: identity.endpoint_pid,
        resource_id,
        current_root,
        current_address_revision,
        current_address_space_incarnation,
        slot_generation: identity.slot_generation,
        binding_generation: identity.binding_generation,
        endpoint_delivery_generation: identity.endpoint_delivery_generation,
        creator_delivery_generation: identity.creator_delivery_generation,
        permit_generation: identity.permit_generation,
        transaction_generation: identity.transaction_generation,
        resource_authority_generation,
        resource_incarnation,
        outer_digest,
        secondary_outer_digest,
        reserved0: [0; 8],
    }
}

struct LifecycleWireSlotV1 {
    slot_generation: u64,
    transaction_generation: u64,
    endpoint_binding: Option<ExecutionLifecycleBindingProjectionV1>,
    offer: Option<ExecutionLifecycleOfferSubmitV1>,
    mechanism_receipt: Option<ExecutionLifecycleMechanismReceiptV1>,
    endpoint_offer_event: Option<ExecutionLifecycleEndpointEventV1>,
    endpoint_invalidation_event: Option<ExecutionLifecycleEndpointEventV1>,
    endpoint_invalidation_ack: Option<ExecutionLifecycleEndpointDecisionV1>,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
    creator_permit_event: Option<ExecutionLifecycleCreatorEventV1>,
    admitted_receipt: Option<ExecutionLifecycleAdmittedReceiptV1>,
    creator_admitted_event: Option<ExecutionLifecycleCreatorEventV1>,
    creator_admitted_ack: Option<ExecutionLifecycleCreatorAckV1>,
    invalidation: Option<ExecutionLifecycleInvalidationV1>,
    creator_invalidation_event: Option<ExecutionLifecycleCreatorEventV1>,
    creator_invalidation_ack: Option<ExecutionLifecycleCreatorAckV1>,
}

impl LifecycleWireSlotV1 {
    const fn empty() -> Self {
        Self {
            slot_generation: 0,
            transaction_generation: 0,
            endpoint_binding: None,
            offer: None,
            mechanism_receipt: None,
            endpoint_offer_event: None,
            endpoint_invalidation_event: None,
            endpoint_invalidation_ack: None,
            permit: None,
            creator_permit_event: None,
            admitted_receipt: None,
            creator_admitted_event: None,
            creator_admitted_ack: None,
            invalidation: None,
            creator_invalidation_event: None,
            creator_invalidation_ack: None,
        }
    }

    fn clear(&mut self) {
        *self = Self::empty();
    }
}

/// The operation a retained wire slot serves: its offer record's. Records
/// built or matched for the slot carry exactly this operation.
fn wire_slot_operation_v1(
    slot: &LifecycleWireSlotV1,
) -> Result<ExecutionLifecycleOperationV1, ExecutionLifecycleSyscallErrorV1> {
    match slot.offer.map(|offer| offer.operation) {
        Some(operation) if operation == ExecutionLifecycleOperationV1::InitialProcess as u16 => {
            Ok(ExecutionLifecycleOperationV1::InitialProcess)
        }
        Some(operation) if operation == ExecutionLifecycleOperationV1::ThreadClone as u16 => {
            Ok(ExecutionLifecycleOperationV1::ThreadClone)
        }
        _ => Err(ExecutionLifecycleSyscallErrorV1::Invariant),
    }
}

/// Wire code of the slot's operation for record matching; an unknown slot
/// yields 0, which no valid record carries.
#[cfg(target_arch = "aarch64")]
fn wire_slot_operation_code_v1(slot: &LifecycleWireSlotV1) -> u16 {
    wire_slot_operation_v1(slot).map_or(0, |operation| operation as u16)
}

static PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1: Mutex<
    [LifecycleWireSlotV1; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
> = Mutex::new([const { LifecycleWireSlotV1::empty() }; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1]);

#[derive(Clone, Copy)]
#[cfg(target_arch = "aarch64")]
struct LifecyclePidExitWireRecordsV1 {
    invalidation: ExecutionLifecycleInvalidationV1,
    endpoint_event: ExecutionLifecycleEndpointEventV1,
    endpoint_ack: ExecutionLifecycleEndpointDecisionV1,
    creator_event: ExecutionLifecycleCreatorEventV1,
    creator_ack: ExecutionLifecycleCreatorAckV1,
}

#[cfg(target_arch = "aarch64")]
struct LifecyclePidExitPreparedPlanV1 {
    pids: [u32; abi::proc::PID_SLOT_COUNT_V1],
    pid_count: usize,
    actions: [ExecutionLifecyclePidExitSlotPlanV1; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    digests: [Option<ExecutionLifecycleInvalidationDigestSetV1>;
        EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    records: [Option<LifecyclePidExitWireRecordsV1>; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
}

#[cfg(target_arch = "aarch64")]
impl LifecyclePidExitPreparedPlanV1 {
    #[cfg(target_arch = "aarch64")]
    const fn empty() -> Self {
        Self {
            pids: [0; abi::proc::PID_SLOT_COUNT_V1],
            pid_count: 0,
            actions: [ExecutionLifecyclePidExitSlotPlanV1::Unchanged;
                EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
            digests: [None; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
            records: [None; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn clear(&mut self) {
        for pid in &mut self.pids[..self.pid_count] {
            *pid = 0;
        }
        self.pid_count = 0;
        for index in 0..EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 {
            self.actions[index] = ExecutionLifecyclePidExitSlotPlanV1::Unchanged;
            self.digests[index] = None;
            self.records[index] = None;
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn matches_exact_cohort(&self, pids: &[u32]) -> bool {
        self.pid_count == pids.len() && self.pids[..self.pid_count] == *pids
    }
}

#[cfg(target_arch = "aarch64")]
static PRODUCTION_EXECUTION_LIFECYCLE_PID_EXIT_PLAN_V1: Mutex<LifecyclePidExitPreparedPlanV1> =
    Mutex::new(LifecyclePidExitPreparedPlanV1::empty());

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_slot_matches_projection_v1(
    slot: &LifecycleWireSlotV1,
    projection: ExecutionLifecycleInvalidationIdentityProjectionV1,
) -> bool {
    pid_exit_wire_slot_identity_matches_v1(
        slot,
        projection.slot_index,
        projection.creator_pid,
        projection.target_pid,
        projection.endpoint_pid,
        projection.slot_generation,
        projection.binding_generation,
        projection.target_root,
        projection.target_address_space_incarnation,
        projection.target_address_revision,
        projection.offer_digest,
        projection.permit_digest,
    ) && slot.invalidation.is_none()
}

#[allow(clippy::too_many_arguments)]
#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_slot_identity_matches_v1(
    slot: &LifecycleWireSlotV1,
    slot_index: usize,
    creator_pid: u32,
    target_pid: u32,
    endpoint_pid: u32,
    slot_generation: u64,
    binding_generation: u64,
    target_root: u64,
    target_address_space_incarnation: u64,
    target_address_revision: u64,
    offer_digest: Digest256,
    permit_digest: Digest256,
) -> bool {
    let (Some(offer), Some(receipt), Some(binding)) =
        (slot.offer, slot.mechanism_receipt, slot.endpoint_binding)
    else {
        return false;
    };
    receipt.slot_index as usize == slot_index
        && slot.slot_generation == slot_generation
        && offer.creation_binding.initiator_pid == creator_pid
        && offer.creation_binding.target_pid == target_pid
        && offer.endpoint_pid == endpoint_pid
        && offer.binding_generation == binding_generation
        && binding.endpoint_pid == endpoint_pid
        && binding.binding_generation == binding_generation
        && receipt.slot_generation == slot_generation
        && receipt.target_pid == target_pid
        && receipt.creator_pid == creator_pid
        && receipt.endpoint_pid == endpoint_pid
        && receipt.offer_digest == offer_digest
        && receipt.target_root == target_root
        && receipt.target_address_revision == target_address_revision
        && receipt.target_address_space_incarnation == target_address_space_incarnation
        && slot
            .permit
            .map_or(Digest256::zero(), |permit| permit.permit_digest)
            == permit_digest
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_post_admission_clear_matches_projection_v1(
    slot: &LifecycleWireSlotV1,
    projection: ExecutionLifecyclePidExitPostAdmissionClearProjectionV1,
) -> bool {
    if !matches!(
        projection.phase,
        super::execution_lifecycle::ExecutionLifecycleSlotPhaseV1::AdmittedReceiptAvailable
            | super::execution_lifecycle::ExecutionLifecycleSlotPhaseV1::AdmittedReceiptDelivered
    ) || !pid_exit_wire_slot_identity_matches_v1(
        slot,
        projection.slot_index,
        projection.creator_pid,
        projection.target_pid,
        projection.endpoint_pid,
        projection.slot_generation,
        projection.binding_generation,
        projection.target_root,
        projection.target_address_space_incarnation,
        projection.target_address_revision,
        projection.offer_digest,
        projection.permit_digest,
    ) || slot.invalidation.is_some()
    {
        return false;
    }
    let (
        Some(offer),
        Some(mechanism_receipt),
        Some(binding),
        Some(permit),
        Some(admitted),
        Some(event),
        Some(ack),
    ) = (
        slot.offer,
        slot.mechanism_receipt,
        slot.endpoint_binding,
        slot.permit,
        slot.admitted_receipt,
        slot.creator_admitted_event,
        slot.creator_admitted_ack,
    )
    else {
        return false;
    };
    if !pid_exit_wire_post_admission_clear_identity_fields_match_v1(
        projection,
        slot.slot_generation,
        admitted.permit.target_pid,
        offer.binding_generation,
    ) {
        return false;
    }
    let permit_matches = permit.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && permit.size == EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1
        && permit.operation == wire_slot_operation_code_v1(slot)
        && usize::from(permit.slot_index) == projection.slot_index
        && permit.creator_pid == projection.creator_pid
        && permit.target_pid == projection.target_pid
        && permit.endpoint_pid == projection.endpoint_pid
        && permit.acceptance_eligible == 0
        && permit.release_proof == 0
        && permit.reserved0 == [0; 2]
        && permit.slot_generation == projection.slot_generation
        && permit.binding_generation == projection.binding_generation
        && permit.endpoint_delivery_generation == projection.endpoint_delivery_generation
        && permit.permit_generation == projection.permit_generation
        && permit.creator_delivery_generation == projection.permit_creator_delivery_generation
        && permit.offer_digest == projection.offer_digest
        && permit.permit_digest == projection.permit_digest;
    let admitted_matches = admitted.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && admitted.size == EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1
        && admitted.operation == wire_slot_operation_code_v1(slot)
        && admitted.last_complete_transition
            == ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable as u16
        && admitted.acceptance_eligible == 0
        && admitted.release_proof == 0
        && admitted.target_disposition
            == ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16
        && admitted.reason == ExecutionLifecycleReasonV1::None as u16
        && admitted.reserved0 == [0; 2]
        && admitted.permit == permit
        && admitted.target_root == projection.target_root
        && admitted.target_address_revision == projection.target_address_revision
        && admitted.admitted_mirror_generation == projection.admitted_mirror_generation
        && admitted.receipt_digest == projection.admitted_receipt_digest
        && admitted.target_address_space_incarnation == projection.target_address_space_incarnation
        && admitted.reserved1 == [0; 48];
    let encoded_admitted = encode_execution_lifecycle_admitted_receipt_v1(&admitted);
    let event_matches = event.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && event.size == EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1
        && event.event_kind == ExecutionLifecycleEventKindV1::AdmittedReceipt as u16
        && event.operation == wire_slot_operation_code_v1(slot)
        && event.acceptance_eligible == 0
        && event.release_proof == 0
        && event.reserved0 == [0; 6]
        && event.slot_index as usize == projection.slot_index
        && event.target_pid == projection.target_pid
        && event.endpoint_pid == projection.endpoint_pid
        && event.creator_pid == projection.creator_pid
        && event.slot_generation == projection.slot_generation
        && event.binding_generation == projection.binding_generation
        && event.creator_delivery_generation == projection.admitted_creator_delivery_generation
        && event.event_sequence == projection.creator_event_sequence
        && event.payload_len == EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1 as u32
        && event.reserved1 == 0
        && event.event_digest == projection.creator_event_digest
        && event.reserved2 == [0; 24]
        && event.body[..encoded_admitted.len()] == encoded_admitted
        && event.body[encoded_admitted.len()..]
            .iter()
            .all(|byte| *byte == 0);
    let ack_matches = ack.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && ack.size == EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1
        && ack.ack_kind == ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16
        && ack.operation == wire_slot_operation_code_v1(slot)
        && ack.acceptance_eligible == 0
        && ack.release_proof == 0
        && ack.reserved0 == [0; 6]
        && ack.slot_index as usize == projection.slot_index
        && ack.target_pid == projection.target_pid
        && ack.creator_pid == projection.creator_pid
        && ack.endpoint_pid == projection.endpoint_pid
        && ack.slot_generation == projection.slot_generation
        && ack.binding_generation == projection.binding_generation
        && ack.creator_delivery_generation == projection.admitted_creator_delivery_generation
        && ack.endpoint_delivery_generation == projection.endpoint_delivery_generation
        && ack.creator_event_digest == projection.creator_event_digest
        && ack.ack_digest == projection.creator_ack_digest
        && ack.reserved1 == [0; 128];
    permit_matches
        && admitted_matches
        && event_matches
        && ack_matches
        && slot.transaction_generation == projection.creation_transaction_generation
        && offer.creation_binding.transaction_generation
            == projection.creation_transaction_generation
        && mechanism_receipt.transaction_generation == projection.creation_transaction_generation
        && offer.creation_binding.endpoint_binding_generation == projection.binding_generation
        && offer.endpoint_role_digest == binding.endpoint_role_digest
        && binding.binding_digest == projection.endpoint_binding_digest
        && mechanism_receipt.endpoint_binding_digest == projection.endpoint_binding_digest
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_post_admission_clear_identity_fields_match_v1(
    projection: ExecutionLifecyclePidExitPostAdmissionClearProjectionV1,
    wire_slot_generation: u64,
    wire_target_pid: u32,
    wire_binding_generation: u64,
) -> bool {
    wire_slot_generation == projection.slot_generation
        && wire_target_pid == projection.target_pid
        && wire_binding_generation == projection.binding_generation
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_invalidation_matches_projection_v1(
    slot: &LifecycleWireSlotV1,
    prior_audience: u16,
    projection: super::execution_lifecycle::ExecutionLifecycleInvalidationProjectionV1,
    registry_generation: u64,
    topology_sequence: u64,
) -> bool {
    let known_audience =
        abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            | abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
    if prior_audience == 0
        || prior_audience & !known_audience != 0
        || prior_audience & !projection.audience_mask != 0
        || !pid_exit_wire_slot_identity_matches_v1(
            slot,
            projection.slot_index,
            projection.creator_pid,
            projection.target_pid,
            projection.endpoint_pid,
            projection.slot_generation,
            projection.binding_generation,
            projection.target_root,
            projection.target_address_space_incarnation,
            projection.target_address_revision,
            projection.offer_digest,
            projection.permit_digest,
        )
    {
        return false;
    }
    let expected_invalidation = ExecutionLifecycleInvalidationV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
        last_complete_transition: projection.last_complete_transition as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        target_disposition: projection.target_disposition as u16,
        reason: projection.reason as u16,
        audience_mask: projection.audience_mask,
        slot_index: projection.slot_index as u32,
        target_pid: projection.target_pid,
        creator_pid: projection.creator_pid,
        endpoint_pid: projection.endpoint_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        creator_delivery_generation: projection.creator_delivery_generation,
        invalidation_generation: projection.invalidation_generation,
        target_root: projection.target_root,
        target_address_revision: projection.target_address_revision,
        offer_digest: projection.offer_digest,
        permit_digest: projection.permit_digest,
        invalidation_digest: projection.digests.invalidation_digest,
        target_address_space_incarnation: projection.target_address_space_incarnation,
        reserved0: [0; 64],
    };
    if slot.invalidation != Some(expected_invalidation) {
        return false;
    }
    let endpoint_active = prior_audience
        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
        != 0;
    let creator_active = prior_audience
        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
        != 0;
    pid_exit_wire_endpoint_invalidation_lane_matches_v1(
        slot,
        projection,
        expected_invalidation,
        endpoint_active,
        registry_generation,
        topology_sequence,
    ) && pid_exit_wire_creator_invalidation_lane_matches_v1(
        slot,
        projection,
        expected_invalidation,
        creator_active,
    )
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_endpoint_invalidation_lane_matches_v1(
    slot: &LifecycleWireSlotV1,
    projection: super::execution_lifecycle::ExecutionLifecycleInvalidationProjectionV1,
    invalidation: ExecutionLifecycleInvalidationV1,
    active: bool,
    registry_generation: u64,
    topology_sequence: u64,
) -> bool {
    if !active {
        return slot.endpoint_invalidation_event.is_none()
            && slot.endpoint_invalidation_ack.is_none();
    }
    let (Some(event), Some(ack)) = (
        slot.endpoint_invalidation_event,
        slot.endpoint_invalidation_ack,
    ) else {
        return false;
    };
    let encoded = encode_execution_lifecycle_invalidation_v1(&invalidation);
    event.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && event.size == EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1
        && event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16
        && event.operation == wire_slot_operation_code_v1(slot)
        && event.acceptance_eligible == 0
        && event.release_proof == 0
        && event.reserved0 == [0; 6]
        && event.slot_index as usize == projection.slot_index
        && event.target_pid == projection.target_pid
        && event.endpoint_pid == projection.endpoint_pid
        && event.creator_pid == projection.creator_pid
        && event.slot_generation == projection.slot_generation
        && event.binding_generation == projection.binding_generation
        && event.endpoint_delivery_generation == projection.endpoint_delivery_generation
        && event.event_sequence == projection.endpoint_event_sequence
        && event.payload_len == EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as u32
        && event.reserved1 == 0
        && event.event_digest == projection.digests.endpoint_event_digest
        && event.reserved2 == [0; 24]
        && event.body[..encoded.len()] == encoded
        && event.body[encoded.len()..].iter().all(|byte| *byte == 0)
        && ack.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && ack.size == EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1
        && ack.decision_kind == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        && ack.operation == wire_slot_operation_code_v1(slot)
        && ack.acceptance_eligible == 0
        && ack.release_proof == 0
        && ack.reserved0 == [0; 6]
        && ack.slot_index as usize == projection.slot_index
        && ack.target_pid == projection.target_pid
        && ack.endpoint_pid == projection.endpoint_pid
        && ack.creator_pid == projection.creator_pid
        && ack.slot_generation == projection.slot_generation
        && ack.binding_generation == projection.binding_generation
        && ack.endpoint_delivery_generation == projection.endpoint_delivery_generation
        && pid_exit_wire_endpoint_invalidation_registry_topology_matches_v1(
            ack.registry_generation,
            ack.topology_sequence,
            registry_generation,
            topology_sequence,
        )
        && ack.decision_reason == projection.reason as u16
        && ack.target_disposition == projection.target_disposition as u16
        && ack.reserved1 == 0
        && ack.offer_digest == projection.offer_digest
        && ack.endpoint_event_digest == projection.digests.endpoint_event_digest
        && ack.mechanism_plan_or_invalidation_digest == projection.digests.invalidation_digest
        && ack.decision_digest == projection.digests.endpoint_ack_digest
        && ack.reserved2 == [0; 48]
        && ack.mechanism_plan.version == 0
        && ack.mechanism_plan.size == 0
        && ack.mechanism_plan.schema == 0
        && ack.mechanism_plan.operation == 0
        && ack.mechanism_plan.payload_len == 0
        && ack.mechanism_plan.acceptance_eligible == 0
        && ack.mechanism_plan.release_proof == 0
        && ack.mechanism_plan.reserved0 == [0; 4]
        && ack.mechanism_plan.payload.iter().all(|byte| *byte == 0)
        && ack.mechanism_plan.envelope_digest.is_zero()
        && ack.mechanism_plan.reserved1 == [0; 32]
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_endpoint_invalidation_registry_topology_matches_v1(
    ack_registry_generation: u64,
    ack_topology_sequence: u64,
    retained_registry_generation: u64,
    retained_topology_sequence: u64,
) -> bool {
    (retained_registry_generation == 0) == (retained_topology_sequence == 0)
        && ack_registry_generation == retained_registry_generation
        && ack_topology_sequence == retained_topology_sequence
}

#[cfg(target_arch = "aarch64")]
fn pid_exit_wire_creator_invalidation_lane_matches_v1(
    slot: &LifecycleWireSlotV1,
    projection: super::execution_lifecycle::ExecutionLifecycleInvalidationProjectionV1,
    invalidation: ExecutionLifecycleInvalidationV1,
    active: bool,
) -> bool {
    if !active {
        return slot.creator_invalidation_event.is_none()
            && slot.creator_invalidation_ack.is_none();
    }
    let (Some(event), Some(ack)) = (
        slot.creator_invalidation_event,
        slot.creator_invalidation_ack,
    ) else {
        return false;
    };
    let encoded = encode_execution_lifecycle_invalidation_v1(&invalidation);
    event.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && event.size == EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1
        && event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16
        && event.operation == wire_slot_operation_code_v1(slot)
        && event.acceptance_eligible == 0
        && event.release_proof == 0
        && event.reserved0 == [0; 6]
        && event.slot_index as usize == projection.slot_index
        && event.target_pid == projection.target_pid
        && event.endpoint_pid == projection.endpoint_pid
        && event.creator_pid == projection.creator_pid
        && event.slot_generation == projection.slot_generation
        && event.binding_generation == projection.binding_generation
        && event.creator_delivery_generation == projection.creator_delivery_generation
        && event.event_sequence == projection.creator_event_sequence
        && event.payload_len == EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as u32
        && event.reserved1 == 0
        && event.event_digest == projection.digests.creator_event_digest
        && event.reserved2 == [0; 24]
        && event.body[..encoded.len()] == encoded
        && event.body[encoded.len()..].iter().all(|byte| *byte == 0)
        && ack.version == EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && ack.size == EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1
        && ack.ack_kind == ExecutionLifecycleCreatorAckKindV1::Invalidation as u16
        && ack.operation == wire_slot_operation_code_v1(slot)
        && ack.acceptance_eligible == 0
        && ack.release_proof == 0
        && ack.reserved0 == [0; 6]
        && ack.slot_index as usize == projection.slot_index
        && ack.target_pid == projection.target_pid
        && ack.creator_pid == projection.creator_pid
        && ack.endpoint_pid == projection.endpoint_pid
        && ack.slot_generation == projection.slot_generation
        && ack.binding_generation == projection.binding_generation
        && ack.creator_delivery_generation == projection.creator_delivery_generation
        && ack.endpoint_delivery_generation == projection.endpoint_delivery_generation
        && ack.creator_event_digest == projection.digests.creator_event_digest
        && ack.ack_digest == projection.digests.creator_ack_digest
        && ack.reserved1 == [0; 128]
}

#[must_use = "dropping the prepared owner leaves wire and core mutation-free"]
#[cfg(target_arch = "aarch64")]
pub(crate) struct ExecutionLifecyclePidExitPreparedOwnerV1 {
    wire: Option<
        crate::sync::MutexGuard<
            'static,
            [LifecycleWireSlotV1; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
        >,
    >,
    core: Option<ProductionExecutionLifecycleCoreGuardV1>,
    plan: Option<crate::sync::MutexGuard<'static, LifecyclePidExitPreparedPlanV1>>,
    armed: bool,
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn begin_production_execution_lifecycle_pid_exit_v1(
    pid: u32,
) -> Result<ExecutionLifecyclePidExitPreparedOwnerV1, ExecutionLifecycleCoreErrorV1> {
    begin_production_execution_lifecycle_pid_exit_cohort_v1(core::slice::from_ref(&pid))
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn begin_production_execution_lifecycle_pid_exit_cohort_v1(
    pids: &[u32],
) -> Result<ExecutionLifecyclePidExitPreparedOwnerV1, ExecutionLifecycleCoreErrorV1> {
    if pids.is_empty() || pids.len() > abi::proc::PID_SLOT_COUNT_V1 {
        return Err(ExecutionLifecycleCoreErrorV1::InvalidIdentity);
    }
    let wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let core = lock_production_execution_lifecycle_v1();
    let mut plan = PRODUCTION_EXECUTION_LIFECYCLE_PID_EXIT_PLAN_V1.lock();
    if plan.pid_count != 0 {
        return Err(ExecutionLifecycleCoreErrorV1::PidExitOwnerBusy);
    }
    plan.clear();
    plan.pids[..pids.len()].copy_from_slice(pids);
    plan.pid_count = pids.len();
    if let Err(error) = core.prepare_pid_exit_cohort_plan(pids, &mut plan.actions) {
        plan.clear();
        return Err(error);
    }
    for index in 0..EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 {
        let projection = match plan.actions[index] {
            ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                prior_audience,
                retired_audience,
                invalidation,
                registry_generation,
                topology_sequence,
            } => {
                if retired_audience == 0
                    || retired_audience & !prior_audience != 0
                    || !pid_exit_wire_invalidation_matches_projection_v1(
                        &wire[index],
                        prior_audience,
                        invalidation,
                        registry_generation,
                        topology_sequence,
                    )
                {
                    plan.clear();
                    return Err(
                        ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable,
                    );
                }
                continue;
            }
            ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection) => projection,
            ExecutionLifecyclePidExitSlotPlanV1::ClearPostAdmission(projection) => {
                if !pid_exit_wire_post_admission_clear_matches_projection_v1(
                    &wire[index],
                    projection,
                ) {
                    plan.clear();
                    return Err(
                        ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable,
                    );
                }
                continue;
            }
            ExecutionLifecyclePidExitSlotPlanV1::Unchanged => continue,
        };
        let Some(slot) = wire.get(index) else {
            plan.clear();
            return Err(ExecutionLifecycleCoreErrorV1::StateMismatch);
        };
        if !pid_exit_wire_slot_matches_projection_v1(slot, projection) {
            plan.clear();
            return Err(ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable);
        }
        let built = build_invalidation_v1(projection, slot)
            .map_err(|_| ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable);
        let (invalidation, endpoint_event, endpoint_ack, creator_event, creator_ack, digests) =
            match built {
                Ok(records) => records,
                Err(error) => {
                    plan.clear();
                    return Err(error);
                }
            };
        if digests.invalidation_digest.is_zero()
            || digests.endpoint_event_digest.is_zero()
            || digests.endpoint_ack_digest.is_zero()
            || digests.creator_event_digest.is_zero()
            || digests.creator_ack_digest.is_zero()
        {
            plan.clear();
            return Err(ExecutionLifecycleCoreErrorV1::CanonicalInvalidationContextUnavailable);
        }
        plan.digests[index] = Some(digests);
        plan.records[index] = Some(LifecyclePidExitWireRecordsV1 {
            invalidation,
            endpoint_event,
            endpoint_ack,
            creator_event,
            creator_ack,
        });
    }
    Ok(ExecutionLifecyclePidExitPreparedOwnerV1 {
        wire: Some(wire),
        core: Some(core),
        plan: Some(plan),
        armed: true,
    })
}

#[cfg(target_arch = "aarch64")]
impl ExecutionLifecyclePidExitPreparedOwnerV1 {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn matches_exact_cohort(&self, pids: &[u32]) -> bool {
        self.armed
            && self
                .plan
                .as_ref()
                .is_some_and(|plan| plan.matches_exact_cohort(pids))
    }

    /// Publishes the prepared cohort and releases the wire, core and plan
    /// locks. The returned readiness is delivered by the teardown caller only
    /// after it has released its own locks.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn commit_infallible(
        self,
        exact_pids: &[u32],
    ) -> PublishedLifecycleCreatorEventNotificationV1 {
        let mut owner = self;
        let (Some(wire), Some(core), Some(plan)) = (
            owner.wire.as_mut(),
            owner.core.as_mut(),
            owner.plan.as_mut(),
        ) else {
            execution_lifecycle_pid_exit_fail_stop();
        };
        if !plan.matches_exact_cohort(exact_pids) {
            execution_lifecycle_pid_exit_fail_stop();
        }
        let creator_notification = PublishedLifecycleCreatorEventNotificationV1 {
            creator_pids: super::execution_lifecycle::pid_exit_creator_notification_pids_v1(
                &plan.actions,
            ),
        };
        for index in 0..EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 {
            match plan.actions[index] {
                ExecutionLifecyclePidExitSlotPlanV1::Unchanged => {}
                ExecutionLifecyclePidExitSlotPlanV1::ClearPostAdmission(projection) => {
                    if !pid_exit_wire_post_admission_clear_matches_projection_v1(
                        &wire[index],
                        projection,
                    ) {
                        execution_lifecycle_pid_exit_fail_stop();
                    }
                    wire[index].clear();
                }
                ExecutionLifecyclePidExitSlotPlanV1::Invalidate(projection) => {
                    let Some(records) = plan.records[index] else {
                        execution_lifecycle_pid_exit_fail_stop();
                    };
                    if projection.audience_mask == 0 {
                        wire[index].clear();
                        continue;
                    }
                    wire[index].invalidation = Some(records.invalidation);
                    if projection.audience_mask
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                        != 0
                    {
                        wire[index].endpoint_invalidation_event = Some(records.endpoint_event);
                        wire[index].endpoint_invalidation_ack = Some(records.endpoint_ack);
                    } else {
                        wire[index].endpoint_invalidation_event = None;
                        wire[index].endpoint_invalidation_ack = None;
                    }
                    if projection.audience_mask
                        & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                        != 0
                    {
                        wire[index].creator_invalidation_event = Some(records.creator_event);
                        wire[index].creator_invalidation_ack = Some(records.creator_ack);
                    } else {
                        wire[index].creator_invalidation_event = None;
                        wire[index].creator_invalidation_ack = None;
                    }
                }
                ExecutionLifecyclePidExitSlotPlanV1::RetireInvalidationAudience {
                    prior_audience,
                    retired_audience,
                    invalidation,
                    registry_generation,
                    topology_sequence,
                } => {
                    if retired_audience == 0
                        || retired_audience & !prior_audience != 0
                        || !pid_exit_wire_invalidation_matches_projection_v1(
                            &wire[index],
                            prior_audience,
                            invalidation,
                            registry_generation,
                            topology_sequence,
                        )
                    {
                        execution_lifecycle_pid_exit_fail_stop();
                    }
                    let remaining_audience = prior_audience & !retired_audience;
                    if remaining_audience == 0 {
                        wire[index].clear();
                    } else {
                        if retired_audience
                            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                            != 0
                        {
                            wire[index].endpoint_invalidation_event = None;
                            wire[index].endpoint_invalidation_ack = None;
                        }
                        if retired_audience
                            & abi::execution_lifecycle::EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1
                            != 0
                        {
                            wire[index].creator_invalidation_event = None;
                            wire[index].creator_invalidation_ack = None;
                        }
                    }
                }
            }
        }
        core.publish_prepared_pid_exit_cohort_infallible(exact_pids, &plan.actions, &plan.digests);
        owner.armed = false;
        plan.clear();
        drop(owner.plan.take());
        drop(owner.core.take());
        drop(owner.wire.take());
        creator_notification
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for ExecutionLifecyclePidExitPreparedOwnerV1 {
    fn drop(&mut self) {
        if let Some(plan) = self.plan.as_mut() {
            plan.clear();
        } else if self.armed {
            execution_lifecycle_pid_exit_fail_stop();
        }
        self.armed = false;
        drop(self.plan.take());
        drop(self.core.take());
        drop(self.wire.take());
    }
}

#[cold]
#[track_caller]
fn lifecycle_wire_fail_stop_v1() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::LifecycleWire,
        &[],
    )
}

fn reason_from_raw_v1(raw: u16) -> Option<ExecutionLifecycleReasonV1> {
    Some(match raw {
        1 => ExecutionLifecycleReasonV1::PolicyRejected,
        13 => ExecutionLifecycleReasonV1::RegistryConflict,
        14 => ExecutionLifecycleReasonV1::MechanismRejected,
        15 => ExecutionLifecycleReasonV1::TargetQuarantined,
        19 => ExecutionLifecycleReasonV1::PayloadInvalid,
        23 => ExecutionLifecycleReasonV1::TargetAbsent,
        _ => return None,
    })
}

fn disposition_from_raw_v1(raw: u16) -> Option<ExecutionLifecycleTargetDispositionV1> {
    Some(match raw {
        1 => ExecutionLifecycleTargetDispositionV1::ClosedPresent,
        2 => ExecutionLifecycleTargetDispositionV1::TargetAbsent,
        3 => ExecutionLifecycleTargetDispositionV1::OutcomeUnknown,
        _ => return None,
    })
}

pub(crate) fn bind_execution_lifecycle_endpoint_v1<E>(
    current_pid: u32,
    request: ExecutionLifecycleEndpointBindRequestV1,
    copy_result_exact: impl FnOnce(&ExecutionLifecycleEndpointBindResultV1) -> Result<(), E>,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let namespace = crate::namespace::binding_or_unbound(current_pid).pid;
    crate::protected_endpoint::bind_production_execution_lifecycle_endpoint_v1(
        current_pid,
        request,
        namespace,
        copy_result_exact,
    )
    .map(|_| ())
    .map_err(|error| match error {
        crate::protected_endpoint::ExecutionLifecycleBindingPublishErrorV1::Copy(_) => {
            ExecutionLifecycleSyscallErrorV1::CopyFault
        }
        crate::protected_endpoint::ExecutionLifecycleBindingPublishErrorV1::Prepare(_) => {
            ExecutionLifecycleSyscallErrorV1::Stale
        }
    })
}

// Created only after both the core event and its retained wire have published.
// Move-only and private: this is a readiness notification, never a Permit.
struct PublishedLifecycleOfferNotificationV1 {
    endpoint_pid: u32,
}

impl PublishedLifecycleOfferNotificationV1 {
    fn notify(self) {
        // A stale/retiring waitset must not wake a reused PID slot. Rejection
        // cannot roll back the already-published offer or invite its replay.
        if let crate::sched::waitset::WaitsetAccessOutcomeV1::Applied(()) =
            crate::sched::waitset::signal_exact(
                self.endpoint_pid,
                abi::waitset::WAITSET_EXECUTION_LIFECYCLE,
            )
        {
            crate::sched::wake_pid(self.endpoint_pid);
        }
    }
}

/// Readiness owed to the creators of creator events the Kernel itself just
/// published (endpoint Permit/Reject, admitted commit, PID-exit invalidation).
/// Created only after the publication returned; move-only and never a Permit.
/// Every holder releases the lifecycle wire/core locks and its own teardown
/// locks before `notify`, which takes only the exact per-PID waitset slot and
/// the scheduler's wake path.
#[must_use = "a published creator event owes its creator one readiness bit"]
pub(crate) struct PublishedLifecycleCreatorEventNotificationV1 {
    creator_pids: super::execution_lifecycle::LifecycleCreatorNotificationPidsV1<
        EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    >,
}

impl PublishedLifecycleCreatorEventNotificationV1 {
    fn after_publish<T, E>(result: &Result<T, E>, creator_pid: u32) -> Self {
        Self {
            creator_pids: super::execution_lifecycle::creator_notification_after_publish_v1(
                result,
                creator_pid,
            ),
        }
    }

    pub(crate) fn notify(self) {
        // A stale/retiring waitset must not wake a reused PID slot. Rejection
        // cannot roll back the already-published event or invite its replay.
        let _ = super::execution_lifecycle::notify_lifecycle_creator_pids_v1(
            self.creator_pids.as_slice(),
            |pid| {
                matches!(
                    crate::sched::waitset::signal_exact(
                        pid,
                        abi::waitset::WAITSET_EXECUTION_LIFECYCLE,
                    ),
                    crate::sched::waitset::WaitsetAccessOutcomeV1::Applied(())
                )
            },
            |pid| {
                // The running creator (the admitted commit, or a reconcile
                // that tears down its own child) is not enqueued while it
                // runs; its next registered wait observes the bit at once.
                if crate::proc::current_pid() != Some(pid) {
                    crate::sched::wake_pid(pid);
                }
            },
        );
    }
}

pub(crate) fn submit_initial_process_offer_v1(
    current_pid: u32,
    offer: ExecutionLifecycleOfferSubmitV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    abi::execution_lifecycle::validate_execution_lifecycle_offer_submit_v1(&offer)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if offer.creation_binding.initiator_pid != current_pid
        || offer.creation_binding.endpoint_pid != current_pid
    {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let retained_binding = retained_dynamic_initial_image_binding_by_creator_exact_v1(
        offer.creation_binding.target_pid,
        current_pid,
    )?;
    if retained_binding != offer.creation_binding {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let creator_identity = execution_identity_exact_v1(current_pid)?;
    let target_identity = execution_identity_exact_v1(offer.creation_binding.target_pid)?;
    if target_identity.root != offer.creation_binding.target_root
        || target_identity.address_revision != offer.creation_binding.target_address_revision
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let endpoint_binding =
        crate::protected_endpoint::with_production_execution_lifecycle_binding_for_offer_exact_v1(
            offer.endpoint_pid,
            offer.binding_generation,
            offer.endpoint_role_digest,
            |projection| projection,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)?;
    let pre_slot_identity = DigestIdentityV1 {
        slot_index: u32::MAX,
        target_pid: offer.creation_binding.target_pid,
        creator_pid: current_pid,
        endpoint_pid: offer.endpoint_pid,
        slot_generation: 0,
        binding_generation: offer.binding_generation,
        endpoint_delivery_generation: 0,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: offer.creation_binding.transaction_generation,
    };
    let policy_context = digest_context_v1(
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope,
        current_pid,
        None,
        None,
        pre_slot_identity,
        offer.creation_binding.registration_digest,
        offer.endpoint_role_digest,
    );
    if execution_lifecycle_policy_envelope_digest_v1(&offer.policy_envelope, &policy_context)
        != offer.policy_envelope.envelope_digest
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let offer_context = digest_context_v1(
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::Offer,
        current_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        pre_slot_identity,
        offer.policy_envelope.envelope_digest,
        endpoint_binding.binding_digest,
    );
    let offer_digest = execution_lifecycle_offer_digest_v1(&offer, &offer_context);
    if offer_digest.is_zero() {
        return Err(ExecutionLifecycleSyscallErrorV1::Invariant);
    }
    let facts = ExecutionLifecycleOfferFactsV1 {
        operation: ExecutionLifecycleOperationV1::InitialProcess,
        creator_pid: current_pid,
        target_pid: offer.creation_binding.target_pid,
        endpoint_pid: offer.endpoint_pid,
        target_root: target_identity.root,
        target_address_space_incarnation: target_identity.address_space_incarnation,
        target_address_revision: target_identity.address_revision,
        creation_transaction_generation: offer.creation_binding.transaction_generation,
        creation_endpoint_pid: offer.creation_binding.endpoint_pid,
        creation_endpoint_binding_generation: offer.creation_binding.endpoint_binding_generation,
        creation_registration_nonce: offer.creation_binding.registration_nonce,
        creation_registration_digest: offer.creation_binding.registration_digest,
        binding_generation: offer.binding_generation,
        operation_sequence: offer.operation_sequence,
        correlation_nonce: offer.correlation_nonce,
        offer_digest,
        endpoint_binding_digest: endpoint_binding.binding_digest,
        policy_envelope: offer.policy_envelope,
    };
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let published = with_production_execution_lifecycle_v1(|core| {
        let reservation = core
            .reserve_initial_process_offer(facts)
            .map_err(map_core_error)?;
        publish_reserved_offer_locked_v1(
            reservation,
            &mut wire,
            facts,
            offer,
            endpoint_binding,
            ExecutionLifecycleObservedClosedPhaseV1::PreparedClosed,
        )
    });
    // No waitset/scheduler operation while retaining either publication lock.
    drop(wire);
    published?.1.notify();
    Ok(())
}

/// Builds the mechanism receipt and the endpoint offer event of a reserved
/// offer, then publishes both into the core and the retained wire slot. The
/// records carry the offer's own operation and transaction generation.
fn publish_reserved_offer_locked_v1<const MAILBOX: usize, const PID_SLOTS: usize>(
    reservation: ExecutionLifecycleOfferReservationClaimV1<'_, MAILBOX, PID_SLOTS>,
    wire: &mut [LifecycleWireSlotV1; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    facts: ExecutionLifecycleOfferFactsV1,
    offer: ExecutionLifecycleOfferSubmitV1,
    endpoint_binding: ExecutionLifecycleBindingProjectionV1,
    observed_closed_phase: ExecutionLifecycleObservedClosedPhaseV1,
) -> Result<
    (
        ExecutionLifecycleOfferReservationProjectionV1,
        PublishedLifecycleOfferNotificationV1,
    ),
    ExecutionLifecycleSyscallErrorV1,
> {
    let offer_digest = facts.offer_digest;
    let projection = reservation.projection();
    let slot = wire
        .get_mut(projection.slot_index)
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    if slot.slot_generation != 0 || slot.offer.is_some() {
        lifecycle_wire_fail_stop_v1();
    }
    let slot_index = u32::try_from(projection.slot_index)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let identity = DigestIdentityV1 {
        slot_index,
        target_pid: facts.target_pid,
        creator_pid: facts.creator_pid,
        endpoint_pid: facts.endpoint_pid,
        slot_generation: projection.slot_generation,
        binding_generation: facts.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: facts.creation_transaction_generation,
    };
    let mut receipt = ExecutionLifecycleMechanismReceiptV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
        operation: facts.operation as u16,
        observed_closed_phase: observed_closed_phase as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index,
        target_pid: facts.target_pid,
        endpoint_pid: facts.endpoint_pid,
        creator_pid: facts.creator_pid,
        slot_generation: projection.slot_generation,
        binding_generation: facts.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        transaction_generation: facts.creation_transaction_generation,
        target_root: facts.target_root,
        target_address_revision: facts.target_address_revision,
        offer_digest,
        endpoint_binding_digest: endpoint_binding.binding_digest,
        receipt_digest: Digest256::zero(),
        target_address_space_incarnation: facts.target_address_space_incarnation,
        reserved1: [0; 8],
    };
    let receipt_context = digest_context_for_operation_v1(
        facts.operation,
        ExecutionLifecycleDigestLaneV1::Endpoint,
        ExecutionLifecycleDigestRecordKindV1::MechanismReceipt,
        endpoint_binding.endpoint_pid,
        Some(ExecutionIdentityV1 {
            pid: endpoint_binding.endpoint_pid,
            root: endpoint_binding.endpoint_root,
            address_revision: endpoint_binding.endpoint_address_revision,
            address_space_incarnation: endpoint_binding.endpoint_address_space_incarnation,
        }),
        Some(endpoint_binding),
        identity,
        offer_digest,
        endpoint_binding.binding_digest,
    );
    receipt.receipt_digest =
        execution_lifecycle_mechanism_receipt_digest_v1(&receipt, &receipt_context);
    let mut body = [0u8; 896];
    body[..704].copy_from_slice(&encode_execution_lifecycle_offer_submit_v1(&offer));
    body[704..].copy_from_slice(&encode_execution_lifecycle_mechanism_receipt_v1(&receipt));
    let mut event = ExecutionLifecycleEndpointEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Offer as u16,
        operation: facts.operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index,
        target_pid: facts.target_pid,
        endpoint_pid: facts.endpoint_pid,
        creator_pid: facts.creator_pid,
        slot_generation: projection.slot_generation,
        binding_generation: facts.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        event_sequence: projection.endpoint_event_sequence,
        payload_len: 896,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body,
    };
    let event_context = digest_context_for_operation_v1(
        facts.operation,
        ExecutionLifecycleDigestLaneV1::Endpoint,
        ExecutionLifecycleDigestRecordKindV1::EndpointEvent,
        endpoint_binding.endpoint_pid,
        Some(ExecutionIdentityV1 {
            pid: endpoint_binding.endpoint_pid,
            root: endpoint_binding.endpoint_root,
            address_revision: endpoint_binding.endpoint_address_revision,
            address_space_incarnation: endpoint_binding.endpoint_address_space_incarnation,
        }),
        Some(endpoint_binding),
        identity,
        receipt.receipt_digest,
        offer_digest,
    );
    event.event_digest = execution_lifecycle_endpoint_event_digest_v1(&event, &event_context);
    reservation
        .publish(receipt.receipt_digest, event.event_digest)
        .map_err(map_core_error)?;
    slot.slot_generation = projection.slot_generation;
    slot.transaction_generation = facts.creation_transaction_generation;
    slot.endpoint_binding = Some(endpoint_binding);
    slot.offer = Some(offer);
    slot.mechanism_receipt = Some(receipt);
    slot.endpoint_offer_event = Some(event);
    Ok((
        projection,
        PublishedLifecycleOfferNotificationV1 {
            endpoint_pid: endpoint_binding.endpoint_pid,
        },
    ))
}

#[cfg(kagiroi_linux_personality_active)]
/// A published Kernel-built ThreadClone offer. Its notification signals the
/// endpoint only after every publication lock is released.
#[cfg(target_arch = "aarch64")]
#[must_use = "a published clone offer must notify its endpoint"]
pub(crate) struct ExecutionLifecycleThreadCloneOfferPublishedV1 {
    pub(crate) slot_index: usize,
    pub(crate) slot_generation: u64,
    notification: PublishedLifecycleOfferNotificationV1,
}

#[cfg(kagiroi_linux_personality_active)]
impl ExecutionLifecycleThreadCloneOfferPublishedV1 {
    pub(crate) fn notify(self) {
        self.notification.notify();
    }
}

#[cfg(kagiroi_linux_personality_active)]
/// The ThreadClone offer the Kernel builds at the parent's capture (A4.2
/// section 7.2): no creation binding, the resident lifecycle endpoint, and
/// the captured raw syscall in the opaque 0x0102 policy payload. The parent
/// and its origin address facts must still be exact at publication.
#[cfg(target_arch = "aarch64")]
pub(crate) fn publish_thread_clone_offer_v1(
    payload: ExecutionLifecycleThreadClonePolicyPayloadV1,
) -> Result<ExecutionLifecycleThreadCloneOfferPublishedV1, ExecutionLifecycleSyscallErrorV1> {
    abi::execution_lifecycle_clone::validate_thread_clone_policy_payload_v1(&payload)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    let parent_identity = execution_identity_exact_v1(payload.parent_pid)?;
    if parent_identity.root != payload.parent_root
        || parent_identity.address_space_incarnation != payload.parent_address_space_incarnation
        || parent_identity.address_revision != payload.parent_address_revision
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let endpoint_binding =
        crate::protected_endpoint::with_resident_production_execution_lifecycle_binding_v1(
            |projection| projection,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Busy)?;
    if endpoint_binding.endpoint_pid == payload.parent_pid
        || endpoint_binding.endpoint_pid == payload.child_pid
    {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let operation = ExecutionLifecycleOperationV1::ThreadClone;
    let pre_slot_identity = DigestIdentityV1 {
        slot_index: u32::MAX,
        target_pid: payload.child_pid,
        creator_pid: payload.parent_pid,
        endpoint_pid: endpoint_binding.endpoint_pid,
        slot_generation: 0,
        binding_generation: endpoint_binding.binding_generation,
        endpoint_delivery_generation: 0,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: 0,
    };
    let mut policy_envelope = abi::execution_lifecycle::ExecutionLifecyclePolicyEnvelopeV1 {
        version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
        size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
        schema: abi::execution_lifecycle::EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
        operation: operation as u16,
        payload_len:
            abi::execution_lifecycle_clone::EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload: [0; abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    };
    policy_envelope.payload[..usize::from(
        abi::execution_lifecycle_clone::EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
    )]
        .copy_from_slice(&payload.to_le_bytes());
    let policy_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope,
        payload.parent_pid,
        None,
        None,
        pre_slot_identity,
        Digest256::zero(),
        endpoint_binding.endpoint_role_digest,
    );
    policy_envelope.envelope_digest =
        execution_lifecycle_policy_envelope_digest_v1(&policy_envelope, &policy_context);
    if policy_envelope.envelope_digest.is_zero() {
        return Err(ExecutionLifecycleSyscallErrorV1::Invariant);
    }

    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let published = with_production_execution_lifecycle_v1(|core| {
        let operation_sequence = core
            .next_creator_operation_sequence(
                payload.parent_pid,
                endpoint_binding.binding_generation,
            )
            .map_err(map_core_error)?;
        let correlation_nonce = abi::proof::Correlation128::from_u128(
            (u128::from(payload.parent_pid) << 96)
                | (u128::from(payload.child_pid) << 64)
                | u128::from(operation_sequence),
        );
        let offer = ExecutionLifecycleOfferSubmitV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
            operation: operation as u16,
            policy_schema:
                abi::execution_lifecycle::EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            operation_sequence,
            correlation_nonce,
            endpoint_pid: endpoint_binding.endpoint_pid,
            reserved1: 0,
            binding_generation: endpoint_binding.binding_generation,
            endpoint_role_digest: endpoint_binding.endpoint_role_digest,
            creation_binding: abi::execution_creation::ExecutionCreationBindingV1::default(),
            policy_envelope,
        };
        abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_offer_submit_v1(
            &offer,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?;
        let offer_context = digest_context_for_operation_v1(
            operation,
            ExecutionLifecycleDigestLaneV1::Creator,
            ExecutionLifecycleDigestRecordKindV1::Offer,
            payload.parent_pid,
            Some(parent_identity),
            Some(endpoint_binding),
            pre_slot_identity,
            policy_envelope.envelope_digest,
            endpoint_binding.binding_digest,
        );
        let offer_digest = execution_lifecycle_offer_digest_v1(&offer, &offer_context);
        if offer_digest.is_zero() {
            return Err(ExecutionLifecycleSyscallErrorV1::Invariant);
        }
        let facts = ExecutionLifecycleOfferFactsV1 {
            operation,
            creator_pid: payload.parent_pid,
            target_pid: payload.child_pid,
            endpoint_pid: endpoint_binding.endpoint_pid,
            target_root: payload.parent_root,
            target_address_space_incarnation: payload.parent_address_space_incarnation,
            target_address_revision: payload.parent_address_revision,
            creation_transaction_generation: 0,
            creation_endpoint_pid: 0,
            creation_endpoint_binding_generation: 0,
            creation_registration_nonce: abi::proof::Correlation128::zero(),
            creation_registration_digest: Digest256::zero(),
            binding_generation: endpoint_binding.binding_generation,
            operation_sequence,
            correlation_nonce,
            offer_digest,
            endpoint_binding_digest: endpoint_binding.binding_digest,
            policy_envelope,
        };
        let reservation = core
            .reserve_thread_clone_offer(facts)
            .map_err(map_core_error)?;
        publish_reserved_offer_locked_v1(
            reservation,
            &mut wire,
            facts,
            offer,
            endpoint_binding,
            ExecutionLifecycleObservedClosedPhaseV1::ThreadParentCapturedClosed,
        )
        .map(
            |(projection, notification)| ExecutionLifecycleThreadCloneOfferPublishedV1 {
                slot_index: projection.slot_index,
                slot_generation: projection.slot_generation,
                notification,
            },
        )
    });
    // No waitset/scheduler operation while retaining either publication lock.
    drop(wire);
    published
}

fn retained_dynamic_initial_image_binding_by_creator_exact_v1(
    target_pid: u32,
    creator_pid: u32,
) -> Result<abi::execution_creation::ExecutionCreationBindingV1, ExecutionLifecycleSyscallErrorV1> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::proc::initial_image::dynamic_prepared_initial_image_binding_by_creator_exact_v1(
            target_pid,
            creator_pid,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)
    }
    #[cfg(target_arch = "x86_64")]
    {
        // x86_64 intentionally has no dynamic initial-image creation origin:
        // syscall 632 stays ENOSYS and `proc::initial_image` is not compiled.
        // The common offer wire is still validated above; without a retained
        // non-Copy creation binding, copied offer bytes are stale authority.
        let _ = (target_pid, creator_pid);
        Err(ExecutionLifecycleSyscallErrorV1::Stale)
    }
}

fn endpoint_projection_matches_event_v1(
    projection: ExecutionLifecycleDeliveryProjectionV1,
    event: &ExecutionLifecycleEndpointEventV1,
) -> bool {
    projection.lane == ExecutionLifecycleDeliveryLaneV1::Endpoint
        && event.event_kind == projection.event_kind as u16
        && event.operation == projection.operation as u16
        && event.slot_index as usize == projection.slot_index
        && event.target_pid == projection.target_pid
        && event.endpoint_pid == projection.endpoint_pid
        && event.creator_pid == projection.creator_pid
        && event.slot_generation == projection.slot_generation
        && event.binding_generation == projection.binding_generation
        && event.endpoint_delivery_generation == projection.delivery_generation
        && event.event_sequence == projection.event_sequence
        && event.event_digest == projection.event_digest
}

pub(crate) fn dequeue_execution_lifecycle_endpoint_v1<O, P, E>(
    current_pid: u32,
    prepare_output: impl FnOnce() -> Result<O, P>,
    copy_event_exact: impl FnOnce(&O, &ExecutionLifecycleEndpointEventV1) -> Result<(), E>,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    with_production_execution_lifecycle_dequeue_output_v1(
        &PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1,
        || prepare_output().map_err(|_| ExecutionLifecycleSyscallErrorV1::CopyFault),
        |wire, core, output| {
            // BIND residency exists before the first offer and after the queue is
            // drained. Preserve wire -> core -> output -> binding-owner order; the
            // queued slot only corroborates the selected delivery, never grants
            // permission to poll the endpoint.
            crate::protected_endpoint::with_production_execution_lifecycle_binding_for_endpoint_exact_v1(
            current_pid,
            |binding| {
                let claim = core
                    .claim_endpoint_event(current_pid, binding.binding_generation)
                    .map_err(map_core_error)?;
                let projection = claim.projection();
                let slot = wire
                    .get(projection.slot_index)
                    .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
                if slot.endpoint_binding != Some(binding) {
                    return Err(ExecutionLifecycleSyscallErrorV1::Stale);
                }
                let event = match projection.event_kind {
                    ExecutionLifecycleEventKindV1::Offer => slot.endpoint_offer_event.as_ref(),
                    ExecutionLifecycleEventKindV1::Invalidation => {
                        slot.endpoint_invalidation_event.as_ref()
                    }
                    _ => None,
                }
                .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
                if !endpoint_projection_matches_event_v1(projection, event) {
                    lifecycle_wire_fail_stop_v1();
                }
                copy_event_exact(output, event).map_err(|_| ExecutionLifecycleSyscallErrorV1::CopyFault)?;
                claim.complete().map_err(map_core_error)?;
                Ok(())
            },
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)?
        },
    )
}

fn get_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn get_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("fixed u32"))
}

fn get_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed u64"))
}

fn get_digest(bytes: &[u8], offset: usize) -> Digest256 {
    Digest256::from_bytes(bytes[offset..offset + 32].try_into().expect("fixed digest"))
}

fn mechanism_plan_matches_slot_v1(
    plan: &ExecutionLifecycleMechanismPlanEnvelopeV1,
    decision: &ExecutionLifecycleEndpointDecisionV1,
    slot: &LifecycleWireSlotV1,
) -> bool {
    let Some(offer) = slot.offer.as_ref() else {
        return false;
    };
    let Some(receipt) = slot.mechanism_receipt.as_ref() else {
        return false;
    };
    let payload = &plan.payload;
    get_u16(payload, 0) == abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1
        && get_u16(payload, 2)
            == abi::execution_lifecycle::EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1
        && get_u32(payload, 4) == 0
        && get_u32(payload, 8) == decision.target_pid
        && get_u16(payload, 12)
            == abi::execution_lifecycle::EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1
        && get_u16(payload, 14) == 0
        && get_u64(payload, 16) == receipt.target_root
        && get_u64(payload, 24) == receipt.target_address_space_incarnation
        && get_u64(payload, 32) == receipt.target_address_revision
        && get_u64(payload, 40) == decision.registry_generation
        && get_u64(payload, 48) == decision.topology_sequence
        && get_u64(payload, 56) == receipt.transaction_generation
        && get_u64(payload, 64) == receipt.binding_generation
        && get_digest(payload, 72) == receipt.receipt_digest
        && get_digest(payload, 104) == offer.policy_envelope.envelope_digest
        && get_digest(payload, 136) == receipt.offer_digest
        && payload[168..192].iter().all(|byte| *byte == 0)
}

fn exact_endpoint_input_context_v1(
    kind: ExecutionLifecycleDigestRecordKindV1,
    current_pid: u32,
    decision: &ExecutionLifecycleEndpointDecisionV1,
    transaction_generation: u64,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    // The decision's own wire operation, already validated by its caller.
    let operation = if decision.operation == ExecutionLifecycleOperationV1::ThreadClone as u16 {
        ExecutionLifecycleOperationV1::ThreadClone
    } else {
        ExecutionLifecycleOperationV1::InitialProcess
    };
    digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Endpoint,
        kind,
        current_pid,
        None,
        None,
        DigestIdentityV1 {
            slot_index: decision.slot_index,
            target_pid: decision.target_pid,
            creator_pid: decision.creator_pid,
            endpoint_pid: decision.endpoint_pid,
            slot_generation: decision.slot_generation,
            binding_generation: decision.binding_generation,
            endpoint_delivery_generation: decision.endpoint_delivery_generation,
            creator_delivery_generation: 0,
            permit_generation: 0,
            transaction_generation,
        },
        outer_digest,
        secondary_outer_digest,
    )
}

fn build_permit_and_creator_event_v1(
    prospective: super::execution_lifecycle::ExecutionLifecycleProspectivePermitProjectionV1,
    decision: &ExecutionLifecycleEndpointDecisionV1,
    slot: &LifecycleWireSlotV1,
) -> Result<
    (
        ExecutionLifecyclePermitSelectorV1,
        ExecutionLifecycleCreatorEventV1,
        ExecutionLifecyclePermitDigestSetV1,
    ),
    ExecutionLifecycleSyscallErrorV1,
> {
    let operation = wire_slot_operation_v1(slot)?;
    let endpoint_binding = slot
        .endpoint_binding
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let creator_identity = execution_identity_exact_v1(prospective.creator_pid)?;
    let mut permit = ExecutionLifecyclePermitSelectorV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
        operation: operation as u16,
        slot_index: u16::try_from(prospective.slot_index)
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?,
        creator_pid: prospective.creator_pid,
        target_pid: prospective.target_pid,
        endpoint_pid: prospective.endpoint_pid,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        slot_generation: prospective.slot_generation,
        binding_generation: prospective.binding_generation,
        endpoint_delivery_generation: prospective.endpoint_delivery_generation,
        permit_generation: prospective.permit_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        offer_digest: prospective.offer_digest,
        permit_digest: Digest256::zero(),
    };
    let identity = DigestIdentityV1 {
        slot_index: u32::try_from(prospective.slot_index)
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?,
        target_pid: prospective.target_pid,
        creator_pid: prospective.creator_pid,
        endpoint_pid: prospective.endpoint_pid,
        slot_generation: prospective.slot_generation,
        binding_generation: prospective.binding_generation,
        endpoint_delivery_generation: prospective.endpoint_delivery_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        permit_generation: prospective.permit_generation,
        transaction_generation: slot.transaction_generation,
    };
    let permit_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::PermitSelector,
        prospective.creator_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        identity,
        decision.decision_digest,
        decision.mechanism_plan.envelope_digest,
    );
    permit.permit_digest = execution_lifecycle_permit_digest_v1(&permit, &permit_context);
    let mut body = [0u8; 384];
    body[..128].copy_from_slice(&encode_execution_lifecycle_permit_selector_v1(&permit));
    let mut event = ExecutionLifecycleCreatorEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Permit as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: prospective.target_pid,
        endpoint_pid: prospective.endpoint_pid,
        creator_pid: prospective.creator_pid,
        slot_generation: prospective.slot_generation,
        binding_generation: prospective.binding_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        event_sequence: prospective.creator_event_sequence,
        payload_len: 128,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body,
    };
    let event_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::CreatorEvent,
        prospective.creator_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        identity,
        permit.permit_digest,
        endpoint_binding.binding_digest,
    );
    event.event_digest = execution_lifecycle_creator_event_digest_v1(&event, &event_context);
    Ok((
        permit,
        event,
        ExecutionLifecyclePermitDigestSetV1 {
            permit_digest: permit.permit_digest,
            creator_event_digest: event.event_digest,
        },
    ))
}

fn build_invalidation_v1(
    projection: ExecutionLifecycleInvalidationIdentityProjectionV1,
    slot: &LifecycleWireSlotV1,
) -> Result<
    (
        ExecutionLifecycleInvalidationV1,
        ExecutionLifecycleEndpointEventV1,
        ExecutionLifecycleEndpointDecisionV1,
        ExecutionLifecycleCreatorEventV1,
        ExecutionLifecycleCreatorAckV1,
        ExecutionLifecycleInvalidationDigestSetV1,
    ),
    ExecutionLifecycleSyscallErrorV1,
> {
    let operation = wire_slot_operation_v1(slot)?;
    let endpoint_binding = slot
        .endpoint_binding
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let endpoint_identity = execution_identity_exact_v1(projection.endpoint_pid)?;
    let creator_identity = execution_identity_exact_v1(projection.creator_pid)?;
    let identity = DigestIdentityV1 {
        slot_index: u32::try_from(projection.slot_index)
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?,
        target_pid: projection.target_pid,
        creator_pid: projection.creator_pid,
        endpoint_pid: projection.endpoint_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        creator_delivery_generation: projection.creator_delivery_generation,
        permit_generation: 0,
        transaction_generation: slot.transaction_generation,
    };
    let mut invalidation = ExecutionLifecycleInvalidationV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
        last_complete_transition: projection.last_complete_transition as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        target_disposition: projection.target_disposition as u16,
        reason: projection.reason as u16,
        audience_mask: projection.audience_mask,
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        creator_pid: projection.creator_pid,
        endpoint_pid: projection.endpoint_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        creator_delivery_generation: projection.creator_delivery_generation,
        invalidation_generation: projection.invalidation_generation,
        target_root: projection.target_root,
        target_address_revision: projection.target_address_revision,
        offer_digest: projection.offer_digest,
        permit_digest: projection.permit_digest,
        invalidation_digest: Digest256::zero(),
        target_address_space_incarnation: projection.target_address_space_incarnation,
        reserved0: [0; 64],
    };
    let invalidation_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::SharedInvalidation,
        ExecutionLifecycleDigestRecordKindV1::Invalidation,
        0,
        None,
        None,
        identity,
        endpoint_binding.binding_digest,
        if projection.permit_digest.is_zero() {
            projection.offer_digest
        } else {
            projection.permit_digest
        },
    );
    invalidation.invalidation_digest =
        execution_lifecycle_invalidation_digest_v1(&invalidation, &invalidation_context);
    let encoded_invalidation = encode_execution_lifecycle_invalidation_v1(&invalidation);

    let mut endpoint_body = [0u8; 896];
    endpoint_body[..256].copy_from_slice(&encoded_invalidation);
    let mut endpoint_event = ExecutionLifecycleEndpointEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        endpoint_pid: projection.endpoint_pid,
        creator_pid: projection.creator_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        event_sequence: projection.endpoint_event_sequence,
        payload_len: 256,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body: endpoint_body,
    };
    let endpoint_event_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Endpoint,
        ExecutionLifecycleDigestRecordKindV1::EndpointEvent,
        projection.endpoint_pid,
        Some(endpoint_identity),
        Some(endpoint_binding),
        identity,
        invalidation.invalidation_digest,
        endpoint_binding.binding_digest,
    );
    endpoint_event.event_digest =
        execution_lifecycle_endpoint_event_digest_v1(&endpoint_event, &endpoint_event_context);

    let mut endpoint_ack = ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: ExecutionLifecycleDecisionKindV1::InvalidationAck as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        endpoint_pid: projection.endpoint_pid,
        creator_pid: projection.creator_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        registry_generation: projection.registry_generation,
        topology_sequence: projection.topology_sequence,
        decision_reason: projection.reason as u16,
        target_disposition: projection.target_disposition as u16,
        reserved1: 0,
        offer_digest: projection.offer_digest,
        endpoint_event_digest: endpoint_event.event_digest,
        mechanism_plan_or_invalidation_digest: invalidation.invalidation_digest,
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan: ExecutionLifecycleMechanismPlanEnvelopeV1 {
            version: 0,
            size: 0,
            schema: 0,
            operation: 0,
            payload_len: 0,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; abi::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: Digest256::zero(),
            reserved1: [0; 32],
        },
    };
    let endpoint_ack_context = exact_endpoint_input_context_v1(
        ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
        projection.endpoint_pid,
        &endpoint_ack,
        0,
        endpoint_event.event_digest,
        invalidation.invalidation_digest,
    );
    endpoint_ack.decision_digest =
        execution_lifecycle_endpoint_decision_digest_v1(&endpoint_ack, &endpoint_ack_context);

    let mut creator_body = [0u8; 384];
    creator_body[..256].copy_from_slice(&encoded_invalidation);
    let mut creator_event = ExecutionLifecycleCreatorEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        endpoint_pid: projection.endpoint_pid,
        creator_pid: projection.creator_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        creator_delivery_generation: projection.creator_delivery_generation,
        event_sequence: projection.creator_event_sequence,
        payload_len: 256,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body: creator_body,
    };
    let creator_event_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::CreatorEvent,
        projection.creator_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        identity,
        invalidation.invalidation_digest,
        endpoint_binding.binding_digest,
    );
    creator_event.event_digest =
        execution_lifecycle_creator_event_digest_v1(&creator_event, &creator_event_context);
    let mut creator_ack = ExecutionLifecycleCreatorAckV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1,
        ack_kind: ExecutionLifecycleCreatorAckKindV1::Invalidation as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        creator_pid: projection.creator_pid,
        endpoint_pid: projection.endpoint_pid,
        slot_generation: projection.slot_generation,
        binding_generation: projection.binding_generation,
        creator_delivery_generation: projection.creator_delivery_generation,
        endpoint_delivery_generation: projection.endpoint_delivery_generation,
        creator_event_digest: creator_event.event_digest,
        ack_digest: Digest256::zero(),
        reserved1: [0; 128],
    };
    let creator_ack_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::CreatorAck,
        projection.creator_pid,
        None,
        None,
        identity,
        creator_event.event_digest,
        invalidation.invalidation_digest,
    );
    creator_ack.ack_digest =
        execution_lifecycle_creator_ack_digest_v1(&creator_ack, &creator_ack_context);
    Ok((
        invalidation,
        endpoint_event,
        endpoint_ack,
        creator_event,
        creator_ack,
        ExecutionLifecycleInvalidationDigestSetV1 {
            invalidation_digest: invalidation.invalidation_digest,
            endpoint_event_digest: endpoint_event.event_digest,
            endpoint_ack_digest: endpoint_ack.decision_digest,
            creator_event_digest: creator_event.event_digest,
            creator_ack_digest: creator_ack.ack_digest,
        },
    ))
}

pub(crate) fn acknowledge_execution_lifecycle_endpoint_v1(
    current_pid: u32,
    decision: ExecutionLifecycleEndpointDecisionV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) || decision.endpoint_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    abi::execution_lifecycle::validate_execution_lifecycle_endpoint_decision_v1(&decision)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get_mut(decision.slot_index as usize)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if slot.slot_generation != decision.slot_generation {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let endpoint_binding = slot
        .endpoint_binding
        .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    crate::protected_endpoint::with_production_execution_lifecycle_binding_exact_v1(
        current_pid,
        decision.binding_generation,
        endpoint_binding.endpoint_role_digest,
        endpoint_binding.binding_digest,
        |_| (),
    )
    .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)?;
    let offer_event = slot
        .endpoint_offer_event
        .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    if decision.decision_kind != ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        && decision.endpoint_event_digest != offer_event.event_digest
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let secondary = if decision.decision_kind == ExecutionLifecycleDecisionKindV1::Permit as u16 {
        decision.mechanism_plan.envelope_digest
    } else if decision.decision_kind == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16 {
        decision.mechanism_plan_or_invalidation_digest
    } else {
        Digest256::zero()
    };
    let decision_context = exact_endpoint_input_context_v1(
        ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
        current_pid,
        &decision,
        if decision.decision_kind == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16 {
            0
        } else {
            slot.transaction_generation
        },
        decision.endpoint_event_digest,
        secondary,
    );
    if execution_lifecycle_endpoint_decision_digest_v1(&decision, &decision_context)
        != decision.decision_digest
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    // Permit and Reject publish one creator event; an endpoint invalidation
    // ACK publishes none (creator 0 owes no bit).
    let (published, creator_pid) = match decision.decision_kind {
        value if value == ExecutionLifecycleDecisionKindV1::Permit as u16 => {
            if !mechanism_plan_matches_slot_v1(&decision.mechanism_plan, &decision, slot) {
                return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument);
            }
            let plan_context = exact_endpoint_input_context_v1(
                ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
                current_pid,
                &decision,
                slot.transaction_generation,
                decision.offer_digest,
                slot.mechanism_receipt
                    .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?
                    .receipt_digest,
            );
            if execution_lifecycle_mechanism_plan_envelope_digest_v1(
                &decision.mechanism_plan,
                &plan_context,
            ) != decision.mechanism_plan.envelope_digest
            {
                return Err(ExecutionLifecycleSyscallErrorV1::Stale);
            }
            let facts = ExecutionLifecyclePermitDecisionFactsV1 {
                lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
                operation: ExecutionLifecycleOperationV1::InitialProcess,
                slot_index: decision.slot_index as usize,
                creator_pid: decision.creator_pid,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                endpoint_event_sequence: offer_event.event_sequence,
                offer_digest: decision.offer_digest,
                endpoint_event_digest: decision.endpoint_event_digest,
                mechanism_plan: decision.mechanism_plan,
                decision_digest: decision.decision_digest,
                acceptance_eligible: false,
                release_proof: false,
            };
            let published = with_production_execution_lifecycle_v1(|core| {
                let claim = core
                    .begin_permit_decision(current_pid, facts)
                    .map_err(map_core_error)?;
                let prospective = claim.projection();
                let (permit, creator_event, digests) =
                    build_permit_and_creator_event_v1(prospective, &decision, slot)?;
                let committed = claim.commit(digests).map_err(map_core_error)?;
                if committed.permit_digest != permit.permit_digest {
                    lifecycle_wire_fail_stop_v1();
                }
                slot.permit = Some(permit);
                slot.creator_permit_event = Some(creator_event);
                Ok(())
            });
            (published, decision.creator_pid)
        }
        value if value == ExecutionLifecycleDecisionKindV1::Reject as u16 => {
            let reason = reason_from_raw_v1(decision.decision_reason)
                .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
            let target_disposition = disposition_from_raw_v1(decision.target_disposition)
                .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
            let facts = ExecutionLifecycleRejectDecisionFactsV1 {
                operation: ExecutionLifecycleOperationV1::InitialProcess,
                slot_index: decision.slot_index as usize,
                creator_pid: decision.creator_pid,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                offer_digest: decision.offer_digest,
                endpoint_event_digest: decision.endpoint_event_digest,
                reason,
                target_disposition,
                decision_digest: decision.decision_digest,
                acceptance_eligible: false,
                release_proof: false,
            };
            let published = with_production_execution_lifecycle_v1(|core| {
                let claim = core
                    .begin_endpoint_rejection(current_pid, facts)
                    .map_err(map_core_error)?;
                let projection = claim.projection_without_digests();
                let (
                    invalidation,
                    endpoint_event,
                    endpoint_ack,
                    creator_event,
                    creator_ack,
                    digests,
                ) = build_invalidation_v1(projection, slot)?;
                let committed = claim.commit(digests).map_err(map_core_error)?;
                slot.invalidation = Some(invalidation);
                slot.endpoint_invalidation_event = Some(endpoint_event);
                slot.endpoint_invalidation_ack = Some(endpoint_ack);
                slot.creator_invalidation_event = Some(creator_event);
                slot.creator_invalidation_ack = Some(creator_ack);
                if core.publish_invalidated_exact(committed).is_err() {
                    lifecycle_wire_fail_stop_v1();
                }
                Ok(())
            });
            (published, decision.creator_pid)
        }
        value if value == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16 => {
            let expected = slot
                .endpoint_invalidation_ack
                .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
            if decision != expected {
                return Err(ExecutionLifecycleSyscallErrorV1::Stale);
            }
            let invalidation = slot
                .invalidation
                .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
            let ack = ExecutionLifecycleAckProjectionV1 {
                lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
                event_kind: ExecutionLifecycleEventKindV1::Invalidation,
                slot_index: decision.slot_index as usize,
                creator_pid: decision.creator_pid,
                endpoint_pid: decision.endpoint_pid,
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                delivery_generation: decision.endpoint_delivery_generation,
                event_digest: decision.endpoint_event_digest,
                payload_digest: invalidation.invalidation_digest,
                ack_digest: decision.decision_digest,
                acceptance_eligible: false,
                release_proof: false,
            };
            let creator_lane_remains = slot.creator_invalidation_event.is_some()
                && slot.creator_invalidation_ack.is_some();
            with_production_execution_lifecycle_v1(|core| {
                core.begin_endpoint_invalidation_ack(current_pid, ack)
                    .map_err(map_core_error)?
                    .commit()
                    .map_err(map_core_error)
            })?;
            if creator_lane_remains {
                slot.endpoint_invalidation_event = None;
                slot.endpoint_invalidation_ack = None;
            } else {
                slot.clear();
            }
            (Ok(()), 0)
        }
        _ => return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument),
    };
    // The creator learns of the Kernel-published event only from this bit.
    // It is delivered after the wire lock (and the core lock inside the
    // closure above) has been released.
    let notification =
        PublishedLifecycleCreatorEventNotificationV1::after_publish(&published, creator_pid);
    drop(wire);
    notification.notify();
    published
}

#[cfg(kagiroi_linux_personality_active)]
/// The generic endpoint-decision checks of 628 for a retained ThreadClone
/// slot: the slot generation, the exact resident binding, the offer event
/// (except for an invalidation ACK) and the decision digest.
#[cfg(target_arch = "aarch64")]
fn validate_thread_clone_decision_locked_v1(
    current_pid: u32,
    decision: &ExecutionLifecycleEndpointDecisionV1,
    slot: &LifecycleWireSlotV1,
) -> Result<ExecutionLifecycleEndpointEventV1, ExecutionLifecycleSyscallErrorV1> {
    if wire_slot_operation_v1(slot)? != ExecutionLifecycleOperationV1::ThreadClone {
        return Err(ExecutionLifecycleSyscallErrorV1::Unsupported);
    }
    if slot.slot_generation != decision.slot_generation {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let endpoint_binding = slot
        .endpoint_binding
        .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    crate::protected_endpoint::with_production_execution_lifecycle_binding_exact_v1(
        current_pid,
        decision.binding_generation,
        endpoint_binding.endpoint_role_digest,
        endpoint_binding.binding_digest,
        |_| (),
    )
    .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)?;
    let offer_event = slot
        .endpoint_offer_event
        .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    let invalidation_ack =
        decision.decision_kind == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16;
    if !invalidation_ack && decision.endpoint_event_digest != offer_event.event_digest {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let secondary = if decision.decision_kind == ExecutionLifecycleDecisionKindV1::Permit as u16 {
        decision.mechanism_plan.envelope_digest
    } else if invalidation_ack {
        decision.mechanism_plan_or_invalidation_digest
    } else {
        Digest256::zero()
    };
    let decision_context = exact_endpoint_input_context_v1(
        ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
        current_pid,
        decision,
        if invalidation_ack {
            0
        } else {
            slot.transaction_generation
        },
        decision.endpoint_event_digest,
        secondary,
    );
    if execution_lifecycle_endpoint_decision_digest_v1(decision, &decision_context)
        != decision.decision_digest
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    Ok(offer_event)
}

#[cfg(kagiroi_linux_personality_active)]
/// A ThreadClone Permit that passed every wire check against the retained
/// offer. It mutates nothing; only `commit_thread_clone_permit_v1` installs it.
#[cfg(target_arch = "aarch64")]
pub(crate) struct ValidatedThreadClonePermitV1 {
    decision: ExecutionLifecycleEndpointDecisionV1,
    endpoint_event_sequence: u64,
}

#[cfg(kagiroi_linux_personality_active)]
/// Wire validation of a ThreadClone Permit decision (A4.2 section 7.2).
#[cfg(target_arch = "aarch64")]
pub(crate) fn validate_thread_clone_permit_v1(
    current_pid: u32,
    decision: ExecutionLifecycleEndpointDecisionV1,
) -> Result<
    (
        ValidatedThreadClonePermitV1,
        abi::execution_lifecycle_clone::ExecutionCloneMechanismPlanPayloadV1,
    ),
    ExecutionLifecycleSyscallErrorV1,
> {
    if crate::proc::current_pid() != Some(current_pid) || decision.endpoint_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::Permit(plan) =
        abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(
            &decision,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?
    else {
        return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument);
    };
    let wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get(decision.slot_index as usize)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    let offer_event = validate_thread_clone_decision_locked_v1(current_pid, &decision, slot)?;
    let receipt = slot
        .mechanism_receipt
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let offer = slot
        .offer
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let plan_context = exact_endpoint_input_context_v1(
        ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
        current_pid,
        &decision,
        slot.transaction_generation,
        decision.offer_digest,
        receipt.receipt_digest,
    );
    if execution_lifecycle_mechanism_plan_envelope_digest_v1(
        &decision.mechanism_plan,
        &plan_context,
    ) != decision.mechanism_plan.envelope_digest
        || plan.mechanism_receipt_digest != receipt.receipt_digest
        || plan.policy_envelope_digest != offer.policy_envelope.envelope_digest
        || plan.offer_digest != receipt.offer_digest
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    Ok((
        ValidatedThreadClonePermitV1 {
            decision,
            endpoint_event_sequence: offer_event.event_sequence,
        },
        plan,
    ))
}

#[cfg(kagiroi_linux_personality_active)]
fn thread_clone_creator_fail_stop_v1() -> ! {
    lifecycle_wire_fail_stop_v1()
}

#[cfg(kagiroi_linux_personality_active)]
/// The Kernel-internal creator's single step for a built clone child: install
/// the validated permit, consume its creator Permit event, commit the child's
/// admission with its actual address, run `publish` (the prepared TID store
/// and runnable publication), then consume the creator's admitted event and
/// ACK, all under one wire/core lock. A failure before the permit commit
/// leaves the lifecycle unchanged; after it only invariant violations remain,
/// and they stop fail-closed. Returns the admitted receipt for the endpoint.
#[cfg(target_arch = "aarch64")]
pub(crate) fn commit_thread_clone_permit_v1<R>(
    validated: ValidatedThreadClonePermitV1,
    child: super::execution_lifecycle::ExecutionLifecycleCloneChildAddressV1,
    publish: impl FnOnce(super::execution_lifecycle::ExecutionLifecycleCloneAdmissionV1) -> R,
) -> Result<(R, ExecutionLifecycleAdmittedReceiptV1), ExecutionLifecycleSyscallErrorV1> {
    let decision = validated.decision;
    let slot_index = decision.slot_index as usize;
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    with_production_execution_lifecycle_v1(|core| {
        let permit = {
            let slot = wire
                .get_mut(slot_index)
                .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
            if slot.slot_generation != decision.slot_generation
                || wire_slot_operation_v1(slot)? != ExecutionLifecycleOperationV1::ThreadClone
            {
                return Err(ExecutionLifecycleSyscallErrorV1::Stale);
            }
            let facts = ExecutionLifecyclePermitDecisionFactsV1 {
                lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
                operation: ExecutionLifecycleOperationV1::ThreadClone,
                slot_index,
                creator_pid: decision.creator_pid,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                endpoint_event_sequence: validated.endpoint_event_sequence,
                offer_digest: decision.offer_digest,
                endpoint_event_digest: decision.endpoint_event_digest,
                mechanism_plan: decision.mechanism_plan,
                decision_digest: decision.decision_digest,
                acceptance_eligible: false,
                release_proof: false,
            };
            let claim = core
                .begin_permit_decision(decision.endpoint_pid, facts)
                .map_err(map_core_error)?;
            let (permit, creator_event, digests) =
                build_permit_and_creator_event_v1(claim.projection(), &decision, slot)?;
            let committed = claim.commit(digests).map_err(map_core_error)?;
            if committed.permit_digest != permit.permit_digest {
                thread_clone_creator_fail_stop_v1();
            }
            slot.permit = Some(permit);
            slot.creator_permit_event = Some(creator_event);
            committed
        };
        // From here on the permit is installed: every step is an invariant.
        let creator_pid = permit.creator_pid;
        let binding_generation = permit.binding_generation;
        let permit_claim = core
            .claim_creator_event(creator_pid, binding_generation)
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        let projection = permit_claim.projection();
        let permit_event = wire[slot_index]
            .creator_permit_event
            .unwrap_or_else(|| thread_clone_creator_fail_stop_v1());
        if projection.slot_index != slot_index
            || projection.event_kind != ExecutionLifecycleEventKindV1::Permit
            || !creator_projection_matches_event_v1(projection, &permit_event)
        {
            thread_clone_creator_fail_stop_v1();
        }
        permit_claim
            .complete()
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());

        let commit_claim = core
            .begin_commit(creator_pid, permit)
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        let mut prospective = commit_claim.digest_projection();
        prospective.commit.target_root = child.root;
        prospective.commit.target_address_space_incarnation = child.address_space_incarnation;
        prospective.commit.target_address_revision = child.address_revision;
        let admission_digests = prepare_admitted_wire_records_locked_v1(&mut wire, prospective)
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        let admission = commit_claim
            .commit_thread_clone(admission_digests, child)
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        let published = publish(admission);

        let admitted_claim = core
            .claim_creator_event(creator_pid, binding_generation)
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        let projection = admitted_claim.projection();
        let slot = &mut wire[slot_index];
        let (Some(admitted_event), Some(ack), Some(receipt)) = (
            slot.creator_admitted_event,
            slot.creator_admitted_ack,
            slot.admitted_receipt,
        ) else {
            thread_clone_creator_fail_stop_v1();
        };
        if projection.event_kind != ExecutionLifecycleEventKindV1::AdmittedReceipt
            || !creator_projection_matches_event_v1(projection, &admitted_event)
        {
            thread_clone_creator_fail_stop_v1();
        }
        admitted_claim
            .complete()
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        core.begin_creator_ack(
            creator_pid,
            ExecutionLifecycleAckProjectionV1 {
                lane: ExecutionLifecycleDeliveryLaneV1::Creator,
                event_kind: ExecutionLifecycleEventKindV1::AdmittedReceipt,
                slot_index,
                creator_pid,
                endpoint_pid: ack.endpoint_pid,
                slot_generation: ack.slot_generation,
                binding_generation: ack.binding_generation,
                delivery_generation: ack.creator_delivery_generation,
                event_digest: ack.creator_event_digest,
                payload_digest: receipt.receipt_digest,
                ack_digest: ack.ack_digest,
                acceptance_eligible: false,
                release_proof: false,
            },
        )
        .and_then(|claim| claim.commit())
        .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        slot.clear();
        Ok((published, receipt))
    })
}

#[cfg(kagiroi_linux_personality_active)]
/// The endpoint's Reject of a ThreadClone offer, published as the shared
/// invalidation. The creator lane is Kernel-internal: its invalidation is
/// consumed when the endpoint ACKs (`acknowledge_thread_clone_invalidation_v1`).
#[cfg(target_arch = "aarch64")]
pub(crate) fn reject_thread_clone_v1(
    current_pid: u32,
    decision: ExecutionLifecycleEndpointDecisionV1,
) -> Result<i32, ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) || decision.endpoint_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::Reject { errno } =
        abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(
            &decision,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?
    else {
        return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument);
    };
    let reason = reason_from_raw_v1(decision.decision_reason)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    let target_disposition = disposition_from_raw_v1(decision.target_disposition)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get_mut(decision.slot_index as usize)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    validate_thread_clone_decision_locked_v1(current_pid, &decision, slot)?;
    let facts = ExecutionLifecycleRejectDecisionFactsV1 {
        operation: ExecutionLifecycleOperationV1::ThreadClone,
        slot_index: decision.slot_index as usize,
        creator_pid: decision.creator_pid,
        target_pid: decision.target_pid,
        endpoint_pid: decision.endpoint_pid,
        slot_generation: decision.slot_generation,
        binding_generation: decision.binding_generation,
        endpoint_delivery_generation: decision.endpoint_delivery_generation,
        offer_digest: decision.offer_digest,
        endpoint_event_digest: decision.endpoint_event_digest,
        reason,
        target_disposition,
        decision_digest: decision.decision_digest,
        acceptance_eligible: false,
        release_proof: false,
    };
    with_production_execution_lifecycle_v1(|core| {
        let claim = core
            .begin_endpoint_rejection(current_pid, facts)
            .map_err(map_core_error)?;
        let projection = claim.projection_without_digests();
        let (invalidation, endpoint_event, endpoint_ack, creator_event, creator_ack, digests) =
            build_invalidation_v1(projection, slot)?;
        let committed = claim.commit(digests).map_err(map_core_error)?;
        slot.invalidation = Some(invalidation);
        slot.endpoint_invalidation_event = Some(endpoint_event);
        slot.endpoint_invalidation_ack = Some(endpoint_ack);
        slot.creator_invalidation_event = Some(creator_event);
        slot.creator_invalidation_ack = Some(creator_ack);
        if core.publish_invalidated_exact(committed).is_err() {
            lifecycle_wire_fail_stop_v1();
        }
        Ok(errno)
    })
}

#[cfg(kagiroi_linux_personality_active)]
/// The endpoint's ACK of a ThreadClone invalidation; the Kernel-internal
/// creator then consumes its own invalidation event and ACK in the same call.
#[cfg(target_arch = "aarch64")]
pub(crate) fn acknowledge_thread_clone_invalidation_v1(
    current_pid: u32,
    decision: ExecutionLifecycleEndpointDecisionV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) || decision.endpoint_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    if abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(
        &decision,
    ) != Ok(abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::InvalidationAck)
    {
        return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument);
    }
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get_mut(decision.slot_index as usize)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    validate_thread_clone_decision_locked_v1(current_pid, &decision, slot)?;
    if slot.endpoint_invalidation_ack != Some(decision) {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let invalidation = slot
        .invalidation
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let endpoint_ack = ExecutionLifecycleAckProjectionV1 {
        lane: ExecutionLifecycleDeliveryLaneV1::Endpoint,
        event_kind: ExecutionLifecycleEventKindV1::Invalidation,
        slot_index: decision.slot_index as usize,
        creator_pid: decision.creator_pid,
        endpoint_pid: decision.endpoint_pid,
        slot_generation: decision.slot_generation,
        binding_generation: decision.binding_generation,
        delivery_generation: decision.endpoint_delivery_generation,
        event_digest: decision.endpoint_event_digest,
        payload_digest: invalidation.invalidation_digest,
        ack_digest: decision.decision_digest,
        acceptance_eligible: false,
        release_proof: false,
    };
    with_production_execution_lifecycle_v1(|core| {
        core.begin_endpoint_invalidation_ack(current_pid, endpoint_ack)
            .map_err(map_core_error)?
            .commit()
            .map_err(map_core_error)?;
        // The endpoint ACK committed: the creator lane, when present, is the
        // Kernel-internal creator and is consumed now as an invariant.
        if let (Some(event), Some(ack)) = (
            slot.creator_invalidation_event,
            slot.creator_invalidation_ack,
        ) {
            let claim = core
                .claim_creator_event(decision.creator_pid, decision.binding_generation)
                .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
            let projection = claim.projection();
            if projection.event_kind != ExecutionLifecycleEventKindV1::Invalidation
                || !creator_projection_matches_event_v1(projection, &event)
            {
                thread_clone_creator_fail_stop_v1();
            }
            claim
                .complete()
                .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
            core.begin_creator_ack(
                decision.creator_pid,
                ExecutionLifecycleAckProjectionV1 {
                    lane: ExecutionLifecycleDeliveryLaneV1::Creator,
                    event_kind: ExecutionLifecycleEventKindV1::Invalidation,
                    slot_index: decision.slot_index as usize,
                    creator_pid: decision.creator_pid,
                    endpoint_pid: ack.endpoint_pid,
                    slot_generation: ack.slot_generation,
                    binding_generation: ack.binding_generation,
                    delivery_generation: ack.creator_delivery_generation,
                    event_digest: ack.creator_event_digest,
                    payload_digest: invalidation.invalidation_digest,
                    ack_digest: ack.ack_digest,
                    acceptance_eligible: false,
                    release_proof: false,
                },
            )
            .and_then(|claim| claim.commit())
            .unwrap_or_else(|_| thread_clone_creator_fail_stop_v1());
        }
        Ok(())
    })?;
    slot.clear();
    Ok(())
}

fn creator_projection_matches_event_v1(
    projection: ExecutionLifecycleDeliveryProjectionV1,
    event: &ExecutionLifecycleCreatorEventV1,
) -> bool {
    projection.lane == ExecutionLifecycleDeliveryLaneV1::Creator
        && event.event_kind == projection.event_kind as u16
        && event.operation == projection.operation as u16
        && event.slot_index as usize == projection.slot_index
        && event.target_pid == projection.target_pid
        && event.endpoint_pid == projection.endpoint_pid
        && event.creator_pid == projection.creator_pid
        && event.slot_generation == projection.slot_generation
        && event.binding_generation == projection.binding_generation
        && event.creator_delivery_generation == projection.delivery_generation
        && event.event_sequence == projection.event_sequence
        && event.event_digest == projection.event_digest
}

pub(crate) fn dequeue_execution_lifecycle_creator_v1<O, P, E>(
    current_pid: u32,
    prepare_output: impl FnOnce() -> Result<O, P>,
    copy_event_exact: impl FnOnce(&O, &ExecutionLifecycleCreatorEventV1) -> Result<(), E>,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    with_production_execution_lifecycle_dequeue_output_v1(
        &PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1,
        || prepare_output().map_err(|_| ExecutionLifecycleSyscallErrorV1::CopyFault),
        |wire, core, output| {
            let Some(binding_generation) = wire.iter().find_map(|slot| {
                slot.offer
                    .as_ref()
                    .filter(|offer| offer.creation_binding.initiator_pid == current_pid)
                    .map(|offer| offer.binding_generation)
            }) else {
                return Err(ExecutionLifecycleSyscallErrorV1::Empty);
            };
            let claim = core
                .claim_creator_event(current_pid, binding_generation)
                .map_err(map_core_error)?;
            let projection = claim.projection();
            let slot = wire
                .get(projection.slot_index)
                .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
            let event = match projection.event_kind {
                ExecutionLifecycleEventKindV1::Permit => slot.creator_permit_event.as_ref(),
                ExecutionLifecycleEventKindV1::AdmittedReceipt => {
                    slot.creator_admitted_event.as_ref()
                }
                ExecutionLifecycleEventKindV1::Invalidation => {
                    slot.creator_invalidation_event.as_ref()
                }
                _ => None,
            }
            .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
            if !creator_projection_matches_event_v1(projection, event) {
                lifecycle_wire_fail_stop_v1();
            }
            copy_event_exact(output, event)
                .map_err(|_| ExecutionLifecycleSyscallErrorV1::CopyFault)?;
            claim.complete().map_err(map_core_error)?;
            Ok(())
        },
    )
}

fn validate_creator_ack_shape_v1(
    ack: &ExecutionLifecycleCreatorAckV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if ack.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || ack.size != EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1
        || ack.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || ack.acceptance_eligible != 0
        || ack.release_proof != 0
        || ack.reserved0 != [0; 6]
        || ack.reserved1 != [0; 128]
        || ack.slot_index as usize >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || !matches!(
            ack.ack_kind,
            value if value == ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16
                || value == ExecutionLifecycleCreatorAckKindV1::Invalidation as u16
        )
        || ack.slot_generation == 0
        || ack.binding_generation == 0
        || ack.creator_delivery_generation == 0
        || ack.endpoint_delivery_generation == 0
        || ack.creator_event_digest.is_zero()
        || ack.ack_digest.is_zero()
    {
        return Err(ExecutionLifecycleSyscallErrorV1::InvalidArgument);
    }
    Ok(())
}

pub(crate) fn acknowledge_execution_lifecycle_creator_v1(
    current_pid: u32,
    ack: ExecutionLifecycleCreatorAckV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    if crate::proc::current_pid() != Some(current_pid) || ack.creator_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    validate_creator_ack_shape_v1(&ack)?;
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get_mut(ack.slot_index as usize)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if slot.slot_generation != ack.slot_generation {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let expected = if ack.ack_kind == ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16 {
        slot.creator_admitted_ack
    } else {
        slot.creator_invalidation_ack
    }
    .ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    if ack != expected {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let payload_digest =
        if ack.ack_kind == ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16 {
            slot.admitted_receipt
                .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?
                .receipt_digest
        } else {
            slot.invalidation
                .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?
                .invalidation_digest
        };
    let event_kind = if ack.ack_kind == ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16 {
        ExecutionLifecycleEventKindV1::AdmittedReceipt
    } else {
        ExecutionLifecycleEventKindV1::Invalidation
    };
    let projection = ExecutionLifecycleAckProjectionV1 {
        lane: ExecutionLifecycleDeliveryLaneV1::Creator,
        event_kind,
        slot_index: ack.slot_index as usize,
        creator_pid: ack.creator_pid,
        endpoint_pid: ack.endpoint_pid,
        slot_generation: ack.slot_generation,
        binding_generation: ack.binding_generation,
        delivery_generation: ack.creator_delivery_generation,
        event_digest: ack.creator_event_digest,
        payload_digest,
        ack_digest: ack.ack_digest,
        acceptance_eligible: false,
        release_proof: false,
    };
    with_production_execution_lifecycle_v1(|core| {
        core.begin_creator_ack(current_pid, projection)
            .map_err(map_core_error)?
            .commit()
            .map_err(map_core_error)
    })?;
    slot.clear();
    Ok(())
}

/// Serialized with the actual ACK630 suffix, not a caller-provided ack digest.
/// IRQ/address/cap authority must already be retained by the outer producer.
#[cfg(target_arch = "aarch64")]
pub(crate) fn publish_initial_activation_with<T, R>(
    current_pid: u32,
    request: &abi::initial_image_activation::RequestV1,
    queue_suffix: impl FnOnce(
        super::execution_lifecycle::InitialPublicationQueueBorrowV1<'_>,
    ) -> Result<T, ExecutionLifecycleCoreErrorV1>,
    finish_while_core_held: impl for<'published> FnOnce(
        T,
        super::execution_lifecycle::InitialPublicationPublishedBorrowV1<'published>,
    ) -> R,
) -> Result<R, (bool, ExecutionLifecycleSyscallErrorV1)> {
    if crate::proc::current_pid() != Some(current_pid) || !request.valid() {
        return Err((false, ExecutionLifecycleSyscallErrorV1::PermissionDenied));
    }
    let Some(_wire) = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.try_lock() else {
        // The only EBUSY with an unclaimed receipt (status 2). Name the site
        // that held the wire at the refusal: diagnostic value only, it never
        // retries or changes the refusal.
        let owner = abi::stop_record::lock_owner::decode(
            PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.owner_word(),
        );
        crate::serial_println!(
            "[EXO][INITIAL_ACTIVATION] busy lock=execution_lifecycle_wire creator={} target={} owner_core={:?} owner_line={:?} owner_file_id=0x{:08x} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            current_pid,
            request.target_pid,
            owner.and_then(|owner| owner.core),
            owner.map(|owner| owner.line),
            owner.map_or(0, |owner| owner.file_low32)
        );
        return Err((false, ExecutionLifecycleSyscallErrorV1::Busy));
    };
    with_production_execution_lifecycle_v1(|core| {
        let identity = core
            .initial_publication_ready_projection(
                current_pid,
                request.target_pid,
                request.transaction_generation,
                request.mirror_generation,
            )
            .map_err(|e| (false, map_core_error(e)))?;
        if identity.target_root != request.target_root
            || identity.target_address_space_incarnation != request.address_space_incarnation
            || identity.target_address_revision != request.address_revision
        {
            return Err((false, ExecutionLifecycleSyscallErrorV1::Stale));
        }
        let claim = core
            .begin_initial_publication(
                current_pid,
                request.target_pid,
                request.transaction_generation,
                request.mirror_generation,
            )
            .map_err(|e| (false, map_core_error(e)))?;
        // The actual queue guard is consumed/dropped while Core and WIRE are
        // still held. Only copied observation data leaves this scope.
        claim
            .publish_with(queue_suffix, finish_while_core_held)
            .map_err(|e| (true, map_core_error(e)))
    })
}

/// Publish the admitted wire records after the typed initial-image composite
/// has reserved every generation but before its infallible final transition.
///
/// The returned digest set is consumed by the retained lifecycle claim inside
/// `InitialImageRunAdmissionReadyV1`; callers cannot publish these records
/// without that non-Copy composite.
#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "admitted wire publication is part of the AArch64 syscall-632 path"
    )
)]
fn prepare_admitted_wire_records_locked_v1(
    wire: &mut [LifecycleWireSlotV1; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    prospective: super::execution_lifecycle::ExecutionLifecycleProspectiveAdmissionProjectionV1,
) -> Result<ExecutionLifecycleAdmissionDigestSetV1, ExecutionLifecycleSyscallErrorV1> {
    let projection = prospective.commit;
    let slot = wire
        .get_mut(projection.permit.slot_index)
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let permit = slot.permit.ok_or(ExecutionLifecycleSyscallErrorV1::Stale)?;
    if permit.permit_digest != projection.permit.permit_digest
        || slot.slot_generation != projection.permit.slot_generation
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let operation = wire_slot_operation_v1(slot)?;
    let endpoint_binding = slot
        .endpoint_binding
        .ok_or(ExecutionLifecycleSyscallErrorV1::Invariant)?;
    let creator_identity = execution_identity_exact_v1(projection.permit.creator_pid)?;
    let identity = DigestIdentityV1 {
        slot_index: u32::try_from(projection.permit.slot_index)
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::Invariant)?,
        target_pid: projection.target_pid,
        creator_pid: projection.permit.creator_pid,
        endpoint_pid: projection.permit.endpoint_pid,
        slot_generation: projection.permit.slot_generation,
        binding_generation: projection.permit.binding_generation,
        endpoint_delivery_generation: projection.permit.endpoint_delivery_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        permit_generation: projection.permit.permit_generation,
        transaction_generation: projection.creation_transaction_generation,
    };
    let mut receipt = ExecutionLifecycleAdmittedReceiptV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
        operation: operation as u16,
        last_complete_transition: ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable
            as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        target_disposition: ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16,
        reason: ExecutionLifecycleReasonV1::None as u16,
        reserved0: [0; 2],
        permit,
        target_root: projection.target_root,
        target_address_revision: projection.target_address_revision,
        admitted_mirror_generation: projection.admitted_mirror_generation,
        receipt_digest: Digest256::zero(),
        target_address_space_incarnation: projection.target_address_space_incarnation,
        reserved1: [0; 48],
    };
    let receipt_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::AdmittedReceipt,
        projection.permit.creator_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        identity,
        permit.permit_digest,
        permit.offer_digest,
    );
    receipt.receipt_digest =
        execution_lifecycle_admitted_receipt_digest_v1(&receipt, &receipt_context);
    let mut body = [0u8; 384];
    body[..256].copy_from_slice(&encode_execution_lifecycle_admitted_receipt_v1(&receipt));
    let mut event = ExecutionLifecycleCreatorEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::AdmittedReceipt as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        endpoint_pid: projection.permit.endpoint_pid,
        creator_pid: projection.permit.creator_pid,
        slot_generation: projection.permit.slot_generation,
        binding_generation: projection.permit.binding_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        event_sequence: prospective.creator_event_sequence,
        payload_len: 256,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body,
    };
    let event_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::CreatorEvent,
        projection.permit.creator_pid,
        Some(creator_identity),
        Some(endpoint_binding),
        identity,
        receipt.receipt_digest,
        endpoint_binding.binding_digest,
    );
    event.event_digest = execution_lifecycle_creator_event_digest_v1(&event, &event_context);
    let mut ack = ExecutionLifecycleCreatorAckV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1,
        ack_kind: ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt as u16,
        operation: operation as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: identity.slot_index,
        target_pid: projection.target_pid,
        creator_pid: projection.permit.creator_pid,
        endpoint_pid: projection.permit.endpoint_pid,
        slot_generation: projection.permit.slot_generation,
        binding_generation: projection.permit.binding_generation,
        creator_delivery_generation: prospective.creator_delivery_generation,
        endpoint_delivery_generation: projection.permit.endpoint_delivery_generation,
        creator_event_digest: event.event_digest,
        ack_digest: Digest256::zero(),
        reserved1: [0; 128],
    };
    let ack_context = digest_context_for_operation_v1(
        operation,
        ExecutionLifecycleDigestLaneV1::Creator,
        ExecutionLifecycleDigestRecordKindV1::CreatorAck,
        projection.permit.creator_pid,
        None,
        None,
        identity,
        event.event_digest,
        receipt.receipt_digest,
    );
    ack.ack_digest = execution_lifecycle_creator_ack_digest_v1(&ack, &ack_context);
    slot.admitted_receipt = Some(receipt);
    slot.creator_admitted_event = Some(event);
    slot.creator_admitted_ack = Some(ack);
    Ok(ExecutionLifecycleAdmissionDigestSetV1 {
        admitted_receipt_digest: receipt.receipt_digest,
        creator_event_digest: event.event_digest,
        creator_ack_digest: ack.ack_digest,
    })
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn validate_endpoint_bound_initial_image_precommit_v1(
    current_pid: u32,
    target_pid: u32,
    target_root: u64,
    selector: ExecutionLifecyclePermitSelectorV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    abi::execution_lifecycle::validate_execution_lifecycle_permit_selector_v1(&selector)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if crate::proc::current_pid() != Some(current_pid)
        || selector.creator_pid != current_pid
        || selector.target_pid != target_pid
    {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let binding =
        crate::proc::initial_image::dynamic_prepared_initial_image_binding_by_creator_exact_v1(
            target_pid,
            current_pid,
        )
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::Stale)?;
    if binding.target_root != target_root
        || binding.transaction_generation == 0
        || binding.target_pid != selector.target_pid
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get(usize::from(selector.slot_index))
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if slot.permit != Some(selector)
        || slot.slot_generation != selector.slot_generation
        || slot.transaction_generation != binding.transaction_generation
        || !slot
            .offer
            .is_some_and(|offer| offer.creation_binding == binding)
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    Ok(())
}

/// Consume the exact creator-visible permit together with the retained
/// initial-image owner and Proc commit suffix. The wire cache and lifecycle
/// core remain locked in the canonical wire -> core order until the admitted
/// receipt/event/ACK digests have been reserved and the final publish has
/// completed.
#[cfg(target_arch = "aarch64")]
pub(crate) fn commit_endpoint_bound_initial_image_v1(
    current_pid: u32,
    selector: ExecutionLifecyclePermitSelectorV1,
    committed: crate::proc::initial_image::InitialImageCommittedOwnerV1,
    proc_suffix: crate::proc::InitialImageProcCommitSuffixV1,
) -> Result<(), ExecutionLifecycleSyscallErrorV1> {
    abi::execution_lifecycle::validate_execution_lifecycle_permit_selector_v1(&selector)
        .map_err(|_| ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if selector.creator_pid != current_pid {
        return Err(ExecutionLifecycleSyscallErrorV1::PermissionDenied);
    }
    let permit = super::execution_lifecycle::ExecutionLifecyclePermitProjectionV1 {
        operation: ExecutionLifecycleOperationV1::InitialProcess,
        slot_index: usize::from(selector.slot_index),
        creator_pid: selector.creator_pid,
        target_pid: selector.target_pid,
        endpoint_pid: selector.endpoint_pid,
        slot_generation: selector.slot_generation,
        binding_generation: selector.binding_generation,
        endpoint_delivery_generation: selector.endpoint_delivery_generation,
        permit_generation: selector.permit_generation,
        creator_delivery_generation: selector.creator_delivery_generation,
        offer_digest: selector.offer_digest,
        permit_digest: selector.permit_digest,
        acceptance_eligible: false,
        release_proof: false,
    };
    let mut wire = PRODUCTION_EXECUTION_LIFECYCLE_WIRE_V1.lock();
    let slot = wire
        .get(permit.slot_index)
        .ok_or(ExecutionLifecycleSyscallErrorV1::InvalidArgument)?;
    if slot.permit != Some(selector)
        || slot.slot_generation != selector.slot_generation
        || slot.transaction_generation == 0
    {
        return Err(ExecutionLifecycleSyscallErrorV1::Stale);
    }
    let published = with_production_execution_lifecycle_v1(|core| {
        let claim = core
            .begin_commit(current_pid, permit)
            .map_err(map_core_error)?;
        let dynamic = committed
            .into_dynamic_typed()
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::PermissionDenied)?;
        let ready = dynamic
            .prepare_run_admission(proc_suffix, claim)
            .map_err(|_| ExecutionLifecycleSyscallErrorV1::Busy)?;
        let prospective = ready.digest_projection();
        let digests = prepare_admitted_wire_records_locked_v1(&mut wire, prospective)?;
        let admitted = ready.publish_infallible(digests);
        if admitted.permit != permit
            || admitted.admitted_receipt_digest != digests.admitted_receipt_digest
            || admitted.acceptance_eligible
            || admitted.release_proof
        {
            lifecycle_wire_fail_stop_v1();
        }
        Ok(())
    });
    // The creator is the caller itself. Its next registered wait must return
    // for the admitted event it will dequeue after this commit, so the bit is
    // set once the wire and core locks are released (a running caller is
    // signalled, not enqueued).
    let notification =
        PublishedLifecycleCreatorEventNotificationV1::after_publish(&published, current_pid);
    drop(wire);
    notification.notify();
    published
}

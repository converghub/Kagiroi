//! Fixed execution-lifecycle wire vocabulary activated by ABI minor `0x0012`.
//!
//! The records in this module are copyable correlation data, never transition
//! authority. Authority remains in the matching non-Copy Kernel owner and
//! exact generation-bound mailbox claim.

use crate::capability::CapToken;
use crate::execution_creation::ExecutionCreationBindingV1;
use crate::proc::EnvAbortCapabilityV1;
use crate::proof::{Correlation128, Digest256};

pub const EXECUTION_LIFECYCLE_ABI_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1: u16 = 1;
pub const EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_VERSION_V2: u16 = 2;
pub const EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_VERSION_V1: u16 = 1;
pub const EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1: u16 = 1;
pub const EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1: u16 = 2;

pub const EXECUTION_LIFECYCLE_WAITSET_BIT_V1: u64 = crate::waitset::WAITSET_EXECUTION_LIFECYCLE;
pub const EXECUTION_LIFECYCLE_WAIT_OBJECT_CLASS_V1: u16 =
    crate::waitset::WaitObjectClassV1::ExecutionLifecycle as u16;
pub const EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1: usize = 64;
pub const EXECUTION_LIFECYCLE_PER_PID_MIRROR_CAPACITY_V1: usize = 4096;
pub const EXECUTION_LIFECYCLE_DIRECTORY_CAPACITY_V1: usize = 1;
pub const EXECUTION_LIFECYCLE_CORE_MAX_BYTES_V1: usize = 4 * 1024 * 1024;
pub const EXECUTION_LIFECYCLE_SYSCALL_SCRATCH_MAX_BYTES_V1: usize = 2 * 1024;

pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1: u16 = 256;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1: u16 = 192;

pub const EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1: u16 = 0x0101;
pub const EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1: u16 = 0x0102;
pub const EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1: u16 = 0x0201;
pub const EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1: u16 = 0x0202;

pub const EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1: u16 = 512;
pub const EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1: usize = 432;
pub const EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1: u16 = 128;
pub const EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1: u16 = 192;
pub const EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1: u16 = 40;
pub const EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1: u16 = 72;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1: u16 = 88;
pub const EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1: u16 = 704;
pub const EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1: u16 = 192;
pub const EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1: u16 = 1024;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1: u16 = 768;
pub const EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1: u16 = 128;
pub const EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2: u16 = 192;
pub const EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1: u16 = 64;
pub const EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1: u16 = 256;
pub const EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1: u16 = 256;
pub const EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1: u16 = 512;
pub const EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1: u16 = 256;

pub const EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1: u16 = 1 << 0;
pub const EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1: u16 = 1 << 1;
pub const EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1: u16 = 1;

const _: [(); 64] = [(); EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1];
const _: [(); crate::proc::PID_SLOT_COUNT_V1] =
    [(); EXECUTION_LIFECYCLE_PER_PID_MIRROR_CAPACITY_V1];
const _: [(); 1] = [(); EXECUTION_LIFECYCLE_DIRECTORY_CAPACITY_V1];
const _: [(); 4_194_304] = [(); EXECUTION_LIFECYCLE_CORE_MAX_BYTES_V1];
const _: [(); 2_048] = [(); EXECUTION_LIFECYCLE_SYSCALL_SCRATCH_MAX_BYTES_V1];
const _: [(); 432] = [(); EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleOperationV1 {
    #[default]
    Invalid = 0,
    InitialProcess = 1,
    ThreadClone = 2,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleEventKindV1 {
    #[default]
    Invalid = 0,
    Offer = 1,
    Permit = 2,
    AdmittedReceipt = 3,
    Invalidation = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleDecisionKindV1 {
    #[default]
    Invalid = 0,
    Permit = 1,
    Reject = 2,
    InvalidationAck = 3,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleCreatorAckKindV1 {
    #[default]
    Invalid = 0,
    AdmittedReceipt = 1,
    Invalidation = 2,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleReasonV1 {
    #[default]
    None = 0,
    PolicyRejected = 1,
    EndpointLost = 2,
    CreatorLost = 3,
    TargetTeardown = 4,
    IdentityDrift = 5,
    ReorderedTransition = 6,
    DuplicateOrReplay = 7,
    WrongDigest = 8,
    OwnerCustodyLost = 9,
    CopyFault = 10,
    CapacityExhausted = 11,
    MappingCustodyLost = 12,
    RegistryConflict = 13,
    MechanismRejected = 14,
    TargetQuarantined = 15,
    EndpointGenerationRetired = 16,
    CreatorGenerationRetired = 17,
    OutcomeUnknown = 18,
    PayloadInvalid = 19,
    UnsupportedOperation = 20,
    SequenceExhausted = 21,
    ResourcePublicationFailed = 22,
    TargetAbsent = 23,
    CommitRejected = 24,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleTargetDispositionV1 {
    #[default]
    Invalid = 0,
    ClosedPresent = 1,
    TargetAbsent = 2,
    OutcomeUnknown = 3,
    AdmittedPresent = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleLastTransitionV1 {
    #[default]
    Invalid = 0,
    OfferReserved = 1,
    OfferAvailable = 2,
    OfferDelivered = 3,
    PolicyDecisionApplied = 4,
    PermitAvailable = 5,
    PermitDelivered = 6,
    CommitConsumed = 7,
    AdmittedReceiptAvailable = 8,
    AdmittedReceiptDelivered = 9,
    CreatorAcked = 10,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionLifecycleObservedClosedPhaseV1 {
    #[default]
    Invalid = 0,
    PreparedClosed = 2,
    CommittingClosed = 3,
    CommittedDormant = 4,
    ThreadParentCapturedClosed = 0x0101,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionLifecycleDigestLaneV1 {
    Binding = 1,
    Creator = 2,
    Endpoint = 3,
    SharedInvalidation = 4,
    DirectoryHandoff = 5,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionLifecycleDigestRecordKindV1 {
    EndpointBinding = 1,
    PolicyEnvelope = 2,
    Offer = 3,
    MechanismReceipt = 4,
    EndpointEvent = 5,
    MechanismPlanEnvelope = 6,
    EndpointDecision = 7,
    PermitSelector = 8,
    AdmittedReceipt = 9,
    Invalidation = 10,
    CreatorEvent = 11,
    CreatorAck = 12,
    EndpointDescriptorHandoff = 13,
    EndpointDescriptorHandoffAck = 14,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecyclePolicyEnvelopeV1 {
    pub version: u16,
    pub size: u16,
    pub schema: u16,
    pub operation: u16,
    pub payload_len: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 4],
    pub payload: [u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
    pub envelope_digest: Digest256,
    pub reserved1: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleMechanismPlanEnvelopeV1 {
    pub version: u16,
    pub size: u16,
    pub schema: u16,
    pub operation: u16,
    pub payload_len: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 4],
    pub payload: [u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
    pub envelope_digest: Digest256,
    pub reserved1: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleInitialProcessPolicyPayloadV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub leader_pid: u32,
    pub parent_pid: u32,
    pub process_group: u32,
    pub reserved0: u32,
    pub execution_root: u64,
    pub execution_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub reserved1: [u8; 80],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleInitialProcessMechanismPlanPayloadV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub target_pid: u32,
    pub run_admission_mode: u16,
    pub resource_operation_count: u16,
    pub target_root: u64,
    pub execution_address_space_incarnation: u64,
    pub target_address_revision: u64,
    pub registry_generation: u64,
    pub topology_sequence: u64,
    pub transaction_generation: u64,
    pub endpoint_binding_generation: u64,
    pub mechanism_receipt_digest: Digest256,
    pub policy_envelope_digest: Digest256,
    pub offer_digest: Digest256,
    pub reserved0: [u8; 24],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleEndpointBindRequestV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub endpoint_role_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleEndpointBindResultV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub endpoint_pid: u32,
    pub object_kind: u16,
    pub reserved1: [u8; 2],
    pub binding_generation: u64,
    pub token: CapToken,
    pub binding_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleEndpointDescriptorV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub endpoint_pid: u32,
    pub object_kind: u16,
    pub reserved1: [u8; 2],
    pub binding_generation: u64,
    pub endpoint_role_digest: Digest256,
    pub binding_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleEndpointDescriptorHandoffV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub request_sender_pid: u32,
    pub directory_owner_pid: u32,
    pub handoff_generation: u64,
    pub directory_generation: u64,
    pub descriptor: ExecutionLifecycleEndpointDescriptorV1,
    pub handoff_digest: Digest256,
    pub reserved1: [u8; 104],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleEndpointDescriptorHandoffAckV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub request_sender_pid: u32,
    pub directory_owner_pid: u32,
    pub handoff_generation: u64,
    pub directory_generation: u64,
    pub handoff_digest: Digest256,
    pub binding_digest: Digest256,
    pub ack_digest: Digest256,
    pub reserved1: [u8; 64],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleOfferSubmitV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub policy_schema: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub operation_sequence: u64,
    pub correlation_nonce: Correlation128,
    pub endpoint_pid: u32,
    pub reserved1: u32,
    pub binding_generation: u64,
    pub endpoint_role_digest: Digest256,
    pub creation_binding: ExecutionCreationBindingV1,
    pub policy_envelope: ExecutionLifecyclePolicyEnvelopeV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleMechanismReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub observed_closed_phase: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub slot_index: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub creator_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub transaction_generation: u64,
    pub target_root: u64,
    pub target_address_revision: u64,
    pub offer_digest: Digest256,
    pub endpoint_binding_digest: Digest256,
    pub receipt_digest: Digest256,
    pub target_address_space_incarnation: u64,
    pub reserved1: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleEndpointEventV1 {
    pub version: u16,
    pub size: u16,
    pub event_kind: u16,
    pub operation: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub slot_index: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub creator_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub event_sequence: u64,
    pub payload_len: u32,
    pub reserved1: u32,
    pub event_digest: Digest256,
    pub reserved2: [u8; 24],
    pub body: [u8; 896],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleEndpointDecisionV1 {
    pub version: u16,
    pub size: u16,
    pub decision_kind: u16,
    pub operation: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub slot_index: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub creator_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub registry_generation: u64,
    pub topology_sequence: u64,
    pub decision_reason: u16,
    pub target_disposition: u16,
    pub reserved1: u32,
    pub offer_digest: Digest256,
    pub endpoint_event_digest: Digest256,
    pub mechanism_plan_or_invalidation_digest: Digest256,
    pub decision_digest: Digest256,
    pub reserved2: [u8; 48],
    pub mechanism_plan: ExecutionLifecycleMechanismPlanEnvelopeV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecyclePermitSelectorV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub slot_index: u16,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub permit_generation: u64,
    pub creator_delivery_generation: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionInitialImageCommitRequestV2 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 2],
    pub abort_capability: EnvAbortCapabilityV1,
    pub permit: ExecutionLifecyclePermitSelectorV1,
    pub reserved1: [u8; 16],
}

/// Fixed tagged wire for bootstrap and dynamic LocalDirect initial-image
/// admission.
///
/// The copied bytes are never authority without the exact retained AArch64
/// Kernel owner selected by `kind` and `admission_generation`. x86_64 has no
/// dynamic initial-image creation domain and rejects syscall 632 with ENOSYS.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLocalInitialImageCommitRequestV1 {
    pub version: u16,
    pub size: u16,
    pub kind: u16,
    pub reserved0: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved1: [u8; 6],
    pub abort_capability: EnvAbortCapabilityV1,
    pub admission_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionInitialImageCommitValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    NonZeroProofOrReserved,
    InvalidAbortCapability,
    InvalidPermit,
    InvalidKind,
    InvalidAdmissionGeneration,
}

pub fn validate_execution_lifecycle_permit_selector_v1(
    permit: &ExecutionLifecyclePermitSelectorV1,
) -> Result<(), ExecutionInitialImageCommitValidationErrorV1> {
    if permit.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::UnsupportedVersion);
    }
    if permit.size != EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidSize);
    }
    if permit.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || permit.acceptance_eligible != 0
        || permit.release_proof != 0
        || permit.reserved0 != [0; 2]
    {
        return Err(ExecutionInitialImageCommitValidationErrorV1::NonZeroProofOrReserved);
    }
    if usize::from(permit.slot_index) >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || !crate::proc::exact_pid_identity_is_valid_v1(permit.creator_pid)
        || !crate::proc::is_dynamic_pid_v1(permit.target_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(permit.endpoint_pid)
        || permit.creator_pid == permit.target_pid
        || permit.endpoint_pid == permit.target_pid
        || permit.slot_generation == 0
        || permit.binding_generation == 0
        || permit.endpoint_delivery_generation == 0
        || permit.permit_generation == 0
        || permit.creator_delivery_generation == 0
        || permit.offer_digest.is_zero()
        || permit.permit_digest.is_zero()
    {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidPermit);
    }
    Ok(())
}

pub fn validate_execution_initial_image_commit_request_v2(
    request: &ExecutionInitialImageCommitRequestV2,
) -> Result<(), ExecutionInitialImageCommitValidationErrorV1> {
    if request.version != EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_VERSION_V2 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::UnsupportedVersion);
    }
    if request.size != EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidSize);
    }
    if request.acceptance_eligible != 0
        || request.release_proof != 0
        || request.reserved0 != [0; 2]
        || request.reserved1 != [0; 16]
    {
        return Err(ExecutionInitialImageCommitValidationErrorV1::NonZeroProofOrReserved);
    }
    crate::proc::validate_env_abort_capability_v1(&request.abort_capability)
        .map_err(|_| ExecutionInitialImageCommitValidationErrorV1::InvalidAbortCapability)?;
    validate_execution_lifecycle_permit_selector_v1(&request.permit)?;
    if request.abort_capability.creator_pid != request.permit.creator_pid
        || request.abort_capability.target_pid != request.permit.target_pid
    {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidPermit);
    }
    Ok(())
}

pub fn validate_execution_local_initial_image_commit_request_v1(
    request: &ExecutionLocalInitialImageCommitRequestV1,
) -> Result<(), ExecutionInitialImageCommitValidationErrorV1> {
    if request.version != EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_VERSION_V1 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::UnsupportedVersion);
    }
    if request.size != EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidSize);
    }
    if request.acceptance_eligible != 0
        || request.release_proof != 0
        || request.reserved0 != 0
        || request.reserved1 != [0; 6]
    {
        return Err(ExecutionInitialImageCommitValidationErrorV1::NonZeroProofOrReserved);
    }
    if !matches!(
        request.kind,
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1
            | EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1
    ) {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidKind);
    }
    crate::proc::validate_env_abort_capability_v1(&request.abort_capability)
        .map_err(|_| ExecutionInitialImageCommitValidationErrorV1::InvalidAbortCapability)?;
    if request.admission_generation == 0 {
        return Err(ExecutionInitialImageCommitValidationErrorV1::InvalidAdmissionGeneration);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionLifecycleWireValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    UnsupportedOperation,
    NonZeroProofOrReserved,
    InvalidIdentity,
    InvalidGeneration,
    InvalidDigest,
    InvalidEnvelope,
    InvalidDecision,
    InvalidReason,
    InvalidDisposition,
    InvalidAck,
}

pub(crate) fn mechanism_plan_is_zero_v1(plan: &ExecutionLifecycleMechanismPlanEnvelopeV1) -> bool {
    plan.version == 0
        && plan.size == 0
        && plan.schema == 0
        && plan.operation == 0
        && plan.payload_len == 0
        && plan.acceptance_eligible == 0
        && plan.release_proof == 0
        && plan.reserved0 == [0; 4]
        && plan.payload.iter().all(|byte| *byte == 0)
        && plan.envelope_digest.is_zero()
        && plan.reserved1 == [0; 32]
}

pub fn validate_execution_lifecycle_initial_process_policy_envelope_v1(
    envelope: &ExecutionLifecyclePolicyEnvelopeV1,
) -> Result<(), ExecutionLifecycleWireValidationErrorV1> {
    if envelope.version != EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedVersion);
    }
    if envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidSize);
    }
    if envelope.schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1
        || envelope.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || envelope.payload_len != EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidEnvelope);
    }
    if envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.reserved1 != [0; 32]
        || envelope.payload
            [usize::from(EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1)..]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::NonZeroProofOrReserved);
    }
    if envelope.envelope_digest.is_zero() {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDigest);
    }
    Ok(())
}

pub fn validate_execution_lifecycle_offer_submit_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
) -> Result<(), ExecutionLifecycleWireValidationErrorV1> {
    if offer.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedVersion);
    }
    if offer.size != EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidSize);
    }
    if offer.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || offer.policy_schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedOperation);
    }
    if offer.acceptance_eligible != 0
        || offer.release_proof != 0
        || offer.reserved0 != [0; 6]
        || offer.reserved1 != 0
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::NonZeroProofOrReserved);
    }
    if offer.operation_sequence == 0
        || offer.correlation_nonce.is_zero()
        || !crate::proc::exact_pid_identity_is_valid_v1(offer.endpoint_pid)
        || offer.binding_generation == 0
        || offer.endpoint_role_digest.is_zero()
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidGeneration);
    }
    crate::execution_creation::validate_execution_creation_binding_v1(&offer.creation_binding)
        .map_err(|_| ExecutionLifecycleWireValidationErrorV1::InvalidIdentity)?;
    if offer.creation_binding.flags
        != crate::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
        || offer.creation_binding.target_pid == offer.endpoint_pid
        || offer.creation_binding.initiator_pid == offer.endpoint_pid
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidIdentity);
    }
    validate_execution_lifecycle_initial_process_policy_envelope_v1(&offer.policy_envelope)?;
    Ok(())
}

pub fn validate_execution_lifecycle_initial_process_mechanism_plan_v1(
    envelope: &ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> Result<(), ExecutionLifecycleWireValidationErrorV1> {
    if envelope.version != EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedVersion);
    }
    if envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidSize);
    }
    if envelope.schema != EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1
        || envelope.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || envelope.payload_len
            != EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidEnvelope);
    }
    if envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.reserved1 != [0; 32]
        || envelope.payload
            [usize::from(EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1)..]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::NonZeroProofOrReserved);
    }
    if envelope.envelope_digest.is_zero() {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDigest);
    }
    Ok(())
}

pub(crate) const fn linux_reject_reason_is_allowed_v1(reason: u16) -> bool {
    matches!(
        reason,
        value if value == ExecutionLifecycleReasonV1::PolicyRejected as u16
            || value == ExecutionLifecycleReasonV1::RegistryConflict as u16
            || value == ExecutionLifecycleReasonV1::MechanismRejected as u16
            || value == ExecutionLifecycleReasonV1::TargetQuarantined as u16
            || value == ExecutionLifecycleReasonV1::PayloadInvalid as u16
            || value == ExecutionLifecycleReasonV1::TargetAbsent as u16
    )
}

pub(crate) const fn reject_reason_disposition_matches_v1(reason: u16, disposition: u16) -> bool {
    if reason == ExecutionLifecycleReasonV1::TargetAbsent as u16 {
        disposition == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
    } else if reason == ExecutionLifecycleReasonV1::TargetQuarantined as u16 {
        disposition == ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16
    } else {
        disposition == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
    }
}

pub fn validate_execution_lifecycle_endpoint_decision_v1(
    decision: &ExecutionLifecycleEndpointDecisionV1,
) -> Result<(), ExecutionLifecycleWireValidationErrorV1> {
    if decision.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedVersion);
    }
    if decision.size != EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1 {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidSize);
    }
    if decision.operation != ExecutionLifecycleOperationV1::InitialProcess as u16 {
        return Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedOperation);
    }
    if decision.acceptance_eligible != 0
        || decision.release_proof != 0
        || decision.reserved0 != [0; 6]
        || decision.reserved1 != 0
        || decision.reserved2 != [0; 48]
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::NonZeroProofOrReserved);
    }
    if decision.slot_index as usize >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || !crate::proc::is_dynamic_pid_v1(decision.target_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(decision.endpoint_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(decision.creator_pid)
        || decision.target_pid == decision.endpoint_pid
        || decision.target_pid == decision.creator_pid
        || decision.endpoint_pid == decision.creator_pid
        || decision.slot_generation == 0
        || decision.binding_generation == 0
        || decision.endpoint_delivery_generation == 0
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidIdentity);
    }
    if decision.offer_digest.is_zero()
        || decision.endpoint_event_digest.is_zero()
        || decision.decision_digest.is_zero()
    {
        return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDigest);
    }
    match decision.decision_kind {
        value if value == ExecutionLifecycleDecisionKindV1::Permit as u16 => {
            if decision.decision_reason != ExecutionLifecycleReasonV1::None as u16
                || decision.target_disposition
                    != ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
                || decision.registry_generation == 0
                || decision.topology_sequence == 0
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDecision);
            }
            validate_execution_lifecycle_initial_process_mechanism_plan_v1(
                &decision.mechanism_plan,
            )?;
            if decision.mechanism_plan_or_invalidation_digest
                != decision.mechanism_plan.envelope_digest
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDigest);
            }
        }
        value if value == ExecutionLifecycleDecisionKindV1::Reject as u16 => {
            if !linux_reject_reason_is_allowed_v1(decision.decision_reason) {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidReason);
            }
            if !reject_reason_disposition_matches_v1(
                decision.decision_reason,
                decision.target_disposition,
            ) {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDisposition);
            }
            let pre_registry = decision.registry_generation == 0 && decision.topology_sequence == 0;
            let pending_registry =
                decision.registry_generation != 0 && decision.topology_sequence != 0;
            if !pre_registry && !pending_registry {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidGeneration);
            }
            if pre_registry
                && !matches!(
                    decision.decision_reason,
                    value if value == ExecutionLifecycleReasonV1::PayloadInvalid as u16
                        || value == ExecutionLifecycleReasonV1::TargetAbsent as u16
                )
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidReason);
            }
            if !decision.mechanism_plan_or_invalidation_digest.is_zero()
                || !mechanism_plan_is_zero_v1(&decision.mechanism_plan)
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidEnvelope);
            }
        }
        value if value == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16 => {
            if decision.decision_reason == ExecutionLifecycleReasonV1::None as u16
                || !matches!(
                    decision.target_disposition,
                    value if value
                        == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
                        || value == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
                        || value == ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16
                )
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDecision);
            }
            if decision.mechanism_plan_or_invalidation_digest.is_zero()
                || !mechanism_plan_is_zero_v1(&decision.mechanism_plan)
            {
                return Err(ExecutionLifecycleWireValidationErrorV1::InvalidEnvelope);
            }
        }
        _ => return Err(ExecutionLifecycleWireValidationErrorV1::InvalidDecision),
    }
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleAdmittedReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub last_complete_transition: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub target_disposition: u16,
    pub reason: u16,
    pub reserved0: [u8; 2],
    pub permit: ExecutionLifecyclePermitSelectorV1,
    pub target_root: u64,
    pub target_address_revision: u64,
    pub admitted_mirror_generation: u64,
    pub receipt_digest: Digest256,
    pub target_address_space_incarnation: u64,
    pub reserved1: [u8; 48],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleInvalidationV1 {
    pub version: u16,
    pub size: u16,
    pub event_kind: u16,
    pub last_complete_transition: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub target_disposition: u16,
    pub reason: u16,
    pub audience_mask: u16,
    pub slot_index: u32,
    pub target_pid: u32,
    pub creator_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub creator_delivery_generation: u64,
    pub invalidation_generation: u64,
    pub target_root: u64,
    pub target_address_revision: u64,
    pub offer_digest: Digest256,
    pub permit_digest: Digest256,
    pub invalidation_digest: Digest256,
    pub target_address_space_incarnation: u64,
    pub reserved0: [u8; 64],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleCreatorEventV1 {
    pub version: u16,
    pub size: u16,
    pub event_kind: u16,
    pub operation: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub slot_index: u32,
    pub target_pid: u32,
    pub endpoint_pid: u32,
    pub creator_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub creator_delivery_generation: u64,
    pub event_sequence: u64,
    pub payload_len: u32,
    pub reserved1: u32,
    pub event_digest: Digest256,
    pub reserved2: [u8; 24],
    pub body: [u8; 384],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLifecycleCreatorAckV1 {
    pub version: u16,
    pub size: u16,
    pub ack_kind: u16,
    pub operation: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub slot_index: u32,
    pub target_pid: u32,
    pub creator_pid: u32,
    pub endpoint_pid: u32,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub creator_delivery_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub creator_event_digest: Digest256,
    pub ack_digest: Digest256,
    pub reserved1: [u8; 128],
}

pub const EXECUTION_LIFECYCLE_DIGEST_FRAME_MAGIC_V1: [u8; 4] = *b"ELD1";
pub const EXECUTION_LIFECYCLE_DIGEST_FRAMING_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_DIGEST_CONTEXT_SIZE_V1: u32 = 192;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleDigestFrameHeaderV1 {
    pub magic: [u8; 4],
    pub framing_version: u16,
    pub domain_len: u16,
    pub record_len: u32,
    pub context_len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleDigestContextV1 {
    pub abi_version: u16,
    pub lane: u16,
    pub record_kind: u16,
    pub operation: u16,
    pub slot_index: u32,
    pub current_pid: u32,
    pub target_pid: u32,
    pub creator_pid: u32,
    pub endpoint_pid: u32,
    pub resource_id: u32,
    pub current_root: u64,
    pub current_address_revision: u64,
    pub current_address_space_incarnation: u64,
    pub slot_generation: u64,
    pub binding_generation: u64,
    pub endpoint_delivery_generation: u64,
    pub creator_delivery_generation: u64,
    pub permit_generation: u64,
    pub transaction_generation: u64,
    pub resource_authority_generation: u64,
    pub resource_incarnation: u64,
    pub outer_digest: Digest256,
    pub secondary_outer_digest: Digest256,
    pub reserved0: [u8; 8],
}

macro_rules! freeze_size_align {
    ($ty:ty, $size:expr, $align:expr) => {
        const _: [(); $size] = [(); core::mem::size_of::<$ty>()];
        const _: [(); $align] = [(); core::mem::align_of::<$ty>()];
    };
}

macro_rules! freeze_offset {
    ($ty:ty, $field:ident, $offset:expr) => {
        const _: [(); $offset] = [(); core::mem::offset_of!($ty, $field)];
    };
}

freeze_size_align!(ExecutionLifecyclePolicyEnvelopeV1, 512, 2);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, payload, 16);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, envelope_digest, 448);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, reserved1, 480);
freeze_size_align!(ExecutionLifecycleMechanismPlanEnvelopeV1, 512, 2);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, payload, 16);
freeze_offset!(
    ExecutionLifecycleMechanismPlanEnvelopeV1,
    envelope_digest,
    448
);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, reserved1, 480);

freeze_size_align!(ExecutionLifecycleInitialProcessPolicyPayloadV1, 128, 8);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    execution_root,
    24
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    execution_address_space_incarnation,
    32
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    target_address_revision,
    40
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    reserved1,
    48
);

freeze_size_align!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    192,
    8
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    run_admission_mode,
    12
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    target_root,
    16
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    mechanism_receipt_digest,
    72
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    policy_envelope_digest,
    104
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    offer_digest,
    136
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    reserved0,
    168
);

freeze_size_align!(ExecutionLifecycleEndpointBindRequestV1, 40, 2);
freeze_offset!(
    ExecutionLifecycleEndpointBindRequestV1,
    endpoint_role_digest,
    8
);
freeze_size_align!(ExecutionLifecycleEndpointBindResultV1, 72, 8);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, endpoint_pid, 8);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, object_kind, 12);
freeze_offset!(
    ExecutionLifecycleEndpointBindResultV1,
    binding_generation,
    16
);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, token, 24);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, binding_digest, 40);
freeze_size_align!(ExecutionLifecycleEndpointDescriptorV1, 88, 8);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, endpoint_pid, 8);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, object_kind, 12);
freeze_offset!(
    ExecutionLifecycleEndpointDescriptorV1,
    binding_generation,
    16
);
freeze_offset!(
    ExecutionLifecycleEndpointDescriptorV1,
    endpoint_role_digest,
    24
);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, binding_digest, 56);

freeze_size_align!(LifecycleEndpointDescriptorHandoffV1, 256, 8);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, request_sender_pid, 8);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, handoff_generation, 16);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, descriptor, 32);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, handoff_digest, 120);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, reserved1, 152);
freeze_size_align!(LifecycleEndpointDescriptorHandoffAckV1, 192, 8);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffAckV1,
    request_sender_pid,
    8
);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffAckV1,
    handoff_generation,
    16
);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, handoff_digest, 32);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, binding_digest, 64);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, ack_digest, 96);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, reserved1, 128);

freeze_size_align!(ExecutionLifecycleOfferSubmitV1, 704, 8);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, operation_sequence, 16);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, correlation_nonce, 24);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, endpoint_pid, 40);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, binding_generation, 48);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, endpoint_role_digest, 56);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, creation_binding, 88);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, policy_envelope, 192);

freeze_size_align!(ExecutionLifecycleMechanismReceiptV1, 192, 8);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, slot_index, 16);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, slot_generation, 32);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, target_root, 64);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, offer_digest, 80);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    endpoint_binding_digest,
    112
);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, receipt_digest, 144);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    target_address_space_incarnation,
    176
);

freeze_size_align!(ExecutionLifecycleEndpointEventV1, 1024, 8);
freeze_offset!(ExecutionLifecycleEndpointEventV1, slot_index, 16);
freeze_offset!(
    ExecutionLifecycleEndpointEventV1,
    endpoint_delivery_generation,
    48
);
freeze_offset!(ExecutionLifecycleEndpointEventV1, payload_len, 64);
freeze_offset!(ExecutionLifecycleEndpointEventV1, event_digest, 72);
freeze_offset!(ExecutionLifecycleEndpointEventV1, body, 128);

freeze_size_align!(ExecutionLifecycleEndpointDecisionV1, 768, 8);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, slot_index, 16);
freeze_offset!(
    ExecutionLifecycleEndpointDecisionV1,
    registry_generation,
    56
);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, decision_reason, 72);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, offer_digest, 80);
freeze_offset!(
    ExecutionLifecycleEndpointDecisionV1,
    endpoint_event_digest,
    112
);
freeze_offset!(
    ExecutionLifecycleEndpointDecisionV1,
    mechanism_plan_or_invalidation_digest,
    144
);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, decision_digest, 176);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, reserved2, 208);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, mechanism_plan, 256);

freeze_size_align!(ExecutionLifecyclePermitSelectorV1, 128, 8);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, creator_pid, 8);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, acceptance_eligible, 20);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, slot_generation, 24);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, offer_digest, 64);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, permit_digest, 96);
freeze_size_align!(ExecutionInitialImageCommitRequestV2, 192, 8);
freeze_offset!(ExecutionInitialImageCommitRequestV2, abort_capability, 8);
freeze_offset!(ExecutionInitialImageCommitRequestV2, permit, 48);
freeze_offset!(ExecutionInitialImageCommitRequestV2, reserved1, 176);
freeze_size_align!(ExecutionLocalInitialImageCommitRequestV1, 64, 8);
freeze_offset!(
    ExecutionLocalInitialImageCommitRequestV1,
    abort_capability,
    16
);
freeze_offset!(
    ExecutionLocalInitialImageCommitRequestV1,
    admission_generation,
    56
);

freeze_size_align!(ExecutionLifecycleAdmittedReceiptV1, 256, 8);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, permit, 16);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, target_root, 144);
freeze_offset!(
    ExecutionLifecycleAdmittedReceiptV1,
    admitted_mirror_generation,
    160
);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, receipt_digest, 168);
freeze_offset!(
    ExecutionLifecycleAdmittedReceiptV1,
    target_address_space_incarnation,
    200
);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, reserved1, 208);

freeze_size_align!(ExecutionLifecycleInvalidationV1, 256, 8);
freeze_offset!(ExecutionLifecycleInvalidationV1, slot_index, 16);
freeze_offset!(ExecutionLifecycleInvalidationV1, slot_generation, 32);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    invalidation_generation,
    64
);
freeze_offset!(ExecutionLifecycleInvalidationV1, target_root, 72);
freeze_offset!(ExecutionLifecycleInvalidationV1, offer_digest, 88);
freeze_offset!(ExecutionLifecycleInvalidationV1, permit_digest, 120);
freeze_offset!(ExecutionLifecycleInvalidationV1, invalidation_digest, 152);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    target_address_space_incarnation,
    184
);
freeze_offset!(ExecutionLifecycleInvalidationV1, reserved0, 192);

freeze_size_align!(ExecutionLifecycleCreatorEventV1, 512, 8);
freeze_offset!(ExecutionLifecycleCreatorEventV1, slot_index, 16);
freeze_offset!(
    ExecutionLifecycleCreatorEventV1,
    creator_delivery_generation,
    48
);
freeze_offset!(ExecutionLifecycleCreatorEventV1, payload_len, 64);
freeze_offset!(ExecutionLifecycleCreatorEventV1, event_digest, 72);
freeze_offset!(ExecutionLifecycleCreatorEventV1, body, 128);
freeze_size_align!(ExecutionLifecycleCreatorAckV1, 256, 8);
freeze_offset!(ExecutionLifecycleCreatorAckV1, slot_index, 16);
freeze_offset!(
    ExecutionLifecycleCreatorAckV1,
    creator_delivery_generation,
    48
);
freeze_offset!(ExecutionLifecycleCreatorAckV1, creator_event_digest, 64);
freeze_offset!(ExecutionLifecycleCreatorAckV1, ack_digest, 96);
freeze_offset!(ExecutionLifecycleCreatorAckV1, reserved1, 128);

freeze_size_align!(ExecutionLifecycleDigestFrameHeaderV1, 16, 4);
freeze_offset!(ExecutionLifecycleDigestFrameHeaderV1, framing_version, 4);
freeze_offset!(ExecutionLifecycleDigestFrameHeaderV1, record_len, 8);
freeze_offset!(ExecutionLifecycleDigestFrameHeaderV1, context_len, 12);
freeze_size_align!(ExecutionLifecycleDigestContextV1, 192, 8);
freeze_offset!(ExecutionLifecycleDigestContextV1, slot_index, 8);
freeze_offset!(ExecutionLifecycleDigestContextV1, current_root, 32);
freeze_offset!(ExecutionLifecycleDigestContextV1, slot_generation, 56);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    resource_authority_generation,
    104
);
freeze_offset!(ExecutionLifecycleDigestContextV1, outer_digest, 120);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    secondary_outer_digest,
    152
);
freeze_offset!(ExecutionLifecycleDigestContextV1, reserved0, 184);

// Every remaining field is pinned explicitly. Keep these assertions even when
// adjacent fields currently make an offset appear derivable: adding or
// retyping one proof-boundary byte must fail compilation at the exact row.
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, version, 0);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, size, 2);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, schema, 4);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, operation, 6);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, payload_len, 8);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, acceptance_eligible, 10);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, release_proof, 11);
freeze_offset!(ExecutionLifecyclePolicyEnvelopeV1, reserved0, 12);

freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, version, 0);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, size, 2);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, schema, 4);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, operation, 6);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, payload_len, 8);
freeze_offset!(
    ExecutionLifecycleMechanismPlanEnvelopeV1,
    acceptance_eligible,
    10
);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, release_proof, 11);
freeze_offset!(ExecutionLifecycleMechanismPlanEnvelopeV1, reserved0, 12);

freeze_offset!(ExecutionLifecycleInitialProcessPolicyPayloadV1, version, 0);
freeze_offset!(ExecutionLifecycleInitialProcessPolicyPayloadV1, size, 2);
freeze_offset!(ExecutionLifecycleInitialProcessPolicyPayloadV1, flags, 4);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    leader_pid,
    8
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    parent_pid,
    12
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    process_group,
    16
);
freeze_offset!(
    ExecutionLifecycleInitialProcessPolicyPayloadV1,
    reserved0,
    20
);

freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    version,
    0
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    size,
    2
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    flags,
    4
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    target_pid,
    8
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    resource_operation_count,
    14
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    execution_address_space_incarnation,
    24
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    target_address_revision,
    32
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    registry_generation,
    40
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    topology_sequence,
    48
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    transaction_generation,
    56
);
freeze_offset!(
    ExecutionLifecycleInitialProcessMechanismPlanPayloadV1,
    endpoint_binding_generation,
    64
);

freeze_offset!(ExecutionLifecycleEndpointBindRequestV1, version, 0);
freeze_offset!(ExecutionLifecycleEndpointBindRequestV1, size, 2);
freeze_offset!(
    ExecutionLifecycleEndpointBindRequestV1,
    acceptance_eligible,
    4
);
freeze_offset!(ExecutionLifecycleEndpointBindRequestV1, release_proof, 5);
freeze_offset!(ExecutionLifecycleEndpointBindRequestV1, reserved0, 6);

freeze_offset!(ExecutionLifecycleEndpointBindResultV1, version, 0);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, size, 2);
freeze_offset!(
    ExecutionLifecycleEndpointBindResultV1,
    acceptance_eligible,
    4
);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, release_proof, 5);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, reserved0, 6);
freeze_offset!(ExecutionLifecycleEndpointBindResultV1, reserved1, 14);

freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, version, 0);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, size, 2);
freeze_offset!(
    ExecutionLifecycleEndpointDescriptorV1,
    acceptance_eligible,
    4
);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, release_proof, 5);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, reserved0, 6);
freeze_offset!(ExecutionLifecycleEndpointDescriptorV1, reserved1, 14);

freeze_offset!(LifecycleEndpointDescriptorHandoffV1, version, 0);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, size, 2);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, acceptance_eligible, 4);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, release_proof, 5);
freeze_offset!(LifecycleEndpointDescriptorHandoffV1, reserved0, 6);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffV1,
    directory_owner_pid,
    12
);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffV1,
    directory_generation,
    24
);

freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, version, 0);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, size, 2);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffAckV1,
    acceptance_eligible,
    4
);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, release_proof, 5);
freeze_offset!(LifecycleEndpointDescriptorHandoffAckV1, reserved0, 6);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffAckV1,
    directory_owner_pid,
    12
);
freeze_offset!(
    LifecycleEndpointDescriptorHandoffAckV1,
    directory_generation,
    24
);

freeze_offset!(ExecutionLifecycleOfferSubmitV1, version, 0);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, size, 2);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, operation, 4);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, policy_schema, 6);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleOfferSubmitV1, reserved1, 44);

freeze_offset!(ExecutionLifecycleMechanismReceiptV1, version, 0);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, size, 2);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, operation, 4);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    observed_closed_phase,
    6
);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, endpoint_pid, 24);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, creator_pid, 28);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, binding_generation, 40);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    endpoint_delivery_generation,
    48
);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    transaction_generation,
    56
);
freeze_offset!(
    ExecutionLifecycleMechanismReceiptV1,
    target_address_revision,
    72
);
freeze_offset!(ExecutionLifecycleMechanismReceiptV1, reserved1, 184);

freeze_offset!(ExecutionLifecycleEndpointEventV1, version, 0);
freeze_offset!(ExecutionLifecycleEndpointEventV1, size, 2);
freeze_offset!(ExecutionLifecycleEndpointEventV1, event_kind, 4);
freeze_offset!(ExecutionLifecycleEndpointEventV1, operation, 6);
freeze_offset!(ExecutionLifecycleEndpointEventV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleEndpointEventV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleEndpointEventV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleEndpointEventV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleEndpointEventV1, endpoint_pid, 24);
freeze_offset!(ExecutionLifecycleEndpointEventV1, creator_pid, 28);
freeze_offset!(ExecutionLifecycleEndpointEventV1, slot_generation, 32);
freeze_offset!(ExecutionLifecycleEndpointEventV1, binding_generation, 40);
freeze_offset!(ExecutionLifecycleEndpointEventV1, event_sequence, 56);
freeze_offset!(ExecutionLifecycleEndpointEventV1, reserved1, 68);
freeze_offset!(ExecutionLifecycleEndpointEventV1, reserved2, 104);

freeze_offset!(ExecutionLifecycleEndpointDecisionV1, version, 0);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, size, 2);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, decision_kind, 4);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, operation, 6);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, endpoint_pid, 24);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, creator_pid, 28);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, slot_generation, 32);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, binding_generation, 40);
freeze_offset!(
    ExecutionLifecycleEndpointDecisionV1,
    endpoint_delivery_generation,
    48
);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, topology_sequence, 64);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, target_disposition, 74);
freeze_offset!(ExecutionLifecycleEndpointDecisionV1, reserved1, 76);

freeze_offset!(ExecutionLifecyclePermitSelectorV1, version, 0);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, size, 2);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, operation, 4);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, slot_index, 6);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, target_pid, 12);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, endpoint_pid, 16);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, release_proof, 21);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, reserved0, 22);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, binding_generation, 32);
freeze_offset!(
    ExecutionLifecyclePermitSelectorV1,
    endpoint_delivery_generation,
    40
);
freeze_offset!(ExecutionLifecyclePermitSelectorV1, permit_generation, 48);
freeze_offset!(
    ExecutionLifecyclePermitSelectorV1,
    creator_delivery_generation,
    56
);

freeze_offset!(ExecutionInitialImageCommitRequestV2, version, 0);
freeze_offset!(ExecutionInitialImageCommitRequestV2, size, 2);
freeze_offset!(ExecutionInitialImageCommitRequestV2, acceptance_eligible, 4);
freeze_offset!(ExecutionInitialImageCommitRequestV2, release_proof, 5);
freeze_offset!(ExecutionInitialImageCommitRequestV2, reserved0, 6);

freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, version, 0);
freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, size, 2);
freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, kind, 4);
freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, reserved0, 6);
freeze_offset!(
    ExecutionLocalInitialImageCommitRequestV1,
    acceptance_eligible,
    8
);
freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, release_proof, 9);
freeze_offset!(ExecutionLocalInitialImageCommitRequestV1, reserved1, 10);

freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, version, 0);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, size, 2);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, operation, 4);
freeze_offset!(
    ExecutionLifecycleAdmittedReceiptV1,
    last_complete_transition,
    6
);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, target_disposition, 10);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, reason, 12);
freeze_offset!(ExecutionLifecycleAdmittedReceiptV1, reserved0, 14);
freeze_offset!(
    ExecutionLifecycleAdmittedReceiptV1,
    target_address_revision,
    152
);

freeze_offset!(ExecutionLifecycleInvalidationV1, version, 0);
freeze_offset!(ExecutionLifecycleInvalidationV1, size, 2);
freeze_offset!(ExecutionLifecycleInvalidationV1, event_kind, 4);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    last_complete_transition,
    6
);
freeze_offset!(ExecutionLifecycleInvalidationV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleInvalidationV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleInvalidationV1, target_disposition, 10);
freeze_offset!(ExecutionLifecycleInvalidationV1, reason, 12);
freeze_offset!(ExecutionLifecycleInvalidationV1, audience_mask, 14);
freeze_offset!(ExecutionLifecycleInvalidationV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleInvalidationV1, creator_pid, 24);
freeze_offset!(ExecutionLifecycleInvalidationV1, endpoint_pid, 28);
freeze_offset!(ExecutionLifecycleInvalidationV1, binding_generation, 40);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    endpoint_delivery_generation,
    48
);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    creator_delivery_generation,
    56
);
freeze_offset!(
    ExecutionLifecycleInvalidationV1,
    target_address_revision,
    80
);

freeze_offset!(ExecutionLifecycleCreatorEventV1, version, 0);
freeze_offset!(ExecutionLifecycleCreatorEventV1, size, 2);
freeze_offset!(ExecutionLifecycleCreatorEventV1, event_kind, 4);
freeze_offset!(ExecutionLifecycleCreatorEventV1, operation, 6);
freeze_offset!(ExecutionLifecycleCreatorEventV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleCreatorEventV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleCreatorEventV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleCreatorEventV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleCreatorEventV1, endpoint_pid, 24);
freeze_offset!(ExecutionLifecycleCreatorEventV1, creator_pid, 28);
freeze_offset!(ExecutionLifecycleCreatorEventV1, slot_generation, 32);
freeze_offset!(ExecutionLifecycleCreatorEventV1, binding_generation, 40);
freeze_offset!(ExecutionLifecycleCreatorEventV1, event_sequence, 56);
freeze_offset!(ExecutionLifecycleCreatorEventV1, reserved1, 68);
freeze_offset!(ExecutionLifecycleCreatorEventV1, reserved2, 104);

freeze_offset!(ExecutionLifecycleCreatorAckV1, version, 0);
freeze_offset!(ExecutionLifecycleCreatorAckV1, size, 2);
freeze_offset!(ExecutionLifecycleCreatorAckV1, ack_kind, 4);
freeze_offset!(ExecutionLifecycleCreatorAckV1, operation, 6);
freeze_offset!(ExecutionLifecycleCreatorAckV1, acceptance_eligible, 8);
freeze_offset!(ExecutionLifecycleCreatorAckV1, release_proof, 9);
freeze_offset!(ExecutionLifecycleCreatorAckV1, reserved0, 10);
freeze_offset!(ExecutionLifecycleCreatorAckV1, target_pid, 20);
freeze_offset!(ExecutionLifecycleCreatorAckV1, creator_pid, 24);
freeze_offset!(ExecutionLifecycleCreatorAckV1, endpoint_pid, 28);
freeze_offset!(ExecutionLifecycleCreatorAckV1, slot_generation, 32);
freeze_offset!(ExecutionLifecycleCreatorAckV1, binding_generation, 40);
freeze_offset!(
    ExecutionLifecycleCreatorAckV1,
    endpoint_delivery_generation,
    56
);

freeze_offset!(ExecutionLifecycleDigestFrameHeaderV1, magic, 0);
freeze_offset!(ExecutionLifecycleDigestFrameHeaderV1, domain_len, 6);

freeze_offset!(ExecutionLifecycleDigestContextV1, abi_version, 0);
freeze_offset!(ExecutionLifecycleDigestContextV1, lane, 2);
freeze_offset!(ExecutionLifecycleDigestContextV1, record_kind, 4);
freeze_offset!(ExecutionLifecycleDigestContextV1, operation, 6);
freeze_offset!(ExecutionLifecycleDigestContextV1, current_pid, 12);
freeze_offset!(ExecutionLifecycleDigestContextV1, target_pid, 16);
freeze_offset!(ExecutionLifecycleDigestContextV1, creator_pid, 20);
freeze_offset!(ExecutionLifecycleDigestContextV1, endpoint_pid, 24);
freeze_offset!(ExecutionLifecycleDigestContextV1, resource_id, 28);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    current_address_revision,
    40
);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    current_address_space_incarnation,
    48
);
freeze_offset!(ExecutionLifecycleDigestContextV1, binding_generation, 64);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    endpoint_delivery_generation,
    72
);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    creator_delivery_generation,
    80
);
freeze_offset!(ExecutionLifecycleDigestContextV1, permit_generation, 88);
freeze_offset!(
    ExecutionLifecycleDigestContextV1,
    transaction_generation,
    96
);
freeze_offset!(ExecutionLifecycleDigestContextV1, resource_incarnation, 112);

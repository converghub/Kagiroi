//! Canonical ELD1 encoders and digest functions for execution-lifecycle V1.
//!
//! Every participant hashes the same explicit little-endian wire bytes. These
//! helpers deliberately avoid native struct byte views, so padding and target
//! architecture cannot create a second digest profile.

use sha2::{Digest, Sha256};

use crate::execution_creation::ExecutionCreationBindingV1;
use crate::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_DIGEST_CONTEXT_SIZE_V1,
    EXECUTION_LIFECYCLE_DIGEST_FRAME_MAGIC_V1, EXECUTION_LIFECYCLE_DIGEST_FRAMING_VERSION_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1, ExecutionLifecycleAdmittedReceiptV1,
    ExecutionLifecycleCreatorAckV1, ExecutionLifecycleCreatorEventV1,
    ExecutionLifecycleDigestContextV1, ExecutionLifecycleDigestLaneV1,
    ExecutionLifecycleDigestRecordKindV1, ExecutionLifecycleEndpointDecisionV1,
    ExecutionLifecycleEndpointDescriptorV1, ExecutionLifecycleEndpointEventV1,
    ExecutionLifecycleInvalidationV1, ExecutionLifecycleMechanismPlanEnvelopeV1,
    ExecutionLifecycleMechanismReceiptV1, ExecutionLifecycleOfferSubmitV1,
    ExecutionLifecyclePermitSelectorV1, ExecutionLifecyclePolicyEnvelopeV1,
    LifecycleEndpointDescriptorHandoffAckV1, LifecycleEndpointDescriptorHandoffV1,
};
use crate::proc::exact_pid_identity_is_valid_v1;
use crate::proof::Digest256;
use crate::protected_endpoint::PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1;

pub const EXECUTION_LIFECYCLE_POLICY_ENVELOPE_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.policy_envelope.v1\0";
pub const EXECUTION_LIFECYCLE_OFFER_DOMAIN_V1: &[u8] = b"kagiroi.execution_lifecycle.offer.v1\0";
pub const EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.mechanism_receipt.v1\0";
pub const EXECUTION_LIFECYCLE_ENDPOINT_EVENT_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.endpoint_event.v1\0";
pub const EXECUTION_LIFECYCLE_MECHANISM_PLAN_ENVELOPE_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.mechanism_plan_envelope.v1\0";
pub const EXECUTION_LIFECYCLE_ENDPOINT_DECISION_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.endpoint_decision.v1\0";
pub const EXECUTION_LIFECYCLE_PERMIT_DOMAIN_V1: &[u8] = b"kagiroi.execution_lifecycle.permit.v1\0";
pub const EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.admitted_receipt.v1\0";
pub const EXECUTION_LIFECYCLE_INVALIDATION_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.invalidation.v1\0";
pub const EXECUTION_LIFECYCLE_CREATOR_EVENT_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.creator_event.v1\0";
pub const EXECUTION_LIFECYCLE_CREATOR_ACK_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.creator_ack.v1\0";
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.endpoint_descriptor_handoff.v1\0";
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.endpoint_descriptor_handoff_ack.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionLifecycleDescriptorHandoffValidationErrorV1 {
    InvalidDescriptor,
    InvalidHandoff,
    InvalidAck,
}

fn put_u16(out: &mut [u8], offset: usize, value: u16) {
    out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_digest(out: &mut [u8], offset: usize, value: Digest256) {
    out[offset..offset + 32].copy_from_slice(value.as_bytes());
}

fn get_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn get_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn get_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

fn get_digest(bytes: &[u8], offset: usize) -> Digest256 {
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&bytes[offset..offset + 32]);
    Digest256::from_bytes(digest)
}

pub fn encode_execution_lifecycle_digest_context_v1(
    context: &ExecutionLifecycleDigestContextV1,
) -> [u8; 192] {
    let mut out = [0u8; 192];
    put_u16(&mut out, 0, context.abi_version);
    put_u16(&mut out, 2, context.lane);
    put_u16(&mut out, 4, context.record_kind);
    put_u16(&mut out, 6, context.operation);
    put_u32(&mut out, 8, context.slot_index);
    put_u32(&mut out, 12, context.current_pid);
    put_u32(&mut out, 16, context.target_pid);
    put_u32(&mut out, 20, context.creator_pid);
    put_u32(&mut out, 24, context.endpoint_pid);
    put_u32(&mut out, 28, context.resource_id);
    put_u64(&mut out, 32, context.current_root);
    put_u64(&mut out, 40, context.current_address_revision);
    put_u64(&mut out, 48, context.current_address_space_incarnation);
    put_u64(&mut out, 56, context.slot_generation);
    put_u64(&mut out, 64, context.binding_generation);
    put_u64(&mut out, 72, context.endpoint_delivery_generation);
    put_u64(&mut out, 80, context.creator_delivery_generation);
    put_u64(&mut out, 88, context.permit_generation);
    put_u64(&mut out, 96, context.transaction_generation);
    put_u64(&mut out, 104, context.resource_authority_generation);
    put_u64(&mut out, 112, context.resource_incarnation);
    put_digest(&mut out, 120, context.outer_digest);
    put_digest(&mut out, 152, context.secondary_outer_digest);
    out[184..192].copy_from_slice(&context.reserved0);
    out
}

pub fn encode_execution_lifecycle_endpoint_descriptor_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
) -> [u8; 88] {
    let mut out = [0u8; 88];
    put_u16(&mut out, 0, descriptor.version);
    put_u16(&mut out, 2, descriptor.size);
    out[4] = descriptor.acceptance_eligible;
    out[5] = descriptor.release_proof;
    out[6..8].copy_from_slice(&descriptor.reserved0);
    put_u32(&mut out, 8, descriptor.endpoint_pid);
    put_u16(&mut out, 12, descriptor.object_kind);
    out[14..16].copy_from_slice(&descriptor.reserved1);
    put_u64(&mut out, 16, descriptor.binding_generation);
    put_digest(&mut out, 24, descriptor.endpoint_role_digest);
    put_digest(&mut out, 56, descriptor.binding_digest);
    out
}

pub fn decode_execution_lifecycle_endpoint_descriptor_v1(
    bytes: &[u8; 88],
) -> Result<
    ExecutionLifecycleEndpointDescriptorV1,
    ExecutionLifecycleDescriptorHandoffValidationErrorV1,
> {
    let descriptor = ExecutionLifecycleEndpointDescriptorV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        acceptance_eligible: bytes[4],
        release_proof: bytes[5],
        reserved0: [bytes[6], bytes[7]],
        endpoint_pid: get_u32(bytes, 8),
        object_kind: get_u16(bytes, 12),
        reserved1: [bytes[14], bytes[15]],
        binding_generation: get_u64(bytes, 16),
        endpoint_role_digest: get_digest(bytes, 24),
        binding_digest: get_digest(bytes, 56),
    };
    validate_execution_lifecycle_endpoint_descriptor_v1(&descriptor)?;
    Ok(descriptor)
}

pub fn validate_execution_lifecycle_endpoint_descriptor_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
) -> Result<(), ExecutionLifecycleDescriptorHandoffValidationErrorV1> {
    if descriptor.version != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1
        || descriptor.size != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1
        || descriptor.acceptance_eligible != 0
        || descriptor.release_proof != 0
        || descriptor.reserved0 != [0; 2]
        || !exact_pid_identity_is_valid_v1(descriptor.endpoint_pid)
        || descriptor.object_kind != PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1
        || descriptor.reserved1 != [0; 2]
        || descriptor.binding_generation == 0
        || descriptor.endpoint_role_digest.is_zero()
        || descriptor.binding_digest.is_zero()
    {
        return Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidDescriptor);
    }
    Ok(())
}

pub fn encode_lifecycle_endpoint_descriptor_handoff_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
) -> [u8; 256] {
    let mut out = [0u8; 256];
    put_u16(&mut out, 0, request.version);
    put_u16(&mut out, 2, request.size);
    out[4] = request.acceptance_eligible;
    out[5] = request.release_proof;
    out[6..8].copy_from_slice(&request.reserved0);
    put_u32(&mut out, 8, request.request_sender_pid);
    put_u32(&mut out, 12, request.directory_owner_pid);
    put_u64(&mut out, 16, request.handoff_generation);
    put_u64(&mut out, 24, request.directory_generation);
    out[32..120].copy_from_slice(&encode_execution_lifecycle_endpoint_descriptor_v1(
        &request.descriptor,
    ));
    put_digest(&mut out, 120, request.handoff_digest);
    out[152..256].copy_from_slice(&request.reserved1);
    out
}

pub fn decode_lifecycle_endpoint_descriptor_handoff_v1(
    bytes: &[u8; 256],
) -> Result<
    LifecycleEndpointDescriptorHandoffV1,
    ExecutionLifecycleDescriptorHandoffValidationErrorV1,
> {
    let mut descriptor_bytes = [0u8; 88];
    descriptor_bytes.copy_from_slice(&bytes[32..120]);
    let descriptor = decode_execution_lifecycle_endpoint_descriptor_v1(&descriptor_bytes)?;
    let mut reserved1 = [0u8; 104];
    reserved1.copy_from_slice(&bytes[152..256]);
    let request = LifecycleEndpointDescriptorHandoffV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        acceptance_eligible: bytes[4],
        release_proof: bytes[5],
        reserved0: [bytes[6], bytes[7]],
        request_sender_pid: get_u32(bytes, 8),
        directory_owner_pid: get_u32(bytes, 12),
        handoff_generation: get_u64(bytes, 16),
        directory_generation: get_u64(bytes, 24),
        descriptor,
        handoff_digest: get_digest(bytes, 120),
        reserved1,
    };
    validate_lifecycle_endpoint_descriptor_handoff_v1(&request)?;
    Ok(request)
}

pub fn encode_lifecycle_endpoint_descriptor_handoff_ack_v1(
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> [u8; 192] {
    let mut out = [0u8; 192];
    put_u16(&mut out, 0, ack.version);
    put_u16(&mut out, 2, ack.size);
    out[4] = ack.acceptance_eligible;
    out[5] = ack.release_proof;
    out[6..8].copy_from_slice(&ack.reserved0);
    put_u32(&mut out, 8, ack.request_sender_pid);
    put_u32(&mut out, 12, ack.directory_owner_pid);
    put_u64(&mut out, 16, ack.handoff_generation);
    put_u64(&mut out, 24, ack.directory_generation);
    put_digest(&mut out, 32, ack.handoff_digest);
    put_digest(&mut out, 64, ack.binding_digest);
    put_digest(&mut out, 96, ack.ack_digest);
    out[128..192].copy_from_slice(&ack.reserved1);
    out
}

pub fn decode_lifecycle_endpoint_descriptor_handoff_ack_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    bytes: &[u8; 192],
) -> Result<
    LifecycleEndpointDescriptorHandoffAckV1,
    ExecutionLifecycleDescriptorHandoffValidationErrorV1,
> {
    let mut reserved1 = [0u8; 64];
    reserved1.copy_from_slice(&bytes[128..192]);
    let ack = LifecycleEndpointDescriptorHandoffAckV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        acceptance_eligible: bytes[4],
        release_proof: bytes[5],
        reserved0: [bytes[6], bytes[7]],
        request_sender_pid: get_u32(bytes, 8),
        directory_owner_pid: get_u32(bytes, 12),
        handoff_generation: get_u64(bytes, 16),
        directory_generation: get_u64(bytes, 24),
        handoff_digest: get_digest(bytes, 32),
        binding_digest: get_digest(bytes, 64),
        ack_digest: get_digest(bytes, 96),
        reserved1,
    };
    validate_lifecycle_endpoint_descriptor_handoff_ack_v1(request, &ack)?;
    Ok(ack)
}

fn execution_lifecycle_descriptor_handoff_context_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
) -> ExecutionLifecycleDigestContextV1 {
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::DirectoryHandoff as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDescriptorHandoff as u16,
        operation: 0,
        slot_index: u32::MAX,
        current_pid: request.request_sender_pid,
        target_pid: 0,
        creator_pid: request.directory_owner_pid,
        endpoint_pid: request.descriptor.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: 0,
        binding_generation: request.descriptor.binding_generation,
        endpoint_delivery_generation: request.handoff_generation,
        creator_delivery_generation: request.directory_generation,
        permit_generation: 0,
        transaction_generation: 0,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest: request.descriptor.binding_digest,
        secondary_outer_digest: request.descriptor.endpoint_role_digest,
        reserved0: [0; 8],
    }
}

fn execution_lifecycle_descriptor_handoff_ack_context_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> ExecutionLifecycleDigestContextV1 {
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::DirectoryHandoff as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDescriptorHandoffAck as u16,
        operation: 0,
        slot_index: u32::MAX,
        current_pid: ack.directory_owner_pid,
        target_pid: 0,
        creator_pid: ack.request_sender_pid,
        endpoint_pid: request.descriptor.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: 0,
        binding_generation: request.descriptor.binding_generation,
        endpoint_delivery_generation: ack.handoff_generation,
        creator_delivery_generation: ack.directory_generation,
        permit_generation: 0,
        transaction_generation: 0,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest: ack.handoff_digest,
        secondary_outer_digest: ack.binding_digest,
        reserved0: [0; 8],
    }
}

pub fn execution_lifecycle_descriptor_handoff_digest_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
) -> Digest256 {
    let mut canonical = *request;
    canonical.handoff_digest = Digest256::zero();
    digest_eld1_v1(
        EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_DOMAIN_V1,
        &encode_lifecycle_endpoint_descriptor_handoff_v1(&canonical),
        &execution_lifecycle_descriptor_handoff_context_v1(request),
    )
}

pub fn execution_lifecycle_descriptor_handoff_ack_digest_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> Digest256 {
    let mut canonical = *ack;
    canonical.ack_digest = Digest256::zero();
    digest_eld1_v1(
        EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_DOMAIN_V1,
        &encode_lifecycle_endpoint_descriptor_handoff_ack_v1(&canonical),
        &execution_lifecycle_descriptor_handoff_ack_context_v1(request, ack),
    )
}

pub fn validate_lifecycle_endpoint_descriptor_handoff_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
) -> Result<(), ExecutionLifecycleDescriptorHandoffValidationErrorV1> {
    validate_execution_lifecycle_endpoint_descriptor_v1(&request.descriptor)?;
    if request.version != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1
        || request.size != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1
        || request.acceptance_eligible != 0
        || request.release_proof != 0
        || request.reserved0 != [0; 2]
        || !exact_pid_identity_is_valid_v1(request.request_sender_pid)
        || !exact_pid_identity_is_valid_v1(request.directory_owner_pid)
        || request.request_sender_pid == request.directory_owner_pid
        || request.request_sender_pid != request.descriptor.endpoint_pid
        || request.handoff_generation == 0
        || request.directory_generation == 0
        || request.handoff_digest.is_zero()
        || request.reserved1 != [0; 104]
        || execution_lifecycle_descriptor_handoff_digest_v1(request) != request.handoff_digest
    {
        return Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidHandoff);
    }
    Ok(())
}

pub fn build_lifecycle_endpoint_descriptor_handoff_ack_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    directory_owner_pid: u32,
) -> Result<
    LifecycleEndpointDescriptorHandoffAckV1,
    ExecutionLifecycleDescriptorHandoffValidationErrorV1,
> {
    validate_lifecycle_endpoint_descriptor_handoff_v1(request)?;
    if directory_owner_pid != request.directory_owner_pid {
        return Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidAck);
    }
    let mut ack = LifecycleEndpointDescriptorHandoffAckV1 {
        version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        request_sender_pid: request.request_sender_pid,
        directory_owner_pid,
        handoff_generation: request.handoff_generation,
        directory_generation: request.directory_generation,
        handoff_digest: request.handoff_digest,
        binding_digest: request.descriptor.binding_digest,
        ack_digest: Digest256::zero(),
        reserved1: [0; 64],
    };
    ack.ack_digest = execution_lifecycle_descriptor_handoff_ack_digest_v1(request, &ack);
    validate_lifecycle_endpoint_descriptor_handoff_ack_v1(request, &ack)?;
    Ok(ack)
}

pub fn validate_lifecycle_endpoint_descriptor_handoff_ack_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> Result<(), ExecutionLifecycleDescriptorHandoffValidationErrorV1> {
    validate_lifecycle_endpoint_descriptor_handoff_v1(request)?;
    if ack.version != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1
        || ack.size != EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1
        || ack.acceptance_eligible != 0
        || ack.release_proof != 0
        || ack.reserved0 != [0; 2]
        || ack.request_sender_pid != request.request_sender_pid
        || ack.directory_owner_pid != request.directory_owner_pid
        || ack.handoff_generation != request.handoff_generation
        || ack.directory_generation != request.directory_generation
        || ack.handoff_digest != request.handoff_digest
        || ack.binding_digest != request.descriptor.binding_digest
        || ack.ack_digest.is_zero()
        || ack.reserved1 != [0; 64]
        || execution_lifecycle_descriptor_handoff_ack_digest_v1(request, ack) != ack.ack_digest
    {
        return Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidAck);
    }
    Ok(())
}

fn digest_eld1_v1(
    domain_ascii_nul: &[u8],
    canonical_record: &[u8],
    context: &ExecutionLifecycleDigestContextV1,
) -> Digest256 {
    let domain_len =
        u16::try_from(domain_ascii_nul.len()).expect("ELD1 domain length must fit u16");
    let record_len =
        u32::try_from(canonical_record.len()).expect("ELD1 record length must fit u32");
    let mut frame = [0u8; 16];
    frame[0..4].copy_from_slice(&EXECUTION_LIFECYCLE_DIGEST_FRAME_MAGIC_V1);
    put_u16(&mut frame, 4, EXECUTION_LIFECYCLE_DIGEST_FRAMING_VERSION_V1);
    put_u16(&mut frame, 6, domain_len);
    put_u32(&mut frame, 8, record_len);
    put_u32(&mut frame, 12, EXECUTION_LIFECYCLE_DIGEST_CONTEXT_SIZE_V1);
    let mut hasher = Sha256::new();
    hasher.update(frame);
    hasher.update(domain_ascii_nul);
    hasher.update(canonical_record);
    hasher.update(encode_execution_lifecycle_digest_context_v1(context));
    Digest256::from_bytes(hasher.finalize().into())
}

pub fn encode_execution_creation_binding_v1(binding: &ExecutionCreationBindingV1) -> [u8; 104] {
    let mut out = [0u8; 104];
    put_u16(&mut out, 0, binding.version);
    put_u16(&mut out, 2, binding.size);
    put_u32(&mut out, 4, binding.flags);
    put_u64(&mut out, 8, binding.transaction_generation);
    put_u32(&mut out, 16, binding.target_pid);
    put_u32(&mut out, 20, binding.initiator_pid);
    put_u64(&mut out, 24, binding.target_root);
    put_u64(&mut out, 32, binding.target_address_revision);
    put_u32(&mut out, 40, binding.endpoint_pid);
    put_u32(&mut out, 44, binding.reserved0);
    put_u64(&mut out, 48, binding.endpoint_binding_generation);
    out[56..72].copy_from_slice(&binding.registration_nonce.0);
    put_digest(&mut out, 72, binding.registration_digest);
    out
}

pub fn encode_execution_lifecycle_policy_envelope_v1(
    envelope: &ExecutionLifecyclePolicyEnvelopeV1,
) -> [u8; 512] {
    let mut out = [0u8; 512];
    put_u16(&mut out, 0, envelope.version);
    put_u16(&mut out, 2, envelope.size);
    put_u16(&mut out, 4, envelope.schema);
    put_u16(&mut out, 6, envelope.operation);
    put_u16(&mut out, 8, envelope.payload_len);
    out[10] = envelope.acceptance_eligible;
    out[11] = envelope.release_proof;
    out[12..16].copy_from_slice(&envelope.reserved0);
    out[16..448].copy_from_slice(&envelope.payload);
    put_digest(&mut out, 448, envelope.envelope_digest);
    out[480..512].copy_from_slice(&envelope.reserved1);
    out
}

pub fn encode_execution_lifecycle_mechanism_plan_envelope_v1(
    envelope: &ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> [u8; 512] {
    let mut out = [0u8; 512];
    put_u16(&mut out, 0, envelope.version);
    put_u16(&mut out, 2, envelope.size);
    put_u16(&mut out, 4, envelope.schema);
    put_u16(&mut out, 6, envelope.operation);
    put_u16(&mut out, 8, envelope.payload_len);
    out[10] = envelope.acceptance_eligible;
    out[11] = envelope.release_proof;
    out[12..16].copy_from_slice(&envelope.reserved0);
    out[16..448].copy_from_slice(&envelope.payload);
    put_digest(&mut out, 448, envelope.envelope_digest);
    out[480..512].copy_from_slice(&envelope.reserved1);
    out
}

pub fn encode_execution_lifecycle_offer_submit_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
) -> [u8; 704] {
    let mut out = [0u8; 704];
    put_u16(&mut out, 0, offer.version);
    put_u16(&mut out, 2, offer.size);
    put_u16(&mut out, 4, offer.operation);
    put_u16(&mut out, 6, offer.policy_schema);
    out[8] = offer.acceptance_eligible;
    out[9] = offer.release_proof;
    out[10..16].copy_from_slice(&offer.reserved0);
    put_u64(&mut out, 16, offer.operation_sequence);
    out[24..40].copy_from_slice(&offer.correlation_nonce.0);
    put_u32(&mut out, 40, offer.endpoint_pid);
    put_u32(&mut out, 44, offer.reserved1);
    put_u64(&mut out, 48, offer.binding_generation);
    put_digest(&mut out, 56, offer.endpoint_role_digest);
    out[88..192].copy_from_slice(&encode_execution_creation_binding_v1(
        &offer.creation_binding,
    ));
    out[192..704].copy_from_slice(&encode_execution_lifecycle_policy_envelope_v1(
        &offer.policy_envelope,
    ));
    out
}

pub fn encode_execution_lifecycle_mechanism_receipt_v1(
    receipt: &ExecutionLifecycleMechanismReceiptV1,
) -> [u8; 192] {
    let mut out = [0u8; 192];
    put_u16(&mut out, 0, receipt.version);
    put_u16(&mut out, 2, receipt.size);
    put_u16(&mut out, 4, receipt.operation);
    put_u16(&mut out, 6, receipt.observed_closed_phase);
    out[8] = receipt.acceptance_eligible;
    out[9] = receipt.release_proof;
    out[10..16].copy_from_slice(&receipt.reserved0);
    put_u32(&mut out, 16, receipt.slot_index);
    put_u32(&mut out, 20, receipt.target_pid);
    put_u32(&mut out, 24, receipt.endpoint_pid);
    put_u32(&mut out, 28, receipt.creator_pid);
    put_u64(&mut out, 32, receipt.slot_generation);
    put_u64(&mut out, 40, receipt.binding_generation);
    put_u64(&mut out, 48, receipt.endpoint_delivery_generation);
    put_u64(&mut out, 56, receipt.transaction_generation);
    put_u64(&mut out, 64, receipt.target_root);
    put_u64(&mut out, 72, receipt.target_address_revision);
    put_digest(&mut out, 80, receipt.offer_digest);
    put_digest(&mut out, 112, receipt.endpoint_binding_digest);
    put_digest(&mut out, 144, receipt.receipt_digest);
    put_u64(&mut out, 176, receipt.target_address_space_incarnation);
    out[184..192].copy_from_slice(&receipt.reserved1);
    out
}

pub fn encode_execution_lifecycle_endpoint_event_v1(
    event: &ExecutionLifecycleEndpointEventV1,
) -> [u8; 1024] {
    let mut out = [0u8; 1024];
    put_u16(&mut out, 0, event.version);
    put_u16(&mut out, 2, event.size);
    put_u16(&mut out, 4, event.event_kind);
    put_u16(&mut out, 6, event.operation);
    out[8] = event.acceptance_eligible;
    out[9] = event.release_proof;
    out[10..16].copy_from_slice(&event.reserved0);
    put_u32(&mut out, 16, event.slot_index);
    put_u32(&mut out, 20, event.target_pid);
    put_u32(&mut out, 24, event.endpoint_pid);
    put_u32(&mut out, 28, event.creator_pid);
    put_u64(&mut out, 32, event.slot_generation);
    put_u64(&mut out, 40, event.binding_generation);
    put_u64(&mut out, 48, event.endpoint_delivery_generation);
    put_u64(&mut out, 56, event.event_sequence);
    put_u32(&mut out, 64, event.payload_len);
    put_u32(&mut out, 68, event.reserved1);
    put_digest(&mut out, 72, event.event_digest);
    out[104..128].copy_from_slice(&event.reserved2);
    out[128..1024].copy_from_slice(&event.body);
    out
}

pub fn encode_execution_lifecycle_endpoint_decision_v1(
    decision: &ExecutionLifecycleEndpointDecisionV1,
) -> [u8; 768] {
    let mut out = [0u8; 768];
    put_u16(&mut out, 0, decision.version);
    put_u16(&mut out, 2, decision.size);
    put_u16(&mut out, 4, decision.decision_kind);
    put_u16(&mut out, 6, decision.operation);
    out[8] = decision.acceptance_eligible;
    out[9] = decision.release_proof;
    out[10..16].copy_from_slice(&decision.reserved0);
    put_u32(&mut out, 16, decision.slot_index);
    put_u32(&mut out, 20, decision.target_pid);
    put_u32(&mut out, 24, decision.endpoint_pid);
    put_u32(&mut out, 28, decision.creator_pid);
    put_u64(&mut out, 32, decision.slot_generation);
    put_u64(&mut out, 40, decision.binding_generation);
    put_u64(&mut out, 48, decision.endpoint_delivery_generation);
    put_u64(&mut out, 56, decision.registry_generation);
    put_u64(&mut out, 64, decision.topology_sequence);
    put_u16(&mut out, 72, decision.decision_reason);
    put_u16(&mut out, 74, decision.target_disposition);
    put_u32(&mut out, 76, decision.reserved1);
    put_digest(&mut out, 80, decision.offer_digest);
    put_digest(&mut out, 112, decision.endpoint_event_digest);
    put_digest(
        &mut out,
        144,
        decision.mechanism_plan_or_invalidation_digest,
    );
    put_digest(&mut out, 176, decision.decision_digest);
    out[208..256].copy_from_slice(&decision.reserved2);
    out[256..768].copy_from_slice(&encode_execution_lifecycle_mechanism_plan_envelope_v1(
        &decision.mechanism_plan,
    ));
    out
}

pub fn encode_execution_lifecycle_permit_selector_v1(
    permit: &ExecutionLifecyclePermitSelectorV1,
) -> [u8; 128] {
    let mut out = [0u8; 128];
    put_u16(&mut out, 0, permit.version);
    put_u16(&mut out, 2, permit.size);
    put_u16(&mut out, 4, permit.operation);
    put_u16(&mut out, 6, permit.slot_index);
    put_u32(&mut out, 8, permit.creator_pid);
    put_u32(&mut out, 12, permit.target_pid);
    put_u32(&mut out, 16, permit.endpoint_pid);
    out[20] = permit.acceptance_eligible;
    out[21] = permit.release_proof;
    out[22..24].copy_from_slice(&permit.reserved0);
    put_u64(&mut out, 24, permit.slot_generation);
    put_u64(&mut out, 32, permit.binding_generation);
    put_u64(&mut out, 40, permit.endpoint_delivery_generation);
    put_u64(&mut out, 48, permit.permit_generation);
    put_u64(&mut out, 56, permit.creator_delivery_generation);
    put_digest(&mut out, 64, permit.offer_digest);
    put_digest(&mut out, 96, permit.permit_digest);
    out
}

pub fn decode_execution_lifecycle_permit_selector_v1(
    bytes: &[u8; 128],
) -> ExecutionLifecyclePermitSelectorV1 {
    ExecutionLifecyclePermitSelectorV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        slot_index: get_u16(bytes, 6),
        creator_pid: get_u32(bytes, 8),
        target_pid: get_u32(bytes, 12),
        endpoint_pid: get_u32(bytes, 16),
        acceptance_eligible: bytes[20],
        release_proof: bytes[21],
        reserved0: [bytes[22], bytes[23]],
        slot_generation: get_u64(bytes, 24),
        binding_generation: get_u64(bytes, 32),
        endpoint_delivery_generation: get_u64(bytes, 40),
        permit_generation: get_u64(bytes, 48),
        creator_delivery_generation: get_u64(bytes, 56),
        offer_digest: get_digest(bytes, 64),
        permit_digest: get_digest(bytes, 96),
    }
}

pub fn encode_execution_lifecycle_admitted_receipt_v1(
    receipt: &ExecutionLifecycleAdmittedReceiptV1,
) -> [u8; 256] {
    let mut out = [0u8; 256];
    put_u16(&mut out, 0, receipt.version);
    put_u16(&mut out, 2, receipt.size);
    put_u16(&mut out, 4, receipt.operation);
    put_u16(&mut out, 6, receipt.last_complete_transition);
    out[8] = receipt.acceptance_eligible;
    out[9] = receipt.release_proof;
    put_u16(&mut out, 10, receipt.target_disposition);
    put_u16(&mut out, 12, receipt.reason);
    out[14..16].copy_from_slice(&receipt.reserved0);
    out[16..144].copy_from_slice(&encode_execution_lifecycle_permit_selector_v1(
        &receipt.permit,
    ));
    put_u64(&mut out, 144, receipt.target_root);
    put_u64(&mut out, 152, receipt.target_address_revision);
    put_u64(&mut out, 160, receipt.admitted_mirror_generation);
    put_digest(&mut out, 168, receipt.receipt_digest);
    put_u64(&mut out, 200, receipt.target_address_space_incarnation);
    out[208..256].copy_from_slice(&receipt.reserved1);
    out
}

pub fn decode_execution_lifecycle_admitted_receipt_v1(
    bytes: &[u8; 256],
) -> ExecutionLifecycleAdmittedReceiptV1 {
    let mut permit_bytes = [0u8; 128];
    permit_bytes.copy_from_slice(&bytes[16..144]);
    let mut reserved1 = [0u8; 48];
    reserved1.copy_from_slice(&bytes[208..256]);
    ExecutionLifecycleAdmittedReceiptV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        last_complete_transition: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        target_disposition: get_u16(bytes, 10),
        reason: get_u16(bytes, 12),
        reserved0: [bytes[14], bytes[15]],
        permit: decode_execution_lifecycle_permit_selector_v1(&permit_bytes),
        target_root: get_u64(bytes, 144),
        target_address_revision: get_u64(bytes, 152),
        admitted_mirror_generation: get_u64(bytes, 160),
        receipt_digest: get_digest(bytes, 168),
        target_address_space_incarnation: get_u64(bytes, 200),
        reserved1,
    }
}

pub fn encode_execution_lifecycle_invalidation_v1(
    invalidation: &ExecutionLifecycleInvalidationV1,
) -> [u8; 256] {
    let mut out = [0u8; 256];
    put_u16(&mut out, 0, invalidation.version);
    put_u16(&mut out, 2, invalidation.size);
    put_u16(&mut out, 4, invalidation.event_kind);
    put_u16(&mut out, 6, invalidation.last_complete_transition);
    out[8] = invalidation.acceptance_eligible;
    out[9] = invalidation.release_proof;
    put_u16(&mut out, 10, invalidation.target_disposition);
    put_u16(&mut out, 12, invalidation.reason);
    put_u16(&mut out, 14, invalidation.audience_mask);
    put_u32(&mut out, 16, invalidation.slot_index);
    put_u32(&mut out, 20, invalidation.target_pid);
    put_u32(&mut out, 24, invalidation.creator_pid);
    put_u32(&mut out, 28, invalidation.endpoint_pid);
    put_u64(&mut out, 32, invalidation.slot_generation);
    put_u64(&mut out, 40, invalidation.binding_generation);
    put_u64(&mut out, 48, invalidation.endpoint_delivery_generation);
    put_u64(&mut out, 56, invalidation.creator_delivery_generation);
    put_u64(&mut out, 64, invalidation.invalidation_generation);
    put_u64(&mut out, 72, invalidation.target_root);
    put_u64(&mut out, 80, invalidation.target_address_revision);
    put_digest(&mut out, 88, invalidation.offer_digest);
    put_digest(&mut out, 120, invalidation.permit_digest);
    put_digest(&mut out, 152, invalidation.invalidation_digest);
    put_u64(&mut out, 184, invalidation.target_address_space_incarnation);
    out[192..256].copy_from_slice(&invalidation.reserved0);
    out
}

pub fn decode_execution_lifecycle_invalidation_v1(
    bytes: &[u8; 256],
) -> ExecutionLifecycleInvalidationV1 {
    let mut reserved0 = [0u8; 64];
    reserved0.copy_from_slice(&bytes[192..256]);
    ExecutionLifecycleInvalidationV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        event_kind: get_u16(bytes, 4),
        last_complete_transition: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        target_disposition: get_u16(bytes, 10),
        reason: get_u16(bytes, 12),
        audience_mask: get_u16(bytes, 14),
        slot_index: get_u32(bytes, 16),
        target_pid: get_u32(bytes, 20),
        creator_pid: get_u32(bytes, 24),
        endpoint_pid: get_u32(bytes, 28),
        slot_generation: get_u64(bytes, 32),
        binding_generation: get_u64(bytes, 40),
        endpoint_delivery_generation: get_u64(bytes, 48),
        creator_delivery_generation: get_u64(bytes, 56),
        invalidation_generation: get_u64(bytes, 64),
        target_root: get_u64(bytes, 72),
        target_address_revision: get_u64(bytes, 80),
        offer_digest: get_digest(bytes, 88),
        permit_digest: get_digest(bytes, 120),
        invalidation_digest: get_digest(bytes, 152),
        target_address_space_incarnation: get_u64(bytes, 184),
        reserved0,
    }
}

pub fn encode_execution_lifecycle_creator_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
) -> [u8; 512] {
    let mut out = [0u8; 512];
    put_u16(&mut out, 0, event.version);
    put_u16(&mut out, 2, event.size);
    put_u16(&mut out, 4, event.event_kind);
    put_u16(&mut out, 6, event.operation);
    out[8] = event.acceptance_eligible;
    out[9] = event.release_proof;
    out[10..16].copy_from_slice(&event.reserved0);
    put_u32(&mut out, 16, event.slot_index);
    put_u32(&mut out, 20, event.target_pid);
    put_u32(&mut out, 24, event.endpoint_pid);
    put_u32(&mut out, 28, event.creator_pid);
    put_u64(&mut out, 32, event.slot_generation);
    put_u64(&mut out, 40, event.binding_generation);
    put_u64(&mut out, 48, event.creator_delivery_generation);
    put_u64(&mut out, 56, event.event_sequence);
    put_u32(&mut out, 64, event.payload_len);
    put_u32(&mut out, 68, event.reserved1);
    put_digest(&mut out, 72, event.event_digest);
    out[104..128].copy_from_slice(&event.reserved2);
    out[128..512].copy_from_slice(&event.body);
    out
}

pub fn encode_execution_lifecycle_creator_ack_v1(
    ack: &ExecutionLifecycleCreatorAckV1,
) -> [u8; 256] {
    let mut out = [0u8; 256];
    put_u16(&mut out, 0, ack.version);
    put_u16(&mut out, 2, ack.size);
    put_u16(&mut out, 4, ack.ack_kind);
    put_u16(&mut out, 6, ack.operation);
    out[8] = ack.acceptance_eligible;
    out[9] = ack.release_proof;
    out[10..16].copy_from_slice(&ack.reserved0);
    put_u32(&mut out, 16, ack.slot_index);
    put_u32(&mut out, 20, ack.target_pid);
    put_u32(&mut out, 24, ack.creator_pid);
    put_u32(&mut out, 28, ack.endpoint_pid);
    put_u64(&mut out, 32, ack.slot_generation);
    put_u64(&mut out, 40, ack.binding_generation);
    put_u64(&mut out, 48, ack.creator_delivery_generation);
    put_u64(&mut out, 56, ack.endpoint_delivery_generation);
    put_digest(&mut out, 64, ack.creator_event_digest);
    put_digest(&mut out, 96, ack.ack_digest);
    out[128..256].copy_from_slice(&ack.reserved1);
    out
}

macro_rules! digest_record {
    ($fn_name:ident, $ty:ty, $encoder:ident, $digest_field:ident, $domain:ident) => {
        pub fn $fn_name(record: &$ty, context: &ExecutionLifecycleDigestContextV1) -> Digest256 {
            let mut canonical = *record;
            canonical.$digest_field = Digest256::zero();
            digest_eld1_v1($domain, &$encoder(&canonical), context)
        }
    };
}

digest_record!(
    execution_lifecycle_policy_envelope_digest_v1,
    ExecutionLifecyclePolicyEnvelopeV1,
    encode_execution_lifecycle_policy_envelope_v1,
    envelope_digest,
    EXECUTION_LIFECYCLE_POLICY_ENVELOPE_DOMAIN_V1
);

pub fn execution_lifecycle_offer_digest_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
    context: &ExecutionLifecycleDigestContextV1,
) -> Digest256 {
    digest_eld1_v1(
        EXECUTION_LIFECYCLE_OFFER_DOMAIN_V1,
        &encode_execution_lifecycle_offer_submit_v1(offer),
        context,
    )
}

digest_record!(
    execution_lifecycle_mechanism_receipt_digest_v1,
    ExecutionLifecycleMechanismReceiptV1,
    encode_execution_lifecycle_mechanism_receipt_v1,
    receipt_digest,
    EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_endpoint_event_digest_v1,
    ExecutionLifecycleEndpointEventV1,
    encode_execution_lifecycle_endpoint_event_v1,
    event_digest,
    EXECUTION_LIFECYCLE_ENDPOINT_EVENT_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_mechanism_plan_envelope_digest_v1,
    ExecutionLifecycleMechanismPlanEnvelopeV1,
    encode_execution_lifecycle_mechanism_plan_envelope_v1,
    envelope_digest,
    EXECUTION_LIFECYCLE_MECHANISM_PLAN_ENVELOPE_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_endpoint_decision_digest_v1,
    ExecutionLifecycleEndpointDecisionV1,
    encode_execution_lifecycle_endpoint_decision_v1,
    decision_digest,
    EXECUTION_LIFECYCLE_ENDPOINT_DECISION_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_permit_digest_v1,
    ExecutionLifecyclePermitSelectorV1,
    encode_execution_lifecycle_permit_selector_v1,
    permit_digest,
    EXECUTION_LIFECYCLE_PERMIT_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_admitted_receipt_digest_v1,
    ExecutionLifecycleAdmittedReceiptV1,
    encode_execution_lifecycle_admitted_receipt_v1,
    receipt_digest,
    EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_invalidation_digest_v1,
    ExecutionLifecycleInvalidationV1,
    encode_execution_lifecycle_invalidation_v1,
    invalidation_digest,
    EXECUTION_LIFECYCLE_INVALIDATION_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_creator_event_digest_v1,
    ExecutionLifecycleCreatorEventV1,
    encode_execution_lifecycle_creator_event_v1,
    event_digest,
    EXECUTION_LIFECYCLE_CREATOR_EVENT_DOMAIN_V1
);
digest_record!(
    execution_lifecycle_creator_ack_digest_v1,
    ExecutionLifecycleCreatorAckV1,
    encode_execution_lifecycle_creator_ack_v1,
    ack_digest,
    EXECUTION_LIFECYCLE_CREATOR_ACK_DOMAIN_V1
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_lifecycle::{
        EXECUTION_LIFECYCLE_ABI_VERSION_V1, ExecutionLifecycleDigestLaneV1,
        ExecutionLifecycleDigestRecordKindV1, ExecutionLifecycleOperationV1,
    };

    const fn dynamic_pid(dynamic_ordinal: u32, generation: u32) -> u32 {
        (generation << crate::proc::PID_INDEX_BITS_V1)
            | (crate::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 + dynamic_ordinal)
    }

    fn context(kind: ExecutionLifecycleDigestRecordKindV1) -> ExecutionLifecycleDigestContextV1 {
        ExecutionLifecycleDigestContextV1 {
            abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            lane: ExecutionLifecycleDigestLaneV1::Creator as u16,
            record_kind: kind as u16,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            slot_index: u32::MAX,
            current_pid: 1,
            target_pid: dynamic_pid(2, 1),
            creator_pid: 1,
            endpoint_pid: dynamic_pid(3, 1),
            binding_generation: 1,
            outer_digest: Digest256::from_bytes([0x31; 32]),
            secondary_outer_digest: Digest256::from_bytes([0x41; 32]),
            ..ExecutionLifecycleDigestContextV1::default()
        }
    }

    #[test]
    fn canonical_encoder_is_architecture_independent_and_self_digest_zeroed() {
        let mut permit = ExecutionLifecyclePermitSelectorV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: 128,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            slot_index: 1,
            creator_pid: 1,
            target_pid: dynamic_pid(2, 1),
            endpoint_pid: dynamic_pid(3, 1),
            slot_generation: 2,
            binding_generation: 3,
            endpoint_delivery_generation: 4,
            permit_generation: 5,
            creator_delivery_generation: 6,
            offer_digest: Digest256::from_bytes([0x51; 32]),
            permit_digest: Digest256::from_bytes([0x61; 32]),
            ..ExecutionLifecyclePermitSelectorV1::default()
        };
        let ctx = context(ExecutionLifecycleDigestRecordKindV1::PermitSelector);
        let first = execution_lifecycle_permit_digest_v1(&permit, &ctx);
        permit.permit_digest = Digest256::from_bytes([0x71; 32]);
        assert_eq!(first, execution_lifecycle_permit_digest_v1(&permit, &ctx));
        assert_ne!(first, Digest256::zero());
        assert_eq!(
            encode_execution_lifecycle_permit_selector_v1(&permit).len(),
            128
        );
    }

    #[test]
    fn descriptor_handoff_and_ack_share_one_canonical_wire_and_fail_closed() {
        let endpoint_pid = dynamic_pid(3, 1);
        let directory_owner_pid = dynamic_pid(4, 1);
        let descriptor = ExecutionLifecycleEndpointDescriptorV1 {
            version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1,
            endpoint_pid,
            object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
            binding_generation: 7,
            endpoint_role_digest: Digest256::from_bytes([0x21; 32]),
            binding_digest: Digest256::from_bytes([0x31; 32]),
            ..ExecutionLifecycleEndpointDescriptorV1::default()
        };
        let mut handoff = LifecycleEndpointDescriptorHandoffV1 {
            version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            request_sender_pid: endpoint_pid,
            directory_owner_pid,
            handoff_generation: 11,
            directory_generation: 13,
            descriptor,
            handoff_digest: Digest256::zero(),
            reserved1: [0; 104],
        };
        handoff.handoff_digest = execution_lifecycle_descriptor_handoff_digest_v1(&handoff);
        assert!(validate_lifecycle_endpoint_descriptor_handoff_v1(&handoff).is_ok());
        let wire = encode_lifecycle_endpoint_descriptor_handoff_v1(&handoff);
        assert_eq!(
            decode_lifecycle_endpoint_descriptor_handoff_v1(&wire),
            Ok(handoff)
        );

        let ack = build_lifecycle_endpoint_descriptor_handoff_ack_v1(&handoff, directory_owner_pid)
            .expect("exact directory owner builds ACK");
        let ack_wire = encode_lifecycle_endpoint_descriptor_handoff_ack_v1(&ack);
        assert_eq!(
            decode_lifecycle_endpoint_descriptor_handoff_ack_v1(&handoff, &ack_wire),
            Ok(ack)
        );

        let mut changed = handoff;
        changed.directory_generation += 1;
        assert_eq!(
            validate_lifecycle_endpoint_descriptor_handoff_v1(&changed),
            Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidHandoff)
        );
        let mut changed_ack = ack;
        changed_ack.handoff_generation += 1;
        assert_eq!(
            validate_lifecycle_endpoint_descriptor_handoff_ack_v1(&handoff, &changed_ack),
            Err(ExecutionLifecycleDescriptorHandoffValidationErrorV1::InvalidAck)
        );
    }
}

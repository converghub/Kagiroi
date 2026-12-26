//! Policy-free execution-creation transaction records.
//!
//! These copyable records bind mechanism identity only. They do not carry
//! Linux TGID, parent, process-group, clone, wait, signal, or set-tid policy,
//! and copying one never grants creation or scheduling authority.

use core::mem::size_of;

use crate::proof::{Correlation128, Digest256};

pub const EXECUTION_CREATION_ABI_VERSION_V1: u16 = 1;
pub const EXECUTION_CREATION_ROOT_ALIGNMENT_V1: u64 = 4096;
/// Dynamic creation whose run admission is consumed by the creator without an
/// execution-lifecycle endpoint.
pub const EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1: u32 = 1;
/// Dynamic creation whose run admission consumes one exact lifecycle permit.
pub const EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1: u32 = 2;

#[inline]
pub const fn execution_creation_admission_class_is_exact_v1(flags: u32) -> bool {
    matches!(
        flags,
        EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
            | EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
    )
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionCreationPhaseV1 {
    #[default]
    Invalid = 0,
    CreatingClosed = 1,
    PreparedClosed = 2,
    CommittingClosed = 3,
    CommittedDormant = 4,
    Invalidated = 5,
    QuarantinedClosed = 6,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionCreationInvalidationReasonV1 {
    #[default]
    Invalid = 0,
    ExplicitRevoke = 1,
    InitiatorLost = 2,
    EndpointBindingSuperseded = 3,
    ResourcePreparationRejected = 4,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionCreationQuarantineReasonV1 {
    #[default]
    Invalid = 0,
    IdentityDrift = 1,
    ReorderedTransition = 2,
    OwnerCustodyLost = 3,
    PartialTransition = 4,
    UnknownOutcome = 5,
    /// The Kernel rotated the exact spawn-endpoint generation that authorized
    /// this still-open creation. The transaction is permanently closed before
    /// a token for the replacement generation can be published.
    EndpointLeaseInvalidated = 6,
}

/// Complete mechanism identity for one nonwrapping creation transaction.
///
/// `target_pid`, `initiator_pid`, and `endpoint_pid` are complete
/// generation-tagged Kagiroi PIDs. `target_address_revision` binds the
/// Proc-owned universal execution-address identity; it does not require or
/// imply an optional MappingLease. `registration_nonce` and
/// `registration_digest` are opaque commitments prepared outside the Kernel;
/// the Kernel binds their bytes without interpreting policy.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutionCreationBindingV1 {
    pub version: u16,
    pub size: u16,
    /// Exactly one `EXECUTION_CREATION_ADMISSION_*_V1` class.
    pub flags: u32,
    pub transaction_generation: u64,
    pub target_pid: u32,
    pub initiator_pid: u32,
    pub target_root: u64,
    pub target_address_revision: u64,
    pub endpoint_pid: u32,
    /// V1 accepts zero only.
    pub reserved0: u32,
    pub endpoint_binding_generation: u64,
    pub registration_nonce: Correlation128,
    pub registration_digest: Digest256,
}

impl core::fmt::Debug for ExecutionCreationBindingV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ExecutionCreationBindingV1")
            .field("version", &self.version)
            .field("flags", &self.flags)
            .field("transaction_generation", &self.transaction_generation)
            .field("target_pid", &self.target_pid)
            .field("initiator_pid", &self.initiator_pid)
            .field("target_address_revision", &self.target_address_revision)
            .field("endpoint_pid", &self.endpoint_pid)
            .field(
                "endpoint_binding_generation",
                &self.endpoint_binding_generation,
            )
            .finish_non_exhaustive()
    }
}

impl ExecutionCreationBindingV1 {
    pub fn is_structurally_valid(&self) -> bool {
        validate_execution_creation_binding_v1(self).is_ok()
    }
}

/// Structured, diagnostic-only result of exact pre-final revocation.
///
/// This record can never establish acceptance or release proof. The retained
/// non-Copy Kernel invalidation owner is required to clear the exact slot.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutionCreationInvalidationV1 {
    pub version: u16,
    pub size: u16,
    pub phase: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    /// V1 accepts zero only.
    pub reserved0: u8,
    pub binding: ExecutionCreationBindingV1,
    pub reason: u32,
    /// V1 accepts zero only.
    pub reserved1: u32,
}

impl core::fmt::Debug for ExecutionCreationInvalidationV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ExecutionCreationInvalidationV1")
            .field("version", &self.version)
            .field("phase", &self.phase)
            .field("acceptance_eligible", &self.acceptance_eligible)
            .field("release_proof", &self.release_proof)
            .field("binding", &self.binding)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

impl ExecutionCreationInvalidationV1 {
    pub const fn is_non_acceptance(&self) -> bool {
        self.acceptance_eligible == 0 && self.release_proof == 0
    }

    pub const fn phase(&self) -> ExecutionCreationPhaseV1 {
        match self.phase {
            5 => ExecutionCreationPhaseV1::Invalidated,
            _ => ExecutionCreationPhaseV1::Invalid,
        }
    }
}

/// Structured fail-closed record retained for an uncertain transaction.
///
/// Quarantine cannot be reset or accepted by this ABI. The record is a
/// diagnostic mechanism observation only; copying it grants no recovery,
/// creation, scheduling, or release authority.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutionCreationQuarantineV1 {
    pub version: u16,
    pub size: u16,
    pub phase: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    /// V1 accepts zero only.
    pub reserved0: u8,
    pub binding: ExecutionCreationBindingV1,
    pub reason: u32,
    /// V1 accepts zero only.
    pub reserved1: u32,
}

impl core::fmt::Debug for ExecutionCreationQuarantineV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ExecutionCreationQuarantineV1")
            .field("version", &self.version)
            .field("phase", &self.phase)
            .field("acceptance_eligible", &self.acceptance_eligible)
            .field("release_proof", &self.release_proof)
            .field("binding", &self.binding)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

impl ExecutionCreationQuarantineV1 {
    pub const fn is_non_acceptance(&self) -> bool {
        self.acceptance_eligible == 0 && self.release_proof == 0
    }

    pub const fn phase(&self) -> ExecutionCreationPhaseV1 {
        match self.phase {
            6 => ExecutionCreationPhaseV1::QuarantinedClosed,
            _ => ExecutionCreationPhaseV1::Invalid,
        }
    }
}

/// Copyable terminal mechanism observation. It is not scheduler authority.
///
/// V1 requires `runnable_admitted == 0`: FINALIZE closes the transaction in a
/// dormant state and cannot enqueue, wake, dispatch, or otherwise make the
/// target runnable.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutionCreationCommittedDormantV1 {
    pub version: u16,
    pub size: u16,
    pub phase: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    /// V1 accepts zero only.
    pub reserved0: u8,
    pub binding: ExecutionCreationBindingV1,
    pub runnable_admitted: u8,
    /// V1 accepts zero only.
    pub reserved1: [u8; 7],
}

impl core::fmt::Debug for ExecutionCreationCommittedDormantV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ExecutionCreationCommittedDormantV1")
            .field("version", &self.version)
            .field("phase", &self.phase)
            .field("acceptance_eligible", &self.acceptance_eligible)
            .field("release_proof", &self.release_proof)
            .field("binding", &self.binding)
            .field("runnable_admitted", &self.runnable_admitted)
            .finish_non_exhaustive()
    }
}

impl ExecutionCreationCommittedDormantV1 {
    pub const fn is_non_acceptance(&self) -> bool {
        self.acceptance_eligible == 0 && self.release_proof == 0
    }

    pub const fn is_dormant(&self) -> bool {
        self.phase == ExecutionCreationPhaseV1::CommittedDormant as u8
            && self.runnable_admitted == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCreationValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    UnknownFlags,
    NonZeroReserved,
    ZeroTransactionGeneration,
    InvalidTargetPid,
    InvalidInitiatorPid,
    InvalidEndpointPid,
    AliasedExecutionIdentity,
    ZeroTargetRoot,
    MisalignedTargetRoot,
    ZeroTargetAddressRevision,
    ZeroEndpointBindingGeneration,
    ZeroRegistrationNonce,
    ZeroRegistrationDigest,
    InvalidPhase,
    AcceptanceFlagsSet,
    InvalidInvalidationReason,
    InvalidQuarantineReason,
    RunnableAdmissionSet,
}

pub const EXECUTION_CREATION_BINDING_SIZE_V1: u16 = size_of::<ExecutionCreationBindingV1>() as u16;
pub const EXECUTION_CREATION_INVALIDATION_SIZE_V1: u16 =
    size_of::<ExecutionCreationInvalidationV1>() as u16;
pub const EXECUTION_CREATION_QUARANTINE_SIZE_V1: u16 =
    size_of::<ExecutionCreationQuarantineV1>() as u16;
pub const EXECUTION_CREATION_COMMITTED_DORMANT_SIZE_V1: u16 =
    size_of::<ExecutionCreationCommittedDormantV1>() as u16;

pub fn validate_execution_creation_binding_v1(
    binding: &ExecutionCreationBindingV1,
) -> Result<(), ExecutionCreationValidationErrorV1> {
    if binding.version != EXECUTION_CREATION_ABI_VERSION_V1 {
        return Err(ExecutionCreationValidationErrorV1::UnsupportedVersion);
    }
    if binding.size != EXECUTION_CREATION_BINDING_SIZE_V1 {
        return Err(ExecutionCreationValidationErrorV1::InvalidSize);
    }
    if !execution_creation_admission_class_is_exact_v1(binding.flags) {
        return Err(ExecutionCreationValidationErrorV1::UnknownFlags);
    }
    if binding.reserved0 != 0 {
        return Err(ExecutionCreationValidationErrorV1::NonZeroReserved);
    }
    if binding.transaction_generation == 0 {
        return Err(ExecutionCreationValidationErrorV1::ZeroTransactionGeneration);
    }
    if !crate::proc::is_dynamic_pid_v1(binding.target_pid) {
        return Err(ExecutionCreationValidationErrorV1::InvalidTargetPid);
    }
    if !is_exact_execution_participant_pid_v1(binding.initiator_pid) {
        return Err(ExecutionCreationValidationErrorV1::InvalidInitiatorPid);
    }
    if !is_exact_execution_participant_pid_v1(binding.endpoint_pid) {
        return Err(ExecutionCreationValidationErrorV1::InvalidEndpointPid);
    }
    if binding.target_pid == binding.initiator_pid || binding.target_pid == binding.endpoint_pid {
        return Err(ExecutionCreationValidationErrorV1::AliasedExecutionIdentity);
    }
    if binding.target_root == 0 {
        return Err(ExecutionCreationValidationErrorV1::ZeroTargetRoot);
    }
    if binding.target_root % EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0 {
        return Err(ExecutionCreationValidationErrorV1::MisalignedTargetRoot);
    }
    if binding.target_address_revision == 0 {
        return Err(ExecutionCreationValidationErrorV1::ZeroTargetAddressRevision);
    }
    if binding.endpoint_binding_generation == 0 {
        return Err(ExecutionCreationValidationErrorV1::ZeroEndpointBindingGeneration);
    }
    if binding.registration_nonce.is_zero() {
        return Err(ExecutionCreationValidationErrorV1::ZeroRegistrationNonce);
    }
    if binding.registration_digest.is_zero() {
        return Err(ExecutionCreationValidationErrorV1::ZeroRegistrationDigest);
    }
    Ok(())
}

fn is_exact_execution_participant_pid_v1(pid: u32) -> bool {
    crate::proc::exact_pid_identity_is_valid_v1(pid)
}

pub fn validate_execution_creation_invalidation_v1(
    invalidation: &ExecutionCreationInvalidationV1,
) -> Result<(), ExecutionCreationValidationErrorV1> {
    if invalidation.version != EXECUTION_CREATION_ABI_VERSION_V1 {
        return Err(ExecutionCreationValidationErrorV1::UnsupportedVersion);
    }
    if invalidation.size != EXECUTION_CREATION_INVALIDATION_SIZE_V1 {
        return Err(ExecutionCreationValidationErrorV1::InvalidSize);
    }
    if invalidation.phase != ExecutionCreationPhaseV1::Invalidated as u8 {
        return Err(ExecutionCreationValidationErrorV1::InvalidPhase);
    }
    if !invalidation.is_non_acceptance() {
        return Err(ExecutionCreationValidationErrorV1::AcceptanceFlagsSet);
    }
    if invalidation.reserved0 != 0 || invalidation.reserved1 != 0 {
        return Err(ExecutionCreationValidationErrorV1::NonZeroReserved);
    }
    validate_execution_creation_binding_v1(&invalidation.binding)?;
    if !matches!(
        invalidation.reason,
        x if x == ExecutionCreationInvalidationReasonV1::ExplicitRevoke as u32
            || x == ExecutionCreationInvalidationReasonV1::InitiatorLost as u32
            || x == ExecutionCreationInvalidationReasonV1::EndpointBindingSuperseded as u32
            || x == ExecutionCreationInvalidationReasonV1::ResourcePreparationRejected as u32
    ) {
        return Err(ExecutionCreationValidationErrorV1::InvalidInvalidationReason);
    }
    Ok(())
}

pub fn validate_execution_creation_committed_dormant_v1(
    committed: &ExecutionCreationCommittedDormantV1,
) -> Result<(), ExecutionCreationValidationErrorV1> {
    if committed.version != EXECUTION_CREATION_ABI_VERSION_V1 {
        return Err(ExecutionCreationValidationErrorV1::UnsupportedVersion);
    }
    if committed.size != EXECUTION_CREATION_COMMITTED_DORMANT_SIZE_V1 {
        return Err(ExecutionCreationValidationErrorV1::InvalidSize);
    }
    if committed.phase != ExecutionCreationPhaseV1::CommittedDormant as u8 {
        return Err(ExecutionCreationValidationErrorV1::InvalidPhase);
    }
    if !committed.is_non_acceptance() {
        return Err(ExecutionCreationValidationErrorV1::AcceptanceFlagsSet);
    }
    if committed.reserved0 != 0 || committed.reserved1 != [0; 7] {
        return Err(ExecutionCreationValidationErrorV1::NonZeroReserved);
    }
    validate_execution_creation_binding_v1(&committed.binding)?;
    if committed.runnable_admitted != 0 {
        return Err(ExecutionCreationValidationErrorV1::RunnableAdmissionSet);
    }
    Ok(())
}

pub fn validate_execution_creation_quarantine_v1(
    quarantine: &ExecutionCreationQuarantineV1,
) -> Result<(), ExecutionCreationValidationErrorV1> {
    if quarantine.version != EXECUTION_CREATION_ABI_VERSION_V1 {
        return Err(ExecutionCreationValidationErrorV1::UnsupportedVersion);
    }
    if quarantine.size != EXECUTION_CREATION_QUARANTINE_SIZE_V1 {
        return Err(ExecutionCreationValidationErrorV1::InvalidSize);
    }
    if quarantine.phase != ExecutionCreationPhaseV1::QuarantinedClosed as u8 {
        return Err(ExecutionCreationValidationErrorV1::InvalidPhase);
    }
    if !quarantine.is_non_acceptance() {
        return Err(ExecutionCreationValidationErrorV1::AcceptanceFlagsSet);
    }
    if quarantine.reserved0 != 0 || quarantine.reserved1 != 0 {
        return Err(ExecutionCreationValidationErrorV1::NonZeroReserved);
    }
    validate_execution_creation_binding_v1(&quarantine.binding)?;
    if !matches!(
        quarantine.reason,
        x if x == ExecutionCreationQuarantineReasonV1::IdentityDrift as u32
            || x == ExecutionCreationQuarantineReasonV1::ReorderedTransition as u32
            || x == ExecutionCreationQuarantineReasonV1::OwnerCustodyLost as u32
            || x == ExecutionCreationQuarantineReasonV1::PartialTransition as u32
            || x == ExecutionCreationQuarantineReasonV1::UnknownOutcome as u32
            || x == ExecutionCreationQuarantineReasonV1::EndpointLeaseInvalidated as u32
    ) {
        return Err(ExecutionCreationValidationErrorV1::InvalidQuarantineReason);
    }
    Ok(())
}

const _: [(); 104] = [(); size_of::<ExecutionCreationBindingV1>()];
const _: [(); 120] = [(); size_of::<ExecutionCreationInvalidationV1>()];
const _: [(); 120] = [(); size_of::<ExecutionCreationQuarantineV1>()];
const _: [(); 120] = [(); size_of::<ExecutionCreationCommittedDormantV1>()];

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    fn pid(slot: u32, generation: u32) -> u32 {
        (generation << crate::proc::PID_INDEX_BITS_V1) | slot
    }

    fn binding() -> ExecutionCreationBindingV1 {
        ExecutionCreationBindingV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_BINDING_SIZE_V1,
            flags: EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            transaction_generation: 7,
            target_pid: pid(9, 4),
            initiator_pid: 1,
            target_root: 0x4000,
            target_address_revision: 11,
            endpoint_pid: 2,
            endpoint_binding_generation: 13,
            registration_nonce: Correlation128::from_bytes([0x5a; 16]),
            registration_digest: Digest256::from_bytes([0xa5; 32]),
            ..ExecutionCreationBindingV1::default()
        }
    }

    #[test]
    fn bindings_and_outcomes_refuse_drift_and_acceptance_claims() {
        type E = ExecutionCreationValidationErrorV1;
        assert_eq!(validate_execution_creation_binding_v1(&binding()), Ok(()));
        let cases: [(fn(&mut ExecutionCreationBindingV1), E); 15] = [
            (|b| b.version += 1, E::UnsupportedVersion),
            (|b| b.size -= 1, E::InvalidSize),
            (|b| b.flags = 0, E::UnknownFlags),
            (|b| b.flags = 3, E::UnknownFlags),
            (|b| b.reserved0 = 1, E::NonZeroReserved),
            (
                |b| b.transaction_generation = 0,
                E::ZeroTransactionGeneration,
            ),
            (
                |b| b.target_pid &= crate::proc::PID_SLOT_MASK_V1,
                E::InvalidTargetPid,
            ),
            (|b| b.initiator_pid = pid(0, 1), E::InvalidInitiatorPid),
            (|b| b.endpoint_pid = 1 << 31, E::InvalidEndpointPid),
            (
                |b| b.endpoint_pid = b.target_pid,
                E::AliasedExecutionIdentity,
            ),
            (|b| b.target_root += 1, E::MisalignedTargetRoot),
            (
                |b| b.target_address_revision = 0,
                E::ZeroTargetAddressRevision,
            ),
            (
                |b| b.endpoint_binding_generation = 0,
                E::ZeroEndpointBindingGeneration,
            ),
            (
                |b| b.registration_nonce = Correlation128::zero(),
                E::ZeroRegistrationNonce,
            ),
            (
                |b| b.registration_digest = Digest256::zero(),
                E::ZeroRegistrationDigest,
            ),
        ];
        for (mutate, error) in cases {
            let mut altered = binding();
            mutate(&mut altered);
            assert_eq!(validate_execution_creation_binding_v1(&altered), Err(error));
        }

        let dormant = ExecutionCreationCommittedDormantV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_COMMITTED_DORMANT_SIZE_V1,
            phase: ExecutionCreationPhaseV1::CommittedDormant as u8,
            binding: binding(),
            ..Default::default()
        };
        assert_eq!(
            validate_execution_creation_committed_dormant_v1(&dormant),
            Ok(())
        );
        let cases: [(fn(&mut ExecutionCreationCommittedDormantV1), E); 3] = [
            (|d| d.acceptance_eligible = 1, E::AcceptanceFlagsSet),
            (|d| d.release_proof = 1, E::AcceptanceFlagsSet),
            (|d| d.runnable_admitted = 1, E::RunnableAdmissionSet),
        ];
        for (mutate, error) in cases {
            let mut altered = dormant;
            mutate(&mut altered);
            assert_eq!(
                validate_execution_creation_committed_dormant_v1(&altered),
                Err(error)
            );
        }

        let quarantine = ExecutionCreationQuarantineV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_QUARANTINE_SIZE_V1,
            phase: ExecutionCreationPhaseV1::QuarantinedClosed as u8,
            binding: binding(),
            reason: ExecutionCreationQuarantineReasonV1::OwnerCustodyLost as u32,
            ..Default::default()
        };
        assert_eq!(
            validate_execution_creation_quarantine_v1(&quarantine),
            Ok(())
        );
        let cases: [(fn(&mut ExecutionCreationQuarantineV1), E); 3] = [
            (|q| q.acceptance_eligible = 1, E::AcceptanceFlagsSet),
            (|q| q.release_proof = 1, E::AcceptanceFlagsSet),
            (|q| q.reason = u32::MAX, E::InvalidQuarantineReason),
        ];
        for (mutate, error) in cases {
            let mut altered = quarantine;
            mutate(&mut altered);
            assert_eq!(
                validate_execution_creation_quarantine_v1(&altered),
                Err(error)
            );
        }
    }

    #[test]
    fn debug_output_names_no_root_or_registration_commitment() {
        let binding = binding();
        let invalidation = ExecutionCreationInvalidationV1 {
            binding,
            ..Default::default()
        };
        let quarantine = ExecutionCreationQuarantineV1 {
            binding,
            ..Default::default()
        };
        let dormant = ExecutionCreationCommittedDormantV1 {
            binding,
            ..Default::default()
        };
        for debug in [
            format!("{binding:?}"),
            format!("{invalidation:?}"),
            format!("{quarantine:?}"),
            format!("{dormant:?}"),
        ] {
            assert!(debug.contains("transaction_generation: 7"));
            for hidden in [
                "target_root",
                "registration_nonce",
                "registration_digest",
                "reserved",
            ] {
                assert!(!debug.contains(hidden), "{hidden}: {debug}");
            }
        }
    }
}

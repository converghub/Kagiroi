//! Fixed, architecture-neutral execution-creation transaction mechanism.
//!
//! This module owns only exact creation identity and a bounded state machine.
//! Architecture adapters retain the non-Copy owners that justify each
//! transition; Linux policy, retry, timeout, and text-log fallback stay out of
//! the Kernel.

use crate::sync::Mutex;
use abi::execution_creation::{
    EXECUTION_CREATION_ABI_VERSION_V1, EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
    EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1, EXECUTION_CREATION_BINDING_SIZE_V1,
    EXECUTION_CREATION_COMMITTED_DORMANT_SIZE_V1, EXECUTION_CREATION_INVALIDATION_SIZE_V1,
    EXECUTION_CREATION_QUARANTINE_SIZE_V1, ExecutionCreationBindingV1,
    ExecutionCreationCommittedDormantV1, ExecutionCreationInvalidationReasonV1,
    ExecutionCreationInvalidationV1, ExecutionCreationPhaseV1, ExecutionCreationQuarantineReasonV1,
    ExecutionCreationQuarantineV1, validate_execution_creation_binding_v1,
    validate_execution_creation_committed_dormant_v1, validate_execution_creation_quarantine_v1,
};
use abi::proof::{Correlation128, Digest256};
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
use crate::execution_lifecycle as execution_lifecycle_contract;
#[cfg(not(test))]
use crate::sched::execution_lifecycle as execution_lifecycle_contract;

/// Exact, authority-free comparison between the retained dynamic creation
/// identity and the projection borrowed from a live non-Copy lifecycle commit
/// claim. This function neither creates nor consumes either owner.
pub(crate) fn dynamic_initial_image_matches_lifecycle_commit_v1(
    binding: ExecutionCreationBindingV1,
    projection: execution_lifecycle_contract::ExecutionLifecycleCommitProjectionV1,
) -> bool {
    let permit = projection.permit;
    validate_execution_creation_binding_v1(&binding).is_ok()
        && binding.flags == EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
        && permit.operation
            == abi::execution_lifecycle::ExecutionLifecycleOperationV1::InitialProcess
        && permit.creator_pid == binding.initiator_pid
        && permit.target_pid == binding.target_pid
        && projection.creation_endpoint_pid == binding.endpoint_pid
        && projection.creation_endpoint_binding_generation == binding.endpoint_binding_generation
        // The creation endpoint and lifecycle endpoint have distinct custody.
        // The latter remains bound by the non-Copy lifecycle claim.
        && abi::proc::exact_pid_identity_is_valid_v1(permit.endpoint_pid)
        && permit.endpoint_pid != permit.creator_pid
        && permit.endpoint_pid != permit.target_pid
        && permit.binding_generation != 0
        && projection.target_pid == binding.target_pid
        && projection.target_root == binding.target_root
        && projection.target_address_space_incarnation != 0
        && projection.target_address_revision == binding.target_address_revision
        && projection.creation_transaction_generation == binding.transaction_generation
        && projection.creation_registration_nonce == binding.registration_nonce
        && projection.creation_registration_digest == binding.registration_digest
        && permit.slot_generation != 0
        && permit.endpoint_delivery_generation != 0
        && permit.permit_generation != 0
        && permit.creator_delivery_generation != 0
        && projection.admitted_mirror_generation != 0
        && !permit.offer_digest.is_zero()
        && !permit.permit_digest.is_zero()
        && !permit.acceptance_eligible
        && !permit.release_proof
        && !projection.acceptance_eligible
        && !projection.release_proof
}

/// Exact revalidation for the dynamic `LocalDirect` owner chain.
///
/// The admission class remains part of the canonical binding throughout the
/// transaction. Reinterpreting it as class-free or EndpointBound would cross
/// the disjoint authority boundary.
pub(crate) fn dynamic_local_initial_image_binding_matches_admission_v1(
    binding: ExecutionCreationBindingV1,
    admission_generation: u64,
) -> bool {
    if binding.flags != EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
        || admission_generation == 0
        || admission_generation != binding.transaction_generation
    {
        return false;
    }
    validate_execution_creation_binding_v1(&binding).is_ok()
}

/// What the record of an unfinished creation says when its program is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreationRecordAtTeardownV1 {
    Empty,
    Quarantined {
        pid: u32,
    },
    /// A creator is taking its unpublished program back. It holds the mark,
    /// asked for this teardown, and clears the mark after it.
    TakenBack {
        pid: u32,
    },
    Other,
}

/// Who finishes such a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreationRecordAfterTeardownV1 {
    NothingLeft,
    RetireQuarantine,
    LeftToItsOwner,
    Contradiction,
}

/// Advance one held creation teardown. Refusal before retirement returns
/// the entire linear owner to its slot. Only an actual receipt, never
/// contention, lets the caller continue to the absence and ACK checks.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn advance_reconciliation<Owner, Receipt>(
    owner: Owner,
    teardown: impl FnOnce(&Owner) -> Option<Receipt>,
    retain: impl FnOnce(Owner),
) -> Option<(Owner, Receipt)> {
    match teardown(&owner) {
        Some(receipt) => Some((owner, receipt)),
        None => {
            retain(owner);
            None
        }
    }
}

/// A teardown finishes what nobody holds any more. The mark of a creator that
/// takes its program back is not a contradiction: read as one, it stopped the
/// whole machine the first time such a teardown went through (12-24).
pub(crate) const fn creation_record_after_teardown(
    record: CreationRecordAtTeardownV1,
    target_pid: u32,
) -> CreationRecordAfterTeardownV1 {
    use CreationRecordAfterTeardownV1 as After;
    match record {
        CreationRecordAtTeardownV1::Empty => After::NothingLeft,
        CreationRecordAtTeardownV1::Quarantined { pid } if pid == target_pid => {
            After::RetireQuarantine
        }
        CreationRecordAtTeardownV1::TakenBack { pid } if pid == target_pid => After::LeftToItsOwner,
        _ => After::Contradiction,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ExecutionCreationStateV1 {
    #[default]
    Empty,
    Reserving,
    CreatingClosed,
    PreparedClosed,
    CommittingClosed,
    CommittedDormant,
    Invalidating,
    Invalidated,
    Clearing,
    QuarantinedClosed,
}

impl ExecutionCreationStateV1 {
    #[cfg(test)]
    const fn phase(self) -> ExecutionCreationPhaseV1 {
        match self {
            Self::CreatingClosed => ExecutionCreationPhaseV1::CreatingClosed,
            Self::PreparedClosed => ExecutionCreationPhaseV1::PreparedClosed,
            Self::CommittingClosed => ExecutionCreationPhaseV1::CommittingClosed,
            Self::CommittedDormant => ExecutionCreationPhaseV1::CommittedDormant,
            Self::Invalidated => ExecutionCreationPhaseV1::Invalidated,
            Self::QuarantinedClosed => ExecutionCreationPhaseV1::QuarantinedClosed,
            Self::Empty | Self::Reserving | Self::Invalidating | Self::Clearing => {
                ExecutionCreationPhaseV1::Invalid
            }
        }
    }

    const fn is_pre_final(self) -> bool {
        matches!(
            self,
            Self::Reserving
                | Self::CreatingClosed
                | Self::PreparedClosed
                | Self::CommittingClosed
                | Self::Invalidating
                | Self::Clearing
        )
    }
}

/// Copyable mechanism input. This is data, not creation authority.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExecutionCreationIntentV1 {
    pub(crate) admission_class: u32,
    pub(crate) target_pid: u32,
    pub(crate) initiator_pid: u32,
    pub(crate) target_root: u64,
    pub(crate) target_address_revision: u64,
    pub(crate) endpoint_pid: u32,
    pub(crate) endpoint_binding_generation: u64,
    pub(crate) registration_nonce: Correlation128,
    pub(crate) registration_digest: Digest256,
}

impl core::fmt::Debug for ExecutionCreationIntentV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ExecutionCreationIntentV1")
            .field("admission_class", &self.admission_class)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionCreationErrorV1 {
    InvalidIntent,
    TargetSlotOutOfRange,
    TargetSlotBusy,
    GenerationExhausted,
    IdentityDrift,
    ReorderedTransition,
    Replay,
    StaleGeneration,
    Quarantined,
    InvalidInvalidationReason,
}

struct ExecutionCreationSlotInnerV1 {
    state: ExecutionCreationStateV1,
    binding: ExecutionCreationBindingV1,
    invalidation: ExecutionCreationInvalidationV1,
    quarantine: ExecutionCreationQuarantineV1,
    /// Most recently retired quarantine for this finite PID slot. This
    /// diagnostic record is outside the active FSM payload and survives exact
    /// target teardown and later PID-generation reuse.
    last_quarantine: ExecutionCreationQuarantineV1,
    committed: ExecutionCreationCommittedDormantV1,
}

impl ExecutionCreationSlotInnerV1 {
    const fn new() -> Self {
        Self {
            state: ExecutionCreationStateV1::Empty,
            binding: ExecutionCreationBindingV1 {
                version: 0,
                size: 0,
                flags: 0,
                transaction_generation: 0,
                target_pid: 0,
                initiator_pid: 0,
                target_root: 0,
                target_address_revision: 0,
                endpoint_pid: 0,
                reserved0: 0,
                endpoint_binding_generation: 0,
                registration_nonce: Correlation128::zero(),
                registration_digest: Digest256::zero(),
            },
            invalidation: ExecutionCreationInvalidationV1 {
                version: 0,
                size: 0,
                phase: 0,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: 0,
                binding: ExecutionCreationBindingV1 {
                    version: 0,
                    size: 0,
                    flags: 0,
                    transaction_generation: 0,
                    target_pid: 0,
                    initiator_pid: 0,
                    target_root: 0,
                    target_address_revision: 0,
                    endpoint_pid: 0,
                    reserved0: 0,
                    endpoint_binding_generation: 0,
                    registration_nonce: Correlation128::zero(),
                    registration_digest: Digest256::zero(),
                },
                reason: 0,
                reserved1: 0,
            },
            quarantine: ExecutionCreationQuarantineV1 {
                version: 0,
                size: 0,
                phase: 0,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: 0,
                binding: ExecutionCreationBindingV1 {
                    version: 0,
                    size: 0,
                    flags: 0,
                    transaction_generation: 0,
                    target_pid: 0,
                    initiator_pid: 0,
                    target_root: 0,
                    target_address_revision: 0,
                    endpoint_pid: 0,
                    reserved0: 0,
                    endpoint_binding_generation: 0,
                    registration_nonce: Correlation128::zero(),
                    registration_digest: Digest256::zero(),
                },
                reason: 0,
                reserved1: 0,
            },
            last_quarantine: ExecutionCreationQuarantineV1 {
                version: 0,
                size: 0,
                phase: 0,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: 0,
                binding: ExecutionCreationBindingV1 {
                    version: 0,
                    size: 0,
                    flags: 0,
                    transaction_generation: 0,
                    target_pid: 0,
                    initiator_pid: 0,
                    target_root: 0,
                    target_address_revision: 0,
                    endpoint_pid: 0,
                    reserved0: 0,
                    endpoint_binding_generation: 0,
                    registration_nonce: Correlation128::zero(),
                    registration_digest: Digest256::zero(),
                },
                reason: 0,
                reserved1: 0,
            },
            committed: ExecutionCreationCommittedDormantV1 {
                version: 0,
                size: 0,
                phase: 0,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: 0,
                binding: ExecutionCreationBindingV1 {
                    version: 0,
                    size: 0,
                    flags: 0,
                    transaction_generation: 0,
                    target_pid: 0,
                    initiator_pid: 0,
                    target_root: 0,
                    target_address_revision: 0,
                    endpoint_pid: 0,
                    reserved0: 0,
                    endpoint_binding_generation: 0,
                    registration_nonce: Correlation128::zero(),
                    registration_digest: Digest256::zero(),
                },
                runnable_admitted: 0,
                reserved1: [0; 7],
            },
        }
    }

    fn clear_payload(&mut self) {
        self.binding = ExecutionCreationBindingV1::default();
        self.invalidation = ExecutionCreationInvalidationV1::default();
        self.quarantine = ExecutionCreationQuarantineV1::default();
        self.committed = ExecutionCreationCommittedDormantV1::default();
    }
}

struct ExecutionCreationSlotV1 {
    inner: Mutex<ExecutionCreationSlotInnerV1>,
}

impl ExecutionCreationSlotV1 {
    const fn new() -> Self {
        Self {
            inner: Mutex::new(ExecutionCreationSlotInnerV1::new()),
        }
    }
}

fn quarantine_locked(
    inner: &mut ExecutionCreationSlotInnerV1,
    reason: ExecutionCreationQuarantineReasonV1,
) {
    let quarantine = ExecutionCreationQuarantineV1 {
        version: EXECUTION_CREATION_ABI_VERSION_V1,
        size: EXECUTION_CREATION_QUARANTINE_SIZE_V1,
        phase: ExecutionCreationPhaseV1::QuarantinedClosed as u8,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: 0,
        binding: inner.binding,
        reason: reason as u32,
        reserved1: 0,
    };
    // The diagnostic record is complete before the closed state publication.
    inner.quarantine = quarantine;
    inner.state = ExecutionCreationStateV1::QuarantinedClosed;
}

/// Allocation-free creation transaction inventory.
///
/// Deliberately no production instance is declared in this module. Merely
/// constructing this mechanism does not authorize process-table, MappingLease,
/// scheduler, or architecture mutation.
pub(crate) struct ExecutionCreationTransactionsV1<const SLOTS: usize> {
    slots: [ExecutionCreationSlotV1; SLOTS],
    transaction_generation: AtomicU64,
}

impl<const SLOTS: usize> ExecutionCreationTransactionsV1<SLOTS> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { ExecutionCreationSlotV1::new() }; SLOTS],
            transaction_generation: AtomicU64::new(0),
        }
    }

    pub(crate) fn reserve(
        &self,
        intent: ExecutionCreationIntentV1,
    ) -> Result<ExecutionCreationCreatingOwnerV1<'_, SLOTS>, ExecutionCreationErrorV1> {
        let validation_probe = binding_from_intent(intent, 1);
        validate_execution_creation_binding_v1(&validation_probe)
            .map_err(|_| ExecutionCreationErrorV1::InvalidIntent)?;

        // The target PID slot is the sole transaction slot. This structurally
        // excludes concurrent duplicate creation for both an identical PID
        // and a different generation aliasing the same finite PID resource.
        let slot_index = abi::proc::pid_slot_v1(intent.target_pid);
        let target_slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionCreationErrorV1::TargetSlotOutOfRange)?;
        let mut slot = target_slot.inner.lock();
        if slot.state != ExecutionCreationStateV1::Empty {
            return Err(ExecutionCreationErrorV1::TargetSlotBusy);
        }
        slot.state = ExecutionCreationStateV1::Reserving;

        let generation = match self.next_generation() {
            Ok(generation) => generation,
            Err(error) => {
                slot.clear_payload();
                slot.state = ExecutionCreationStateV1::Empty;
                return Err(error);
            }
        };
        let binding = binding_from_intent(intent, generation);
        slot.binding = binding;
        slot.state = ExecutionCreationStateV1::CreatingClosed;
        drop(slot);

        Ok(ExecutionCreationCreatingOwnerV1 {
            transactions: self,
            slot_index,
            binding,
            active: true,
        })
    }

    fn next_generation(&self) -> Result<u64, ExecutionCreationErrorV1> {
        self.transaction_generation
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(1)
            })
            .map(|prior| prior + 1)
            .map_err(|_| ExecutionCreationErrorV1::GenerationExhausted)
    }

    fn transition_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        supplied: ExecutionCreationBindingV1,
        expected: ExecutionCreationStateV1,
        next: ExecutionCreationStateV1,
    ) -> Result<(), ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.binding.transaction_generation != retained.transaction_generation
            || inner.binding.transaction_generation == 0
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::Quarantined);
        }
        if inner.state == ExecutionCreationStateV1::CommittedDormant
            || inner.state == ExecutionCreationStateV1::Invalidated
        {
            return Err(ExecutionCreationErrorV1::Replay);
        }
        if supplied != retained
            || inner.binding != retained
            || validate_execution_creation_binding_v1(&supplied).is_err()
        {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::IdentityDrift,
            );
            return Err(ExecutionCreationErrorV1::IdentityDrift);
        }
        if inner.state != expected {
            if inner.state.is_pre_final() {
                quarantine_locked(
                    &mut inner,
                    ExecutionCreationQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        inner.state = next;
        Ok(())
    }

    fn revoke_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        supplied: ExecutionCreationBindingV1,
        expected: ExecutionCreationStateV1,
        reason: ExecutionCreationInvalidationReasonV1,
    ) -> Result<ExecutionCreationInvalidationV1, ExecutionCreationErrorV1> {
        if reason == ExecutionCreationInvalidationReasonV1::Invalid {
            self.quarantine_exact_owner(
                slot_index,
                retained,
                expected,
                ExecutionCreationQuarantineReasonV1::UnknownOutcome,
            );
            return Err(ExecutionCreationErrorV1::InvalidInvalidationReason);
        }
        self.transition_exact(
            slot_index,
            retained,
            supplied,
            expected,
            ExecutionCreationStateV1::Invalidating,
        )?;
        let mut inner = self.slots[slot_index].inner.lock();
        if inner.state != ExecutionCreationStateV1::Invalidating || inner.binding != retained {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::PartialTransition,
            );
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        let invalidation = ExecutionCreationInvalidationV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_INVALIDATION_SIZE_V1,
            phase: ExecutionCreationPhaseV1::Invalidated as u8,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: 0,
            binding: retained,
            reason: reason as u32,
            reserved1: 0,
        };
        inner.invalidation = invalidation;
        inner.state = ExecutionCreationStateV1::Invalidated;
        Ok(invalidation)
    }

    fn clear_invalidation_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        retained_invalidation: ExecutionCreationInvalidationV1,
    ) -> Result<ExecutionCreationInvalidationV1, ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.binding.transaction_generation != retained.transaction_generation
            || inner.binding.transaction_generation == 0
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::Quarantined);
        }
        if inner.state != ExecutionCreationStateV1::Invalidated {
            if inner.state.is_pre_final() {
                quarantine_locked(
                    &mut inner,
                    ExecutionCreationQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        if inner.binding != retained || inner.invalidation != retained_invalidation {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::IdentityDrift,
            );
            return Err(ExecutionCreationErrorV1::IdentityDrift);
        }
        inner.state = ExecutionCreationStateV1::Clearing;
        let invalidation = inner.invalidation;
        inner.clear_payload();
        inner.state = ExecutionCreationStateV1::Empty;
        Ok(invalidation)
    }

    fn publish_committed_dormant(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationCommittedDormantV1, ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.binding.transaction_generation != retained.transaction_generation
            || inner.binding.transaction_generation == 0
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::Quarantined);
        }
        if inner.state == ExecutionCreationStateV1::CommittedDormant
            || inner.state == ExecutionCreationStateV1::Invalidated
        {
            return Err(ExecutionCreationErrorV1::Replay);
        }
        if supplied != retained
            || inner.binding != retained
            || validate_execution_creation_binding_v1(&supplied).is_err()
        {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::IdentityDrift,
            );
            return Err(ExecutionCreationErrorV1::IdentityDrift);
        }
        if inner.state != ExecutionCreationStateV1::CommittingClosed {
            if inner.state.is_pre_final() {
                quarantine_locked(
                    &mut inner,
                    ExecutionCreationQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        let committed = ExecutionCreationCommittedDormantV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_COMMITTED_DORMANT_SIZE_V1,
            phase: ExecutionCreationPhaseV1::CommittedDormant as u8,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: 0,
            binding: retained,
            runnable_admitted: 0,
            reserved1: [0; 7],
        };
        // Publish the complete dormant record before the terminal state while
        // holding the exact target-slot lock. FINALIZE has no wake side effect.
        inner.committed = committed;
        inner.state = ExecutionCreationStateV1::CommittedDormant;
        Ok(committed)
    }

    fn handoff_committed_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        retained_committed: ExecutionCreationCommittedDormantV1,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationCommittedDormantV1, ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.binding.transaction_generation != retained.transaction_generation
            || inner.binding.transaction_generation == 0
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::Quarantined);
        }
        if inner.state == ExecutionCreationStateV1::Invalidated {
            return Err(ExecutionCreationErrorV1::Replay);
        }
        if inner.state != ExecutionCreationStateV1::CommittedDormant {
            if inner.state.is_pre_final() {
                quarantine_locked(
                    &mut inner,
                    ExecutionCreationQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        if supplied != retained
            || inner.binding != retained
            || inner.committed != retained_committed
            || retained_committed.binding != retained
            || validate_execution_creation_binding_v1(&supplied).is_err()
            || validate_execution_creation_committed_dormant_v1(&retained_committed).is_err()
        {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::IdentityDrift,
            );
            return Err(ExecutionCreationErrorV1::IdentityDrift);
        }

        // The complete non-authoritative record is copied under the exact
        // target-slot lock. The adapter must already hold prepared runtime
        // lifecycle custody; this transition cannot open Proc or scheduler
        // admission and never upgrades acceptance or release proof.
        inner.state = ExecutionCreationStateV1::Clearing;
        let committed = inner.committed;
        inner.clear_payload();
        inner.state = ExecutionCreationStateV1::Empty;
        Ok(committed)
    }

    fn quarantine_exact_owner(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        expected: ExecutionCreationStateV1,
        reason: ExecutionCreationQuarantineReasonV1,
    ) {
        let Some(slot) = self.slots.get(slot_index) else {
            return;
        };
        let mut inner = slot.inner.lock();
        if inner.binding == retained && inner.state == expected {
            quarantine_locked(&mut inner, reason);
        } else if inner.binding.transaction_generation == retained.transaction_generation
            && inner.state.is_pre_final()
        {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::PartialTransition,
            );
        }
    }

    fn quarantine_with_reason_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        expected: ExecutionCreationStateV1,
        reason: ExecutionCreationQuarantineReasonV1,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.binding.transaction_generation != retained.transaction_generation
            || inner.binding.transaction_generation == 0
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::Quarantined);
        }
        if inner.binding != retained {
            quarantine_locked(
                &mut inner,
                ExecutionCreationQuarantineReasonV1::IdentityDrift,
            );
            return Err(ExecutionCreationErrorV1::IdentityDrift);
        }
        if inner.state != expected {
            if inner.state.is_pre_final() {
                quarantine_locked(
                    &mut inner,
                    ExecutionCreationQuarantineReasonV1::PartialTransition,
                );
            }
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        quarantine_locked(&mut inner, reason);
        Ok(inner.quarantine)
    }

    fn quarantine_unknown_outcome_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        expected: ExecutionCreationStateV1,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        self.quarantine_with_reason_exact(
            slot_index,
            retained,
            expected,
            ExecutionCreationQuarantineReasonV1::UnknownOutcome,
        )
    }

    pub(crate) fn begin_quarantine_retirement_for_target(
        &self,
        target_pid: u32,
    ) -> Result<ExecutionCreationQuarantineRetirementOwnerV1<'_, SLOTS>, ExecutionCreationErrorV1>
    {
        if !abi::proc::exact_pid_identity_is_valid_v1(target_pid) {
            return Err(ExecutionCreationErrorV1::InvalidIntent);
        }
        let slot_index = abi::proc::pid_slot_v1(target_pid);
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionCreationErrorV1::TargetSlotOutOfRange)?;
        let inner = slot.inner.lock();
        if inner.state != ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        if inner.binding.target_pid != target_pid
            || inner.binding.transaction_generation == 0
            || inner.quarantine.binding != inner.binding
            || validate_execution_creation_quarantine_v1(&inner.quarantine).is_err()
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        Ok(ExecutionCreationQuarantineRetirementOwnerV1 {
            transactions: self,
            slot_index,
            binding: inner.binding,
            quarantine: inner.quarantine,
        })
    }

    fn retire_quarantine_after_target_teardown_exact(
        &self,
        slot_index: usize,
        retained: ExecutionCreationBindingV1,
        retained_quarantine: ExecutionCreationQuarantineV1,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if inner.state != ExecutionCreationStateV1::QuarantinedClosed {
            return Err(ExecutionCreationErrorV1::ReorderedTransition);
        }
        if inner.binding != retained
            || inner.quarantine != retained_quarantine
            || retained_quarantine.binding != retained
            || validate_execution_creation_quarantine_v1(&retained_quarantine).is_err()
        {
            return Err(ExecutionCreationErrorV1::StaleGeneration);
        }
        inner.state = ExecutionCreationStateV1::Clearing;
        inner.last_quarantine = retained_quarantine;
        inner.clear_payload();
        inner.state = ExecutionCreationStateV1::Empty;
        Ok(retained_quarantine)
    }

    #[cfg(test)]
    pub(crate) fn quarantined_record(
        &self,
        binding: ExecutionCreationBindingV1,
    ) -> Option<ExecutionCreationQuarantineV1> {
        let slot_index = abi::proc::pid_slot_v1(binding.target_pid);
        let slot = self.slots.get(slot_index)?;
        let inner = slot.inner.lock();
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed
            && inner.binding == binding
            && inner.quarantine.binding == binding
        {
            Some(inner.quarantine)
        } else {
            (inner.last_quarantine.binding == binding
                && validate_execution_creation_quarantine_v1(&inner.last_quarantine).is_ok())
            .then_some(inner.last_quarantine)
        }
    }

    /// Diagnostic query for the typed terminal record of one exact target.
    /// The record remains non-authoritative and cannot reopen the transaction.
    pub(crate) fn quarantined_record_for_target(
        &self,
        target_pid: u32,
    ) -> Option<ExecutionCreationQuarantineV1> {
        let slot_index = abi::proc::pid_slot_v1(target_pid);
        let slot = self.slots.get(slot_index)?;
        let inner = slot.inner.lock();
        if inner.state == ExecutionCreationStateV1::QuarantinedClosed
            && inner.binding.target_pid == target_pid
            && inner.quarantine.binding == inner.binding
        {
            Some(inner.quarantine)
        } else {
            (inner.last_quarantine.binding.target_pid == target_pid
                && validate_execution_creation_quarantine_v1(&inner.last_quarantine).is_ok())
            .then_some(inner.last_quarantine)
        }
    }

    #[cfg(test)]
    fn state_for_test(&self, slot_index: usize) -> ExecutionCreationStateV1 {
        self.slots[slot_index].inner.lock().state
    }

    #[cfg(test)]
    fn force_state_for_test(&self, slot_index: usize, state: ExecutionCreationStateV1) {
        self.slots[slot_index].inner.lock().state = state;
    }

    #[cfg(test)]
    fn set_generation_for_test(&self, generation: u64) {
        self.transaction_generation
            .store(generation, Ordering::Release);
    }
}

fn binding_from_intent(
    intent: ExecutionCreationIntentV1,
    transaction_generation: u64,
) -> ExecutionCreationBindingV1 {
    ExecutionCreationBindingV1 {
        version: EXECUTION_CREATION_ABI_VERSION_V1,
        size: EXECUTION_CREATION_BINDING_SIZE_V1,
        flags: intent.admission_class,
        transaction_generation,
        target_pid: intent.target_pid,
        initiator_pid: intent.initiator_pid,
        target_root: intent.target_root,
        target_address_revision: intent.target_address_revision,
        endpoint_pid: intent.endpoint_pid,
        reserved0: 0,
        endpoint_binding_generation: intent.endpoint_binding_generation,
        registration_nonce: intent.registration_nonce,
        registration_digest: intent.registration_digest,
    }
}

/// Exact custody for moving one terminal quarantine out of the active finite
/// PID slot after the production adapter has proven complete target teardown.
/// Dropping this owner leaves the quarantine untouched.
#[must_use = "quarantine retirement custody must be committed after exact target teardown"]
pub(crate) struct ExecutionCreationQuarantineRetirementOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    quarantine: ExecutionCreationQuarantineV1,
}

impl<const SLOTS: usize> ExecutionCreationQuarantineRetirementOwnerV1<'_, SLOTS> {
    pub(crate) const fn record(&self) -> ExecutionCreationQuarantineV1 {
        self.quarantine
    }

    pub(crate) fn retire_after_target_teardown(
        self,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        self.transactions
            .retire_quarantine_after_target_teardown_exact(
                self.slot_index,
                self.binding,
                self.quarantine,
            )
    }
}

/// Sole owner of `CREATING_CLOSED`. It is intentionally non-Copy,
/// non-Clone, and non-Default. Dropping it without an exact transition seals
/// the transaction in `QUARANTINED_CLOSED`.
#[must_use = "creation owner must prepare, revoke, or explicitly quarantine"]
pub(crate) struct ExecutionCreationCreatingOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> ExecutionCreationCreatingOwnerV1<'a, SLOTS> {
    pub(crate) const fn binding(&self) -> ExecutionCreationBindingV1 {
        self.binding
    }

    pub(crate) fn prepare(
        mut self,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationPreparedOwnerV1<'a, SLOTS>, ExecutionCreationErrorV1> {
        let result = self.transactions.transition_exact(
            self.slot_index,
            self.binding,
            supplied,
            ExecutionCreationStateV1::CreatingClosed,
            ExecutionCreationStateV1::PreparedClosed,
        );
        self.active = false;
        result.map(|()| ExecutionCreationPreparedOwnerV1 {
            transactions: self.transactions,
            slot_index: self.slot_index,
            binding: self.binding,
            active: true,
        })
    }

    pub(crate) fn revoke(
        mut self,
        supplied: ExecutionCreationBindingV1,
        reason: ExecutionCreationInvalidationReasonV1,
    ) -> Result<ExecutionCreationInvalidatedOwnerV1<'a, SLOTS>, ExecutionCreationErrorV1> {
        let result = self.transactions.revoke_exact(
            self.slot_index,
            self.binding,
            supplied,
            ExecutionCreationStateV1::CreatingClosed,
            reason,
        );
        self.active = false;
        result.map(|invalidation| ExecutionCreationInvalidatedOwnerV1 {
            transactions: self.transactions,
            slot_index: self.slot_index,
            binding: self.binding,
            invalidation,
            active: true,
        })
    }

    pub(crate) fn quarantine_unknown_outcome(
        mut self,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let result = self.transactions.quarantine_unknown_outcome_exact(
            self.slot_index,
            self.binding,
            ExecutionCreationStateV1::CreatingClosed,
        );
        self.active = false;
        result
    }

    pub(crate) fn quarantine_endpoint_lease_invalidated(
        mut self,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let result = self.transactions.quarantine_with_reason_exact(
            self.slot_index,
            self.binding,
            ExecutionCreationStateV1::CreatingClosed,
            ExecutionCreationQuarantineReasonV1::EndpointLeaseInvalidated,
        );
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for ExecutionCreationCreatingOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.transactions.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                ExecutionCreationStateV1::CreatingClosed,
                ExecutionCreationQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

/// Sole owner of `PREPARED_CLOSED`.
#[must_use = "prepared creation must begin finalize or revoke"]
pub(crate) struct ExecutionCreationPreparedOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> ExecutionCreationPreparedOwnerV1<'a, SLOTS> {
    pub(crate) fn begin_finalize(
        mut self,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationCommittingOwnerV1<'a, SLOTS>, ExecutionCreationErrorV1> {
        let result = self.transactions.transition_exact(
            self.slot_index,
            self.binding,
            supplied,
            ExecutionCreationStateV1::PreparedClosed,
            ExecutionCreationStateV1::CommittingClosed,
        );
        self.active = false;
        result.map(|()| ExecutionCreationCommittingOwnerV1 {
            transactions: self.transactions,
            slot_index: self.slot_index,
            binding: self.binding,
            active: true,
        })
    }

    #[cfg(target_os = "none")]
    pub(crate) fn revoke(
        mut self,
        supplied: ExecutionCreationBindingV1,
        reason: ExecutionCreationInvalidationReasonV1,
    ) -> Result<ExecutionCreationInvalidatedOwnerV1<'a, SLOTS>, ExecutionCreationErrorV1> {
        let result = self.transactions.revoke_exact(
            self.slot_index,
            self.binding,
            supplied,
            ExecutionCreationStateV1::PreparedClosed,
            reason,
        );
        self.active = false;
        result.map(|invalidation| ExecutionCreationInvalidatedOwnerV1 {
            transactions: self.transactions,
            slot_index: self.slot_index,
            binding: self.binding,
            invalidation,
            active: true,
        })
    }

    #[cfg(target_os = "none")]
    pub(crate) fn quarantine_unknown_outcome(
        mut self,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let result = self.transactions.quarantine_unknown_outcome_exact(
            self.slot_index,
            self.binding,
            ExecutionCreationStateV1::PreparedClosed,
        );
        self.active = false;
        result
    }

    pub(crate) fn quarantine_endpoint_lease_invalidated(
        mut self,
    ) -> Result<ExecutionCreationQuarantineV1, ExecutionCreationErrorV1> {
        let result = self.transactions.quarantine_with_reason_exact(
            self.slot_index,
            self.binding,
            ExecutionCreationStateV1::PreparedClosed,
            ExecutionCreationQuarantineReasonV1::EndpointLeaseInvalidated,
        );
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for ExecutionCreationPreparedOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.transactions.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                ExecutionCreationStateV1::PreparedClosed,
                ExecutionCreationQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

/// Sole owner of `COMMITTING_CLOSED`. FINALIZE can only publish a dormant
/// receipt; this type exposes no scheduler admission or wake operation.
#[must_use = "committing creation must finalize dormant or revoke"]
pub(crate) struct ExecutionCreationCommittingOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> ExecutionCreationCommittingOwnerV1<'a, SLOTS> {
    pub(crate) fn finalize_dormant(
        mut self,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationCommittedDormantOwnerV1<'a, SLOTS>, ExecutionCreationErrorV1> {
        let result =
            self.transactions
                .publish_committed_dormant(self.slot_index, self.binding, supplied);
        self.active = false;
        result.map(|committed| ExecutionCreationCommittedDormantOwnerV1 {
            transactions: self.transactions,
            slot_index: self.slot_index,
            binding: self.binding,
            committed,
            active: true,
        })
    }
}

impl<const SLOTS: usize> Drop for ExecutionCreationCommittingOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.transactions.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                ExecutionCreationStateV1::CommittingClosed,
                ExecutionCreationQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

/// Terminal dormant owner. Copying its record does not copy this owner and
/// cannot make the target runnable.
pub(crate) struct ExecutionCreationCommittedDormantOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    committed: ExecutionCreationCommittedDormantV1,
    active: bool,
}

impl<const SLOTS: usize> ExecutionCreationCommittedDormantOwnerV1<'_, SLOTS> {
    #[cfg(test)]
    pub(crate) const fn record(&self) -> ExecutionCreationCommittedDormantV1 {
        self.committed
    }

    #[cfg(test)]
    pub(crate) const fn runnable_admitted(&self) -> bool {
        false
    }

    /// Transfer the complete dormant record to an already-prepared runtime
    /// lifecycle and release this finite transaction slot.
    ///
    /// Before calling, the production adapter must revalidate the exact
    /// current Proc `(target_pid, target_root, target_address_revision)`, closed
    /// creation admission for that full PID, and its retained
    /// `ProcExecutionAddressIdentityPinV1`. This policy-free core cannot
    /// observe those adapter-owned values. The returned copy is not lifecycle
    /// authority, runnable admission, acceptance evidence, or release proof.
    /// Omitting this exact consuming handoff keeps the normal `Drop` path
    /// fail-closed in `QUARANTINED_CLOSED`.
    pub(crate) fn handoff_to_runtime_lifecycle(
        mut self,
        supplied: ExecutionCreationBindingV1,
    ) -> Result<ExecutionCreationCommittedDormantV1, ExecutionCreationErrorV1> {
        let result = self.transactions.handoff_committed_exact(
            self.slot_index,
            self.binding,
            self.committed,
            supplied,
        );
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for ExecutionCreationCommittedDormantOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.transactions.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                ExecutionCreationStateV1::CommittedDormant,
                ExecutionCreationQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

/// Sole owner allowed to clear one exact `INVALIDATED` transaction.
pub(crate) struct ExecutionCreationInvalidatedOwnerV1<'a, const SLOTS: usize> {
    transactions: &'a ExecutionCreationTransactionsV1<SLOTS>,
    slot_index: usize,
    binding: ExecutionCreationBindingV1,
    invalidation: ExecutionCreationInvalidationV1,
    active: bool,
}

impl<const SLOTS: usize> ExecutionCreationInvalidatedOwnerV1<'_, SLOTS> {
    #[cfg(test)]
    pub(crate) const fn record(&self) -> ExecutionCreationInvalidationV1 {
        self.invalidation
    }

    pub(crate) fn clear_exact(
        mut self,
    ) -> Result<ExecutionCreationInvalidationV1, ExecutionCreationErrorV1> {
        let result = self.transactions.clear_invalidation_exact(
            self.slot_index,
            self.binding,
            self.invalidation,
        );
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for ExecutionCreationInvalidatedOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.transactions.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                ExecutionCreationStateV1::Invalidated,
                ExecutionCreationQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contention_keeps_one_owner_and_cannot_acknowledge_a_creation() {
        struct Claim(u32, u64);
        for (target, generation) in [(4, 25), (0x0001_0021, 31)] {
            let mut slot = Some(Claim(target, generation));
            let mut attempts = 0;
            for _ in 0..2 {
                let result = advance_reconciliation(
                    slot.take().unwrap(),
                    |owner| {
                        assert_eq!((owner.0, owner.1), (target, generation));
                        attempts += 1;
                        None::<u32>
                    },
                    |owner| assert!(slot.replace(owner).is_none()),
                );
                assert!(result.is_none());
            }
            let (owner, receipt) = advance_reconciliation(
                slot.take().unwrap(),
                |owner| {
                    attempts += 1;
                    Some(owner.0)
                },
                |_| panic!("a completed teardown cannot stay pending"),
            )
            .unwrap();
            assert!(slot.is_none());
            assert_eq!(
                (attempts, owner.0, owner.1, receipt),
                (3, target, generation, target)
            );
        }
    }

    /// A start that failed late was taken back for the first time, and the
    /// machine stopped: the teardown took its own caller's mark for damage.
    #[test]
    fn a_program_taken_back_by_its_creator_leaves_the_mark_to_that_creator() {
        use CreationRecordAfterTeardownV1 as After;
        use CreationRecordAtTeardownV1 as Record;
        let (gone, other) = (0x0001_0021, 0x0002_0021);
        for (record, after) in [
            (Record::Empty, After::NothingLeft),
            (Record::Quarantined { pid: gone }, After::RetireQuarantine),
            (Record::TakenBack { pid: gone }, After::LeftToItsOwner),
            // The next program in the same place is somebody else's.
            (Record::Quarantined { pid: other }, After::Contradiction),
            (Record::TakenBack { pid: other }, After::Contradiction),
            (Record::Other, After::Contradiction),
        ] {
            assert_eq!(creation_record_after_teardown(record, gone), after);
        }
    }
    use abi::execution_creation::{
        validate_execution_creation_committed_dormant_v1,
        validate_execution_creation_invalidation_v1, validate_execution_creation_quarantine_v1,
    };

    const TEST_SLOTS: usize = 16;
    const TARGET_SLOT: usize = 9;

    fn pid(slot: u32, generation: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | slot
    }

    fn intent() -> ExecutionCreationIntentV1 {
        ExecutionCreationIntentV1 {
            admission_class:
                abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            target_pid: pid(9, 4),
            initiator_pid: 1,
            target_root: 0x4000,
            target_address_revision: 11,
            endpoint_pid: 2,
            endpoint_binding_generation: 13,
            registration_nonce: Correlation128::from_bytes([0x5a; 16]),
            registration_digest: Digest256::from_bytes([0xa5; 32]),
        }
    }

    fn lifecycle_commit_projection(
        binding: ExecutionCreationBindingV1,
    ) -> execution_lifecycle_contract::ExecutionLifecycleCommitProjectionV1 {
        execution_lifecycle_contract::ExecutionLifecycleCommitProjectionV1 {
            permit: execution_lifecycle_contract::ExecutionLifecyclePermitProjectionV1 {
                operation: abi::execution_lifecycle::ExecutionLifecycleOperationV1::InitialProcess,
                slot_index: 3,
                creator_pid: binding.initiator_pid,
                target_pid: binding.target_pid,
                endpoint_pid: binding.endpoint_pid,
                slot_generation: 5,
                binding_generation: binding.endpoint_binding_generation,
                endpoint_delivery_generation: 7,
                permit_generation: 9,
                creator_delivery_generation: 11,
                offer_digest: Digest256::from_bytes([0xC1; 32]),
                permit_digest: Digest256::from_bytes([0xC2; 32]),
                acceptance_eligible: false,
                release_proof: false,
            },
            target_pid: binding.target_pid,
            target_root: binding.target_root,
            target_address_space_incarnation: 13,
            target_address_revision: binding.target_address_revision,
            creation_transaction_generation: binding.transaction_generation,
            creation_endpoint_pid: binding.endpoint_pid,
            creation_endpoint_binding_generation: binding.endpoint_binding_generation,
            creation_registration_nonce: binding.registration_nonce,
            creation_registration_digest: binding.registration_digest,
            admitted_mirror_generation: 15,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    #[test]
    fn production_distinct_creation_and_lifecycle_endpoints_match_exactly() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let mut production = intent();
        production.endpoint_pid = production.initiator_pid;
        let creating = transactions.reserve(production).unwrap();
        let binding = creating.binding();
        let mut projected = lifecycle_commit_projection(binding);
        projected.permit.endpoint_pid = pid(6, 1);
        projected.permit.binding_generation = 37;
        assert_ne!(projected.permit.endpoint_pid, binding.endpoint_pid);
        assert_ne!(
            projected.permit.binding_generation,
            binding.endpoint_binding_generation
        );
        assert!(dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, projected
        ));
        let mut wrong = projected;
        wrong.creation_endpoint_pid = projected.permit.endpoint_pid;
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, wrong
        ));
        let mut wrong = projected;
        wrong.creation_endpoint_binding_generation = projected.permit.binding_generation;
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, wrong
        ));
        drop(creating);
    }

    #[test]
    fn dynamic_match_requires_full_creation_identity() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let exact = lifecycle_commit_projection(binding);
        assert!(dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, exact
        ));

        let mut wrong = exact;
        wrong.creation_transaction_generation += 1;
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, wrong
        ));
        let mut wrong = exact;
        wrong.creation_registration_nonce = Correlation128::from_bytes([0x71; 16]);
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, wrong
        ));
        let mut wrong = exact;
        wrong.creation_registration_digest = Digest256::from_bytes([0x72; 32]);
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, wrong
        ));
        let mut invalid_binding = binding;
        invalid_binding.transaction_generation = 0;
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            invalid_binding,
            exact
        ));
        let mut invalid_binding = binding;
        invalid_binding.registration_nonce = Correlation128::zero();
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            invalid_binding,
            exact
        ));
        let mut invalid_binding = binding;
        invalid_binding.registration_digest = Digest256::zero();
        assert!(!dynamic_initial_image_matches_lifecycle_commit_v1(
            invalid_binding,
            exact
        ));
        drop(creating);
    }

    #[test]
    fn admission_classes_are_exact_and_cross_class_closed() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let endpoint_bound = creating.binding();
        assert_eq!(
            endpoint_bound.flags,
            EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
        );
        assert!(validate_execution_creation_binding_v1(&endpoint_bound).is_ok());
        assert!(dynamic_initial_image_matches_lifecycle_commit_v1(
            endpoint_bound,
            lifecycle_commit_projection(endpoint_bound),
        ));

        let mut local_direct = endpoint_bound;
        local_direct.flags = EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1;
        assert!(validate_execution_creation_binding_v1(&local_direct).is_ok());
        assert!(dynamic_local_initial_image_binding_matches_admission_v1(
            local_direct,
            local_direct.transaction_generation,
        ));
        assert!(
            !dynamic_initial_image_matches_lifecycle_commit_v1(
                local_direct,
                lifecycle_commit_projection(local_direct),
            ),
            "LocalDirect must never enter the EndpointBound lifecycle-claim matcher",
        );

        for class in [
            0,
            abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
                | abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            1 << 2,
        ] {
            let mut wrong = local_direct;
            wrong.flags = class;
            assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
                wrong,
                local_direct.transaction_generation,
            ));
        }
        for generation in [
            0,
            local_direct.transaction_generation - 1,
            local_direct.transaction_generation + 1,
        ] {
            assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
                local_direct,
                generation,
            ));
        }

        let mut wrong = local_direct;
        wrong.target_pid = 0;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.initiator_pid = wrong.target_pid;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.target_root += 1;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.target_address_revision = 0;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.endpoint_pid = 0;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.endpoint_binding_generation = 0;
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.registration_nonce = Correlation128::zero();
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        let mut wrong = local_direct;
        wrong.registration_digest = Digest256::zero();
        assert!(!dynamic_local_initial_image_binding_matches_admission_v1(
            wrong,
            local_direct.transaction_generation,
        ));
        drop(creating);
    }

    #[test]
    fn positive_path_hands_dormant_record_to_runtime_without_admission_or_proof() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::CreatingClosed
        );
        let prepared = creating.prepare(binding).unwrap();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::PreparedClosed
        );
        let committing = prepared.begin_finalize(binding).unwrap();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::CommittingClosed
        );
        let committed = committing.finalize_dormant(binding).unwrap();
        let record = committed.record();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::CommittedDormant
        );
        assert!(!committed.runnable_admitted());
        assert!(record.is_dormant());
        assert_eq!(record.runnable_admitted, 0);
        assert!(validate_execution_creation_committed_dormant_v1(&record).is_ok());

        let handed_off = committed.handoff_to_runtime_lifecycle(binding).unwrap();
        assert_eq!(handed_off, record);
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Empty
        );
        assert_eq!(
            transactions
                .handoff_committed_exact(TARGET_SLOT, binding, record, binding)
                .unwrap_err(),
            ExecutionCreationErrorV1::StaleGeneration
        );
        let next = transactions.reserve(intent()).unwrap();
        assert_eq!(
            next.binding().transaction_generation,
            binding.transaction_generation + 1
        );
    }

    #[test]
    fn committed_owner_loss_quarantines_instead_of_releasing_or_admitting() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let prepared = creating.prepare(binding).unwrap();
        let committing = prepared.begin_finalize(binding).unwrap();
        let committed = committing.finalize_dormant(binding).unwrap();
        let copied_record = committed.record();
        drop(committed);

        assert!(copied_record.is_dormant());
        assert_eq!(copied_record.runnable_admitted, 0);
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(binding).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::OwnerCustodyLost as u32
        );
        assert!(quarantine.is_non_acceptance());
        assert!(validate_execution_creation_quarantine_v1(&quarantine).is_ok());
        assert_eq!(
            transactions.reserve(intent()).err(),
            Some(ExecutionCreationErrorV1::TargetSlotBusy)
        );
    }

    fn assert_runtime_handoff_identity_drift(mutate: impl FnOnce(&mut ExecutionCreationBindingV1)) {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let prepared = creating.prepare(binding).unwrap();
        let committing = prepared.begin_finalize(binding).unwrap();
        let committed = committing.finalize_dormant(binding).unwrap();
        let mut supplied = binding;
        mutate(&mut supplied);
        assert_eq!(
            committed.handoff_to_runtime_lifecycle(supplied).err(),
            Some(ExecutionCreationErrorV1::IdentityDrift)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(binding).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::IdentityDrift as u32
        );
        assert!(quarantine.is_non_acceptance());
        assert_eq!(
            transactions.reserve(intent()).err(),
            Some(ExecutionCreationErrorV1::TargetSlotBusy)
        );
    }

    #[test]
    fn wrong_pid_root_revision_and_generation_handoff_quarantine_without_release() {
        assert_runtime_handoff_identity_drift(|binding| {
            binding.transaction_generation += 1;
        });
        assert_runtime_handoff_identity_drift(|binding| {
            binding.target_pid = pid(TARGET_SLOT as u32, 5);
        });
        assert_runtime_handoff_identity_drift(|binding| {
            binding.target_root += 0x1000;
        });
        assert_runtime_handoff_identity_drift(|binding| {
            binding.target_address_revision += 1;
        });
    }

    fn assert_identity_drift_quarantines(mutate: impl FnOnce(&mut ExecutionCreationBindingV1)) {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let retained = creating.binding();
        let mut supplied = retained;
        mutate(&mut supplied);
        assert_eq!(
            creating.prepare(supplied).err(),
            Some(ExecutionCreationErrorV1::IdentityDrift)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(retained).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::IdentityDrift as u32
        );
        assert!(quarantine.is_non_acceptance());
    }

    #[test]
    fn transaction_pid_root_lease_endpoint_nonce_and_digest_drift_quarantine() {
        assert_identity_drift_quarantines(|binding| {
            binding.transaction_generation += 1;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.target_pid = pid(9, 5);
        });
        assert_identity_drift_quarantines(|binding| {
            binding.initiator_pid = 3;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.target_root = 0x8000;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.target_address_revision += 1;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.endpoint_pid = 4;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.endpoint_binding_generation += 1;
        });
        assert_identity_drift_quarantines(|binding| {
            binding.registration_nonce = Correlation128::from_bytes([0x6b; 16]);
        });
        assert_identity_drift_quarantines(|binding| {
            binding.registration_digest = Digest256::from_bytes([0xb6; 32]);
        });
    }

    #[test]
    fn finalize_identity_drift_and_reordered_state_quarantine_directly() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let prepared = creating.prepare(binding).unwrap();
        let committing = prepared.begin_finalize(binding).unwrap();
        let mut drifted = binding;
        drifted.target_root += 0x1000;
        assert_eq!(
            committing.finalize_dormant(drifted).err(),
            Some(ExecutionCreationErrorV1::IdentityDrift)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(binding).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::IdentityDrift as u32
        );
        assert!(quarantine.is_non_acceptance());

        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let prepared = creating.prepare(binding).unwrap();
        let committing = prepared.begin_finalize(binding).unwrap();
        transactions.force_state_for_test(TARGET_SLOT, ExecutionCreationStateV1::PreparedClosed);
        assert_eq!(
            committing.finalize_dormant(binding).err(),
            Some(ExecutionCreationErrorV1::ReorderedTransition)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(binding).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::ReorderedTransition as u32
        );
        assert!(quarantine.is_non_acceptance());
    }

    #[test]
    fn duplicate_and_reordered_prepare_finalize_and_revoke_fail_closed() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        transactions.force_state_for_test(TARGET_SLOT, ExecutionCreationStateV1::PreparedClosed);
        assert_eq!(
            creating.prepare(binding).err(),
            Some(ExecutionCreationErrorV1::ReorderedTransition)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        let quarantine = transactions.quarantined_record(binding).unwrap();
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::ReorderedTransition as u32
        );

        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let prepared = creating.prepare(binding).unwrap();
        let committing = prepared.begin_finalize(binding).unwrap();
        let _committed = committing.finalize_dormant(binding).unwrap();
        assert_eq!(
            transactions
                .publish_committed_dormant(TARGET_SLOT, binding, binding)
                .unwrap_err(),
            ExecutionCreationErrorV1::Replay
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::CommittedDormant
        );

        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let _invalidated = creating
            .revoke(
                binding,
                ExecutionCreationInvalidationReasonV1::ExplicitRevoke,
            )
            .unwrap();
        assert_eq!(
            transactions
                .revoke_exact(
                    TARGET_SLOT,
                    binding,
                    binding,
                    ExecutionCreationStateV1::CreatingClosed,
                    ExecutionCreationInvalidationReasonV1::ExplicitRevoke,
                )
                .unwrap_err(),
            ExecutionCreationErrorV1::Replay
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Invalidated
        );
        assert_eq!(
            transactions
                .handoff_committed_exact(
                    TARGET_SLOT,
                    binding,
                    ExecutionCreationCommittedDormantV1::default(),
                    binding,
                )
                .unwrap_err(),
            ExecutionCreationErrorV1::Replay
        );
    }

    #[test]
    fn exact_revoke_is_structured_non_acceptance_and_clear_restores_empty() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let first_generation = creating.binding().transaction_generation;
        let binding = creating.binding();
        let invalidated = creating
            .revoke(
                binding,
                ExecutionCreationInvalidationReasonV1::ExplicitRevoke,
            )
            .unwrap();
        let record = invalidated.record();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Invalidated
        );
        assert!(record.is_non_acceptance());
        assert!(validate_execution_creation_invalidation_v1(&record).is_ok());
        assert_eq!(invalidated.clear_exact().unwrap(), record);
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Empty
        );
        let next = transactions.reserve(intent()).unwrap();
        assert_eq!(next.binding().transaction_generation, first_generation + 1);
    }

    #[test]
    fn generation_exhaustion_rolls_reserving_back_without_reuse() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        transactions.set_generation_for_test(u64::MAX);
        assert_eq!(
            transactions.reserve(intent()).err(),
            Some(ExecutionCreationErrorV1::GenerationExhausted)
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Empty
        );
        assert_eq!(
            transactions.reserve(intent()).err(),
            Some(ExecutionCreationErrorV1::GenerationExhausted)
        );
    }

    #[test]
    fn unknown_or_partial_outcome_quarantines_and_cannot_reset_or_accept() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();
        let creating = transactions.reserve(intent()).unwrap();
        let binding = creating.binding();
        let quarantine = creating.quarantine_unknown_outcome().unwrap();
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::QuarantinedClosed
        );
        assert_eq!(
            transactions.reserve(intent()).err(),
            Some(ExecutionCreationErrorV1::TargetSlotBusy)
        );
        assert_eq!(
            transactions
                .publish_committed_dormant(TARGET_SLOT, binding, binding)
                .unwrap_err(),
            ExecutionCreationErrorV1::Quarantined
        );
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT).phase(),
            ExecutionCreationPhaseV1::QuarantinedClosed
        );
        assert_eq!(transactions.quarantined_record(binding), Some(quarantine));
        assert_eq!(
            quarantine.reason,
            ExecutionCreationQuarantineReasonV1::UnknownOutcome as u32
        );
        assert!(quarantine.is_non_acceptance());
        assert!(validate_execution_creation_quarantine_v1(&quarantine).is_ok());
    }

    #[test]
    fn endpoint_generation_invalidation_is_typed_exact_and_idempotent() {
        let transactions = ExecutionCreationTransactionsV1::<TEST_SLOTS>::new();

        let mut old_creating_intent = intent();
        old_creating_intent.endpoint_pid = old_creating_intent.initiator_pid;
        old_creating_intent.endpoint_binding_generation = 13;
        let old_creating = transactions.reserve(old_creating_intent).unwrap();
        let old_creating_binding = old_creating.binding();

        let mut old_prepared_intent = old_creating_intent;
        old_prepared_intent.target_pid = pid(10, 4);
        old_prepared_intent.target_root = 0x5000;
        let old_preparing = transactions.reserve(old_prepared_intent).unwrap();
        let old_prepared_binding = old_preparing.binding();
        let old_prepared = old_preparing.prepare(old_prepared_binding).unwrap();

        let mut current_intent = old_creating_intent;
        current_intent.target_pid = pid(11, 4);
        current_intent.target_root = 0x6000;
        current_intent.endpoint_binding_generation = 14;
        let current = transactions.reserve(current_intent).unwrap();
        let current_binding = current.binding();

        let creating_quarantine = old_creating
            .quarantine_endpoint_lease_invalidated()
            .unwrap();
        let prepared_quarantine = old_prepared
            .quarantine_endpoint_lease_invalidated()
            .unwrap();
        for quarantine in [creating_quarantine, prepared_quarantine] {
            assert_eq!(
                quarantine.reason,
                ExecutionCreationQuarantineReasonV1::EndpointLeaseInvalidated as u32
            );
            assert!(quarantine.is_non_acceptance());
            assert!(validate_execution_creation_quarantine_v1(&quarantine).is_ok());
        }
        assert_eq!(
            transactions.quarantined_record_for_target(old_creating_binding.target_pid),
            Some(creating_quarantine)
        );

        // A repeated rotation scan observes the already-terminal record and
        // cannot rewrite its reason or reopen the target.
        assert_eq!(
            transactions
                .quarantine_with_reason_exact(
                    TARGET_SLOT,
                    old_creating_binding,
                    ExecutionCreationStateV1::CreatingClosed,
                    ExecutionCreationQuarantineReasonV1::EndpointLeaseInvalidated,
                )
                .unwrap_err(),
            ExecutionCreationErrorV1::Quarantined
        );
        assert_eq!(
            transactions.quarantined_record_for_target(old_creating_binding.target_pid),
            Some(creating_quarantine)
        );

        let mut same_slot_before_teardown = current_intent;
        same_slot_before_teardown.target_pid = pid(TARGET_SLOT as u32, 5);
        same_slot_before_teardown.target_root = 0x7000;
        assert_eq!(
            transactions.reserve(same_slot_before_teardown).err(),
            Some(ExecutionCreationErrorV1::TargetSlotBusy)
        );

        // Merely observing/dropping retirement custody cannot erase the
        // quarantine before the adapter's target-teardown proof point.
        let retirement_probe = transactions
            .begin_quarantine_retirement_for_target(old_creating_binding.target_pid)
            .unwrap();
        assert_eq!(retirement_probe.record(), creating_quarantine);
        drop(retirement_probe);
        assert_eq!(
            transactions.reserve(same_slot_before_teardown).err(),
            Some(ExecutionCreationErrorV1::TargetSlotBusy)
        );

        let retired = transactions
            .begin_quarantine_retirement_for_target(old_creating_binding.target_pid)
            .unwrap()
            .retire_after_target_teardown()
            .unwrap();
        assert_eq!(retired, creating_quarantine);
        assert_eq!(
            transactions.state_for_test(TARGET_SLOT),
            ExecutionCreationStateV1::Empty
        );
        assert_eq!(
            transactions.quarantined_record_for_target(old_creating_binding.target_pid),
            Some(creating_quarantine)
        );
        let reused = transactions.reserve(same_slot_before_teardown).unwrap();
        assert_eq!(
            reused.binding().target_pid,
            same_slot_before_teardown.target_pid
        );
        assert_eq!(
            transactions.quarantined_record_for_target(old_creating_binding.target_pid),
            Some(creating_quarantine)
        );
        assert_eq!(
            transactions.quarantined_record_for_target(old_prepared_binding.target_pid),
            Some(prepared_quarantine)
        );

        assert_eq!(
            transactions.state_for_test(abi::proc::pid_slot_v1(current_binding.target_pid)),
            ExecutionCreationStateV1::CreatingClosed
        );
        assert_eq!(
            transactions.quarantined_record_for_target(current_binding.target_pid),
            None
        );
        drop(reused);
        drop(current);
    }
}

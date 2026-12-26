//! Production initial-image creation custody.
//!
//! This adapter composes three policy-free Kernel mechanisms and nothing
//! else: an invisible Proc registration, one exact execution-address pin, and
//! either the dynamic `ExecutionCreationV1` transaction or the reserved/boot
//! `BootstrapInitialImageSealV1`.  Linux image, parent, namespace, scheduling,
//! retry, and endpoint policy remain in libOS.  A target stays in the opaque
//! Proc `CREATING` phase until a one-shot image-prepared transition and exact
//! commit both consume their non-Copy owners.

use crate::sync::Mutex;
use abi::execution_creation::{ExecutionCreationBindingV1, ExecutionCreationInvalidationReasonV1};
use abi::proof::{Correlation128, Digest256};

use crate::proc::execution_address_identity::{
    ProcExecutionAddressIdentityPinV1, ProcExecutionAddressIdentityV1,
};
use crate::sched::bootstrap_initial_image::{
    BootstrapInitialImageBindingV1, BootstrapInitialImageCommittedDormantOwnerV1,
    BootstrapInitialImageCommittingOwnerV1, BootstrapInitialImageIdentityV1,
    BootstrapInitialImageInvalidatedOwnerV1, BootstrapInitialImageInvalidationReasonV1,
    BootstrapInitialImagePreparingOwnerV1, BootstrapInitialImageReservedOwnerV1,
    BootstrapInitialImageSealV1,
};
use crate::sched::execution_creation::{
    CreationRecordAfterTeardownV1, CreationRecordAtTeardownV1,
    ExecutionCreationCommittedDormantOwnerV1, ExecutionCreationCommittingOwnerV1,
    ExecutionCreationCreatingOwnerV1, ExecutionCreationIntentV1,
    ExecutionCreationInvalidatedOwnerV1, ExecutionCreationPreparedOwnerV1,
    ExecutionCreationTransactionsV1, creation_record_after_teardown,
};

use super::{MAX_ENVS, PROC_TABLE, ProcError, ProcInitialImageRegistrationReservationV1};

const SLOTS: usize = MAX_ENVS;

static DYNAMIC_CREATIONS: ExecutionCreationTransactionsV1<SLOTS> =
    ExecutionCreationTransactionsV1::new();
static BOOTSTRAP_CREATIONS: BootstrapInitialImageSealV1<SLOTS> = BootstrapInitialImageSealV1::new();

/// Opaque libOS-origin commitments copied from `EnvCreateRequestV3`.
/// Copying this value never grants creation, endpoint, or scheduling
/// authority; the production registry retains the non-Copy transaction owner.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DynamicInitialImageIntentV1 {
    pub(crate) admission_class: u32,
    pub(crate) initiator_pid: u32,
    pub(crate) endpoint_pid: u32,
    pub(crate) endpoint_binding_generation: u64,
    pub(crate) registration_nonce: Correlation128,
    pub(crate) registration_digest: Digest256,
}

/// Bounded, observation-only acknowledgement for an abort generation that
/// the Kernel already consumed while closing an unknown commit outcome.
///
/// This record grants no transition authority.  It retains the exact token
/// and the metadata against which that token was authenticated so a libOS
/// linear owner's final Drop can be acknowledged without recreating or
/// re-owning the released RES generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageClosedTransactionAckV1 {
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_cap: crate::cap::Capability,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

/// Last exact request-keyed TargetAbsent observation for one PID slot.
///
/// This record is not active custody and does not block a later generation
/// from using the slot. It exists only so a lost receipt copyout can replay the
/// same absence without consuming a second resource generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageRequestReconcileAckV1 {
    binding: ExecutionCreationBindingV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageBootstrapReconcileAckV1 {
    creator_pid: u32,
    binding: BootstrapInitialImageBindingV1,
}

/// Exact, non-authoritative delivery identity for syscall 623.
///
/// This key is published atomically with `BootstrapPreparing`. It carries no
/// capability and can only select the matching retained Kernel transaction for
/// the negative TargetAbsent transition exposed by syscall 622.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImageBootstrapDeliveryKeyV1 {
    creator_pid: u32,
    binding: BootstrapInitialImageBindingV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

/// Retained lifecycle provenance for one 623-delivered bootstrap image.
///
/// This copy is an identity record, never mutation authority. The public 622
/// selector is cleared as soon as 618 acknowledges image preparation, while
/// this private provenance remains with the non-Copy lifecycle owner until
/// commit, abort, or creator-exit quarantine. Kernel-internal boot images carry
/// `None` and therefore cannot be mistaken for a creator-owned delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImageBootstrapDeliveryProvenanceV1 {
    creator_pid: u32,
    binding: BootstrapInitialImageBindingV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

impl InitialImageBootstrapDeliveryProvenanceV1 {
    const fn delivery_key(self) -> InitialImageBootstrapDeliveryKeyV1 {
        InitialImageBootstrapDeliveryKeyV1 {
            creator_pid: self.creator_pid,
            binding: self.binding,
            abort_authority: self.abort_authority,
        }
    }
}

/// Non-copyable proof that one exact abort generation was authenticated while
/// its live RES generation guard was held.
///
/// Expiry policy is evaluated exactly once when this witness is created.  A
/// later error-closing suffix consumes the witness without re-running a clock
/// policy after the transaction has already crossed its authorization
/// frontier.
pub(crate) struct InitialImageAuthenticatedAbortGenerationV1 {
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_cap: crate::cap::Capability,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    _not_copy_or_send: core::marker::PhantomData<*mut ()>,
}

/// Exact selector retained before the one-shot abort RES generation is
/// consumed. The selector itself grants no new transition authority: its Cap
/// token was authenticated against `abort_authority` while the live
/// generation guard was held, and later callers can only compare the complete
/// envelope for equality to replay an already-produced TargetAbsent receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageAbortTargetAbsentKeyV1 {
    selector: abi::proc::EnvAbortCapabilityV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

impl InitialImageAbortTargetAbsentKeyV1 {
    fn from_authenticated(authenticated: &InitialImageAuthenticatedAbortGenerationV1) -> Self {
        Self {
            selector: abi::proc::EnvAbortCapabilityV1 {
                version: abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1,
                creator_pid: authenticated.creator_pid,
                target_pid: authenticated.target_pid,
                reserved0: 0,
                root: authenticated.root,
                token: authenticated.abort_cap,
            },
            abort_authority: authenticated.abort_authority,
        }
    }

    fn matches_authenticated_selector_exact(
        self,
        selector: &abi::proc::EnvAbortCapabilityV1,
    ) -> bool {
        let abort_res = crate::cap::resid::ResId::new(self.selector.token.res_id);
        self.selector == *selector
            && self.selector.version == abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1
            && abi::proc::exact_pid_identity_is_valid_v1(self.selector.target_pid)
            && abi::proc::exact_pid_identity_is_valid_v1(self.selector.creator_pid)
            && self.selector.creator_pid != self.selector.target_pid
            && self.selector.reserved0 == 0
            && self.selector.root != 0
            && abort_res.ty() == abi::proc::ENV_ABORT_RESOURCE_TYPE
            && abort_res.payload() == self.selector.target_pid
            && self.selector.token.rights == crate::cap::Rights::A.bits()
            && self.selector.token.mac != 0
            && self.abort_authority.meta.owner == self.selector.creator_pid
            && self.abort_authority.meta.generation != 0
            && self.abort_authority.incarnation != 0
    }
}

/// Fixed per-PID-slot replay state for successful abort receipt delivery.
/// `Reserved` is installed before RES generation release. Only TargetAbsent is
/// externally claimable; `GenerationConsumedPending` can never be replayed as
/// success, and `Delivering` is restored to the exact TargetAbsent receipt if
/// copyout faults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageAbortTargetAbsentTombstoneV1 {
    Empty,
    Reserved {
        key: InitialImageAbortTargetAbsentKeyV1,
    },
    GenerationConsumedPending {
        key: InitialImageAbortTargetAbsentKeyV1,
    },
    TargetAbsent {
        key: InitialImageAbortTargetAbsentKeyV1,
        receipt: abi::proc::EnvAbortReceiptV1,
    },
    Delivering {
        key: InitialImageAbortTargetAbsentKeyV1,
        receipt: abi::proc::EnvAbortReceiptV1,
        /// Creator retirement raced after the delivery claim. The delivery
        /// owner remains the sole linearization point: ACK or Drop retires the
        /// tombstone; creator-exit never steals an in-flight owner.
        creator_exit_observed: bool,
    },
    CreatorExitReservedTargetAbsent {
        reservation_nonce: u64,
        initiator_pid: u32,
        key: InitialImageAbortTargetAbsentKeyV1,
        receipt: abi::proc::EnvAbortReceiptV1,
    },
}

pub(crate) fn authenticate_initial_image_abort_generation_exact<const N: usize>(
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_cap: crate::cap::Capability,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    authority_guard: &crate::cap::res_table::ResGenerationGuard<'_, N>,
) -> Result<InitialImageAuthenticatedAbortGenerationV1, ProcError> {
    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    let abort_meta = abort_authority.meta;
    let transaction_binding_exact = super::creation_transaction_matches(
        target_pid,
        creator_pid,
        abort_res.0,
        abort_meta.generation,
        root,
    ) || initial_image_terminally_closed_live_transaction_exact(
        target_pid,
        creator_pid,
        root,
        abort_res.0,
        abort_meta.generation,
    );
    if !abi::proc::exact_pid_identity_is_valid_v1(target_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(creator_pid)
        || creator_pid == target_pid
        || root == 0
        || abort_meta.owner != creator_pid
        || abort_meta.generation == 0
        || abort_authority.incarnation == 0
        || !authority_guard.matches_authority_exact(abort_res, abort_authority)
        || abort_res.ty() != abi::proc::ENV_ABORT_RESOURCE_TYPE
        || abort_res.payload() != target_pid
        || abort_cap.rights != crate::cap::Rights::A.bits()
        || !crate::cap::verify_with_authority(&abort_cap, abort_authority)
        || !transaction_binding_exact
    {
        return Err(ProcError::Busy);
    }
    Ok(InitialImageAuthenticatedAbortGenerationV1 {
        target_pid,
        creator_pid,
        root,
        abort_cap,
        abort_authority,
        _not_copy_or_send: core::marker::PhantomData,
    })
}

impl InitialImageClosedTransactionAckV1 {
    fn matches_exact(
        self,
        target_pid: u32,
        creator_pid: u32,
        root: u64,
        abort_cap: crate::cap::Capability,
    ) -> bool {
        self.target_pid == target_pid
            && self.creator_pid == creator_pid
            && self.root == root
            && self.abort_cap == abort_cap
            && self.abort_authority.meta.owner == creator_pid
            && self.abort_authority.meta.generation != 0
            && self.abort_authority.incarnation != 0
    }
}

impl core::fmt::Debug for DynamicInitialImageIntentV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("DynamicInitialImageIntentV1")
            .field("admission_class", &self.admission_class)
            .field("initiator_pid", &self.initiator_pid)
            .field("endpoint_pid", &self.endpoint_pid)
            .field(
                "endpoint_binding_generation",
                &self.endpoint_binding_generation,
            )
            .finish_non_exhaustive()
    }
}

enum InitialImageCustodySlotV1 {
    Empty,
    Installing {
        pid: u32,
        creator_pid: Option<u32>,
    },
    DynamicCreating {
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationCreatingOwnerV1<'static, SLOTS>,
    },
    DynamicPrepared {
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationPreparedOwnerV1<'static, SLOTS>,
    },
    BootstrapPreparing {
        binding: BootstrapInitialImageBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: BootstrapInitialImagePreparingOwnerV1<'static, SLOTS>,
        prepared: bool,
        delivery_provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
    },
    CreatorExitReservedDynamicCreating {
        reservation_nonce: u64,
        initiator_pid: u32,
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationCreatingOwnerV1<'static, SLOTS>,
    },
    CreatorExitReservedDynamicPrepared {
        reservation_nonce: u64,
        initiator_pid: u32,
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationPreparedOwnerV1<'static, SLOTS>,
    },
    CreatorExitReservedBootstrapPreparing {
        reservation_nonce: u64,
        initiator_pid: u32,
        binding: BootstrapInitialImageBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: BootstrapInitialImagePreparingOwnerV1<'static, SLOTS>,
        prepared: bool,
        delivery_provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
        prepared_phase: Option<
            crate::sched::execution_retirement::ProductionExecutionCreationPhaseTransitionV1,
        >,
    },
    Committing {
        pid: u32,
        creator_pid: Option<u32>,
    },
    Invalidating {
        pid: u32,
        creator_pid: Option<u32>,
    },
    QuarantinedClosed {
        pid: u32,
    },
    // The exact abort generation has already been consumed. Keep the
    // one-shot owner in the same non-reusable slot across a busy refusal.
    DeferredRequest(InitialImageRequestReconcileAfterPinReleaseV1),
    DeferredBootstrap(BootstrapInitialImageDeliveryAfterPinReleaseV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageCreatorExitGateV1 {
    Empty,
    Reserved { pid: u32, nonce: u64 },
    ExitedExact { pid: u32 },
}

struct InitialImageCustodyRegistryV1 {
    slots: [InitialImageCustodySlotV1; SLOTS],
    readonly_cap_commitments:
        [Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1>; SLOTS],
    abort_target_absent_tombstones: [InitialImageAbortTargetAbsentTombstoneV1; SLOTS],
    closed_transaction_acks: [Option<InitialImageClosedTransactionAckV1>; SLOTS],
    request_reconcile_acks: [Option<InitialImageRequestReconcileAckV1>; SLOTS],
    bootstrap_reconcile_acks: [Option<InitialImageBootstrapReconcileAckV1>; SLOTS],
    bootstrap_delivery_keys: [Option<InitialImageBootstrapDeliveryKeyV1>; SLOTS],
    bootstrap_delivery_reconcile_in_progress: [bool; SLOTS],
    creator_exit_pending_poison: [u32; SLOTS],
    creator_exit_pending_pins: [Option<ProcExecutionAddressIdentityPinV1>; SLOTS],
    creator_exit_gates: [InitialImageCreatorExitGateV1; SLOTS],
    creator_exit_active_nonce: u64,
    creator_exit_nonce: u64,
}

impl InitialImageCustodyRegistryV1 {
    const fn new() -> Self {
        Self {
            slots: [const { InitialImageCustodySlotV1::Empty }; SLOTS],
            readonly_cap_commitments: [const { None }; SLOTS],
            abort_target_absent_tombstones: [const { InitialImageAbortTargetAbsentTombstoneV1::Empty };
                SLOTS],
            closed_transaction_acks: [None; SLOTS],
            request_reconcile_acks: [None; SLOTS],
            bootstrap_reconcile_acks: [None; SLOTS],
            bootstrap_delivery_keys: [None; SLOTS],
            bootstrap_delivery_reconcile_in_progress: [false; SLOTS],
            creator_exit_pending_poison: [0; SLOTS],
            creator_exit_pending_pins: [const { None }; SLOTS],
            creator_exit_gates: [InitialImageCreatorExitGateV1::Empty; SLOTS],
            creator_exit_active_nonce: 0,
            creator_exit_nonce: 0,
        }
    }
}

static INITIAL_IMAGE_CUSTODY: Mutex<InitialImageCustodyRegistryV1> =
    Mutex::new(InitialImageCustodyRegistryV1::new());

fn initial_image_creator_exit_gate_blocks_exact(
    registry: &InitialImageCustodyRegistryV1,
    creator_pid: u32,
) -> bool {
    if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) {
        return true;
    }
    let index = abi::proc::pid_slot_v1(creator_pid);
    if index >= SLOTS {
        return true;
    }
    match registry.creator_exit_gates[index] {
        InitialImageCreatorExitGateV1::Empty => false,
        InitialImageCreatorExitGateV1::Reserved { .. } => true,
        InitialImageCreatorExitGateV1::ExitedExact { pid } => {
            abi::proc::pid_generation_v1(creator_pid) <= abi::proc::pid_generation_v1(pid)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageTransitionMarkerKindV1 {
    Committing,
    Invalidating,
}

/// Linear registry-marker custody carried beside every owner that temporarily
/// lives outside `INITIAL_IMAGE_CUSTODY`.
///
/// Unexpected Drop closes the exact PID generation before the core owner and
/// address pin are dropped. This prevents a caller unwind/early-return from
/// stranding an ownerless `Committing`/`Invalidating` marker that neither a
/// retry nor teardown could safely recover.
#[must_use = "an external initial-image transition marker must be closed or handed off"]
pub(crate) struct InitialImageTransitionMarkerV1 {
    pid: u32,
    creator_pid: Option<u32>,
    kind: InitialImageTransitionMarkerKindV1,
    active: bool,
}

impl InitialImageTransitionMarkerV1 {
    const fn committing(pid: u32, creator_pid: Option<u32>) -> Self {
        Self {
            pid,
            creator_pid,
            kind: InitialImageTransitionMarkerKindV1::Committing,
            active: true,
        }
    }

    const fn invalidating(pid: u32, creator_pid: Option<u32>) -> Self {
        Self {
            pid,
            creator_pid,
            kind: InitialImageTransitionMarkerKindV1::Invalidating,
            active: true,
        }
    }

    fn quarantine_exact(&mut self) {
        if !self.active {
            return;
        }
        let slot_index =
            slot_index(self.pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        let exact = match self.kind {
            InitialImageTransitionMarkerKindV1::Committing => matches!(
                registry.slots[slot_index],
                InitialImageCustodySlotV1::Committing { pid, creator_pid }
                    if pid == self.pid && creator_pid == self.creator_pid
            ),
            InitialImageTransitionMarkerKindV1::Invalidating => matches!(
                registry.slots[slot_index],
                InitialImageCustodySlotV1::Invalidating { pid, creator_pid }
                    if pid == self.pid && creator_pid == self.creator_pid
            ),
        };
        if !exact {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid: self.pid };
        self.active = false;
    }

    fn clear_exact(&mut self) {
        if !self.active {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let slot_index =
            slot_index(self.pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        let exact = match self.kind {
            InitialImageTransitionMarkerKindV1::Committing => matches!(
                registry.slots[slot_index],
                InitialImageCustodySlotV1::Committing { pid, creator_pid }
                    if pid == self.pid && creator_pid == self.creator_pid
            ),
            InitialImageTransitionMarkerKindV1::Invalidating => matches!(
                registry.slots[slot_index],
                InitialImageCustodySlotV1::Invalidating { pid, creator_pid }
                    if pid == self.pid && creator_pid == self.creator_pid
            ),
        };
        if !exact {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.readonly_cap_commitments[slot_index] = None;
        registry.slots[slot_index] = InitialImageCustodySlotV1::Empty;
        registry.bootstrap_delivery_keys[slot_index] = None;
        registry.bootstrap_delivery_reconcile_in_progress[slot_index] = false;
        self.active = false;
    }
}

impl Drop for InitialImageTransitionMarkerV1 {
    fn drop(&mut self) {
        self.quarantine_exact();
    }
}

fn slot_index(pid: u32) -> Result<usize, ProcError> {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
        return Err(ProcError::InvalidPid);
    }
    let index = abi::proc::pid_slot_v1(pid);
    (index < SLOTS)
        .then_some(index)
        .ok_or(ProcError::InvalidPid)
}

fn abort_target_absent_receipt_matches_key_exact(
    key: InitialImageAbortTargetAbsentKeyV1,
    receipt: &abi::proc::EnvAbortReceiptV1,
) -> bool {
    let page_tables_reclaimed = receipt.page_tables_reclaimed;
    receipt.version == abi::proc::ENV_ABORT_RECEIPT_VERSION_V1
        && receipt.pid == key.selector.target_pid
        && receipt.root_res_id
            == crate::cap::resid::ResId::make(
                abi::proc::ENV_ROOT_RESOURCE_TYPE,
                key.selector.target_pid,
            )
            .0
        && receipt.root == key.selector.root
        && receipt.expected_high_leaf_count == receipt.cleared_high_leaf_count
        && receipt.proc_mem_removed == 1
        && page_tables_reclaimed <= 1
        && (receipt.shared_root_remaining == 0) == (page_tables_reclaimed == 1)
        && receipt.reserved0 == [0; 6]
}

/// Reversible reservation installed while the exact abort RES generation is
/// still live. Dropping before the generation-release frontier removes only
/// this reservation and leaves the active abort transaction untouched.
#[must_use = "abort tombstone reservation must arm generation release or roll back"]
pub(crate) struct InitialImageAbortTombstoneReservationV1 {
    key: InitialImageAbortTargetAbsentKeyV1,
    slot_index: usize,
    active: bool,
}

/// Irreversible suffix after the exact abort generation release is armed.
/// Drop is an invariant loss: callers must publish TargetAbsent or explicitly
/// transfer the failed teardown to quarantine custody.
#[must_use = "consumed abort generation must publish absence or close as quarantine"]
pub(crate) struct InitialImageAbortGenerationConsumedTombstoneV1 {
    key: InitialImageAbortTargetAbsentKeyV1,
    slot_index: usize,
    active: bool,
}

/// Linear delivery claim. A copyout failure drops this owner and restores the
/// exact receipt to TargetAbsent; only `acknowledge_delivery` retires it.
#[must_use = "abort TargetAbsent delivery must be acknowledged or restored"]
pub(crate) struct InitialImageAbortTargetAbsentDeliveryV1 {
    key: InitialImageAbortTargetAbsentKeyV1,
    receipt: abi::proc::EnvAbortReceiptV1,
    slot_index: usize,
    active: bool,
}

pub(crate) fn reserve_initial_image_abort_tombstone_before_generation_release(
    authenticated: &InitialImageAuthenticatedAbortGenerationV1,
) -> Result<InitialImageAbortTombstoneReservationV1, ProcError> {
    let key = InitialImageAbortTargetAbsentKeyV1::from_authenticated(authenticated);
    if !key.matches_authenticated_selector_exact(&key.selector) {
        return Err(ProcError::Busy);
    }
    let slot_index = slot_index(key.selector.target_pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if initial_image_creator_exit_gate_blocks_exact(&registry, key.selector.creator_pid) {
        return Err(ProcError::Busy);
    }
    if !matches!(
        registry.slots[slot_index],
        InitialImageCustodySlotV1::Invalidating { pid, creator_pid }
            if pid == key.selector.target_pid
                && creator_pid == Some(key.selector.creator_pid)
    ) || !matches!(
        registry.abort_target_absent_tombstones[slot_index],
        InitialImageAbortTargetAbsentTombstoneV1::Empty
    ) {
        return Err(ProcError::Busy);
    }
    registry.abort_target_absent_tombstones[slot_index] =
        InitialImageAbortTargetAbsentTombstoneV1::Reserved { key };
    Ok(InitialImageAbortTombstoneReservationV1 {
        key,
        slot_index,
        active: true,
    })
}

impl InitialImageAbortTombstoneReservationV1 {
    /// Move the fixed registry slot across the irreversible frontier before
    /// the caller executes the infallible exact-generation release.
    pub(crate) fn arm_generation_release(
        mut self,
    ) -> InitialImageAbortGenerationConsumedTombstoneV1 {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.abort_target_absent_tombstones[self.slot_index]
            != (InitialImageAbortTargetAbsentTombstoneV1::Reserved { key: self.key })
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.abort_target_absent_tombstones[self.slot_index] =
            InitialImageAbortTargetAbsentTombstoneV1::GenerationConsumedPending { key: self.key };
        self.active = false;
        InitialImageAbortGenerationConsumedTombstoneV1 {
            key: self.key,
            slot_index: self.slot_index,
            active: true,
        }
    }
}

impl Drop for InitialImageAbortTombstoneReservationV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.abort_target_absent_tombstones[self.slot_index]
            != (InitialImageAbortTargetAbsentTombstoneV1::Reserved { key: self.key })
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.abort_target_absent_tombstones[self.slot_index] =
            InitialImageAbortTargetAbsentTombstoneV1::Empty;
        self.active = false;
    }
}

impl InitialImageAbortGenerationConsumedTombstoneV1 {
    pub(crate) fn publish_target_absent(mut self, receipt: abi::proc::EnvAbortReceiptV1) {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.abort_target_absent_tombstones[self.slot_index]
            != (InitialImageAbortTargetAbsentTombstoneV1::GenerationConsumedPending {
                key: self.key,
            })
            || PROC_TABLE
                .lock()
                .get_opt(self.key.selector.target_pid)
                .is_some()
            || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(
                self.key.selector.target_pid,
            )
            || !abort_target_absent_receipt_matches_key_exact(self.key, &receipt)
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.abort_target_absent_tombstones[self.slot_index] =
            InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent {
                key: self.key,
                receipt,
            };
        self.active = false;
    }

    pub(crate) fn close_failed_teardown_as_quarantine(mut self) {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.abort_target_absent_tombstones[self.slot_index]
            != (InitialImageAbortTargetAbsentTombstoneV1::GenerationConsumedPending {
                key: self.key,
            })
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.abort_target_absent_tombstones[self.slot_index] =
            InitialImageAbortTargetAbsentTombstoneV1::Empty;
        self.active = false;
    }
}

impl Drop for InitialImageAbortGenerationConsumedTombstoneV1 {
    fn drop(&mut self) {
        if self.active {
            super::proc_group_exit_preclaimed_fail_stop();
        }
    }
}

fn claim_abort_target_absent_delivery_in_registry(
    registry: &mut InitialImageCustodyRegistryV1,
    selector: &abi::proc::EnvAbortCapabilityV1,
) -> Option<(
    usize,
    InitialImageAbortTargetAbsentKeyV1,
    abi::proc::EnvAbortReceiptV1,
)> {
    let slot_index = slot_index(selector.target_pid).ok()?;
    let InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, receipt } =
        registry.abort_target_absent_tombstones[slot_index]
    else {
        return None;
    };
    if !key.matches_authenticated_selector_exact(selector) {
        return None;
    }
    registry.abort_target_absent_tombstones[slot_index] =
        InitialImageAbortTargetAbsentTombstoneV1::Delivering {
            key,
            receipt,
            creator_exit_observed: false,
        };
    Some((slot_index, key, receipt))
}

pub(crate) fn initial_image_abort_target_absent_replay_pending_exact(
    selector: &abi::proc::EnvAbortCapabilityV1,
) -> bool {
    let Ok(slot_index) = slot_index(selector.target_pid) else {
        return false;
    };
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    matches!(
        registry.abort_target_absent_tombstones[slot_index],
        InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, .. }
            | InitialImageAbortTargetAbsentTombstoneV1::Delivering { key, .. }
            if key.matches_authenticated_selector_exact(selector)
    )
}

pub(crate) fn claim_initial_image_abort_target_absent_delivery(
    selector: &abi::proc::EnvAbortCapabilityV1,
) -> Result<InitialImageAbortTargetAbsentDeliveryV1, ProcError> {
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if PROC_TABLE.lock().get_opt(selector.target_pid).is_some()
        || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(
            selector.target_pid,
        )
    {
        return Err(ProcError::Busy);
    }
    let (slot_index, key, receipt) =
        claim_abort_target_absent_delivery_in_registry(&mut registry, selector)
            .ok_or(ProcError::Busy)?;
    Ok(InitialImageAbortTargetAbsentDeliveryV1 {
        key,
        receipt,
        slot_index,
        active: true,
    })
}

impl InitialImageAbortTargetAbsentDeliveryV1 {
    pub(crate) const fn receipt(&self) -> abi::proc::EnvAbortReceiptV1 {
        self.receipt
    }

    pub(crate) fn acknowledge_delivery(mut self) {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if !matches!(
            registry.abort_target_absent_tombstones[self.slot_index],
            InitialImageAbortTargetAbsentTombstoneV1::Delivering {
                key,
                receipt,
                ..
            } if key == self.key && receipt == self.receipt
        ) {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.abort_target_absent_tombstones[self.slot_index] =
            InitialImageAbortTargetAbsentTombstoneV1::Empty;
        self.active = false;
    }
}

fn abort_target_absent_after_delivery_drop_exact(
    state: InitialImageAbortTargetAbsentTombstoneV1,
    expected_key: InitialImageAbortTargetAbsentKeyV1,
    expected_receipt: abi::proc::EnvAbortReceiptV1,
) -> Result<InitialImageAbortTargetAbsentTombstoneV1, ()> {
    match state {
        InitialImageAbortTargetAbsentTombstoneV1::Delivering {
            key,
            receipt,
            creator_exit_observed: false,
        } if key == expected_key && receipt == expected_receipt => {
            Ok(InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, receipt })
        }
        InitialImageAbortTargetAbsentTombstoneV1::Delivering {
            key,
            receipt,
            creator_exit_observed: true,
        } if key == expected_key && receipt == expected_receipt => {
            Ok(InitialImageAbortTargetAbsentTombstoneV1::Empty)
        }
        _ => Err(()),
    }
}

impl Drop for InitialImageAbortTargetAbsentDeliveryV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        let state = registry.abort_target_absent_tombstones[self.slot_index];
        registry.abort_target_absent_tombstones[self.slot_index] =
            abort_target_absent_after_delivery_drop_exact(state, self.key, self.receipt)
                .unwrap_or_else(|()| super::proc_group_exit_preclaimed_fail_stop());
        self.active = false;
    }
}

#[must_use = "an install marker must publish custody or restore the empty slot"]
struct InitialImageInstallReservationV1 {
    pid: u32,
    creator_pid: Option<u32>,
    slot_index: usize,
    active: bool,
}

impl InitialImageInstallReservationV1 {
    fn reserve(pid: u32, creator_pid: Option<u32>) -> Result<Self, ProcError> {
        let slot_index = slot_index(pid)?;
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if creator_pid.is_some_and(|creator_pid| {
            initial_image_creator_exit_gate_blocks_exact(&registry, creator_pid)
        }) {
            return Err(ProcError::Busy);
        }
        if !matches!(registry.slots[slot_index], InitialImageCustodySlotV1::Empty)
            || !matches!(
                registry.abort_target_absent_tombstones[slot_index],
                InitialImageAbortTargetAbsentTombstoneV1::Empty
            )
            || registry.closed_transaction_acks[slot_index].is_some()
            || registry.bootstrap_delivery_keys[slot_index].is_some()
            || registry.bootstrap_delivery_reconcile_in_progress[slot_index]
        {
            return Err(ProcError::Busy);
        }
        registry.slots[slot_index] = InitialImageCustodySlotV1::Installing { pid, creator_pid };
        Ok(Self {
            pid,
            creator_pid,
            slot_index,
            active: true,
        })
    }

    fn publish(
        self,
        custody: InitialImageCustodySlotV1,
        commitment: Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1>,
    ) {
        self.publish_with_bootstrap_delivery(custody, None, commitment);
    }

    fn publish_with_bootstrap_delivery(
        mut self,
        custody: InitialImageCustodySlotV1,
        delivery_key: Option<InitialImageBootstrapDeliveryKeyV1>,
        commitment: Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1>,
    ) {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if !matches!(
            registry.slots[self.slot_index],
            InitialImageCustodySlotV1::Installing { pid, creator_pid }
                if pid == self.pid && creator_pid == self.creator_pid
        ) {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(key) = delivery_key {
            if key.creator_pid == 0
                || key.creator_pid == self.pid
                || key.binding.identity.pid != self.pid
                || key.binding.seal_generation == 0
                || key.abort_authority.meta.owner != key.creator_pid
                || key.abort_authority.meta.generation == 0
                || key.abort_authority.incarnation == 0
                || !matches!(
                    &custody,
                    InitialImageCustodySlotV1::BootstrapPreparing {
                        binding,
                        delivery_provenance: Some(provenance),
                        ..
                    } if *binding == key.binding && provenance.delivery_key() == key
                )
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        } else if matches!(
            &custody,
            InitialImageCustodySlotV1::BootstrapPreparing {
                delivery_provenance: Some(_),
                ..
            }
        ) {
            // A creator-owned lifecycle must never be published without the
            // matching external reconciliation selector in the same critical
            // section. The selector may be cleared only by the prepared ACK.
            super::proc_group_exit_preclaimed_fail_stop();
        }
        // Publication is the reuse frontier. Old absence ACKs cease to be
        // observable in the same critical section that makes the replacement
        // retained owner visible.
        registry.request_reconcile_acks[self.slot_index] = None;
        registry.bootstrap_reconcile_acks[self.slot_index] = None;
        registry.bootstrap_delivery_keys[self.slot_index] = delivery_key;
        registry.bootstrap_delivery_reconcile_in_progress[self.slot_index] = false;
        registry.readonly_cap_commitments[self.slot_index] = commitment;
        registry.slots[self.slot_index] = custody;
        self.active = false;
    }
}

impl Drop for InitialImageInstallReservationV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if matches!(
            registry.slots[self.slot_index],
            InitialImageCustodySlotV1::Installing { pid, creator_pid }
                if pid == self.pid && creator_pid == self.creator_pid
        ) {
            registry.readonly_cap_commitments[self.slot_index] = None;
            registry.slots[self.slot_index] = InitialImageCustodySlotV1::Empty;
        } else {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        self.active = false;
    }
}

fn pin_matches_identity(
    pin: &ProcExecutionAddressIdentityPinV1,
    identity: ProcExecutionAddressIdentityV1,
) -> bool {
    pin.pid() == identity.pid
        && pin.root() == identity.root
        && pin.address_revision() == identity.address_revision
        && pin.revalidate()
}

fn proc_entry_matches_closed_identity(
    identity: ProcExecutionAddressIdentityV1,
    expected_phase: u8,
) -> bool {
    proc_entry_matches_identity(identity, expected_phase, true)
}

fn proc_entry_matches_identity(
    identity: ProcExecutionAddressIdentityV1,
    expected_phase: u8,
    require_loaded_entry: bool,
) -> bool {
    let entry = PROC_TABLE.lock().get_opt(identity.pid);
    entry.is_some_and(|entry| {
        entry.matches_initial_image_phase(identity.root, expected_phase, require_loaded_entry)
    }) && super::execution_address_identity::proc_execution_address_identity_for_pid(identity.pid)
        == Some(identity)
}

fn proc_entry_matches_creator(
    identity: ProcExecutionAddressIdentityV1,
    creator_pid: u32,
    expected_phase: u8,
) -> bool {
    PROC_TABLE
        .lock()
        .get_opt(identity.pid)
        .is_some_and(|entry| {
            entry.cr3_phys == identity.root
                && entry.creation_phase == expected_phase
                && entry.creation_creator_pid == creator_pid
                && entry.creation_root == identity.root
        })
}

pub(crate) fn install_dynamic_initial_image(
    mut registration: ProcInitialImageRegistrationReservationV1,
    intent: DynamicInitialImageIntentV1,
) -> Result<ExecutionCreationBindingV1, ProcError> {
    let identity = registration
        .planned_address_identity()
        .ok_or(ProcError::Busy)?;
    if registration.pid() != identity.pid || intent.initiator_pid == identity.pid {
        return Err(ProcError::InvalidPid);
    }
    let install =
        InitialImageInstallReservationV1::reserve(identity.pid, Some(intent.initiator_pid))?;
    let creating = DYNAMIC_CREATIONS
        .reserve(ExecutionCreationIntentV1 {
            admission_class: intent.admission_class,
            target_pid: identity.pid,
            initiator_pid: intent.initiator_pid,
            target_root: identity.root,
            target_address_revision: identity.address_revision,
            endpoint_pid: intent.endpoint_pid,
            endpoint_binding_generation: intent.endpoint_binding_generation,
            registration_nonce: intent.registration_nonce,
            registration_digest: intent.registration_digest,
        })
        .map_err(|_| ProcError::Busy)?;
    let binding = creating.binding();
    let commitment = registration.take_readonly_cap_commitment();
    if commitment
        .as_ref()
        .is_some_and(|c| !c.matches_handoff(identity.pid, identity.root))
    {
        return Err(ProcError::Busy);
    }
    let (pid, pin) = match registration.publish_creating() {
        Ok(published) => published,
        Err(error) => {
            let invalidated = creating
                .revoke(
                    binding,
                    ExecutionCreationInvalidationReasonV1::ResourcePreparationRejected,
                )
                .map_err(|_| ProcError::Busy)?;
            invalidated.clear_exact().map_err(|_| ProcError::Busy)?;
            return Err(error);
        }
    };
    if pid != identity.pid || !pin_matches_identity(&pin, identity) {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    install.publish(
        InitialImageCustodySlotV1::DynamicCreating {
            binding,
            pin,
            owner: creating,
        },
        commitment,
    );
    Ok(binding)
}

pub(crate) fn install_bootstrap_initial_image(
    registration: ProcInitialImageRegistrationReservationV1,
) -> Result<BootstrapInitialImageBindingV1, ProcError> {
    install_bootstrap_initial_image_inner(registration, None)
}

pub(crate) fn install_delivered_bootstrap_initial_image<const N: usize>(
    registration: ProcInitialImageRegistrationReservationV1,
    creator_pid: u32,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    abort_claim: &crate::cap::res_table::ResClaimPublicationCustodyV1<'_, N>,
) -> Result<BootstrapInitialImageBindingV1, ProcError> {
    let target_pid = registration.pid();
    let abort_res = crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, target_pid);
    if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid)
        || creator_pid == target_pid
        || abort_authority.meta.owner != creator_pid
        || abort_authority.meta.generation == 0
        || abort_authority.incarnation == 0
        || abort_claim.newly_acquired_authority_exact(abort_res, creator_pid)
            != Some(abort_authority)
    {
        return Err(ProcError::InvalidPid);
    }
    install_bootstrap_initial_image_inner(registration, Some((creator_pid, abort_authority)))
}

fn install_bootstrap_initial_image_inner(
    mut registration: ProcInitialImageRegistrationReservationV1,
    delivery_authority: Option<(u32, crate::cap::res_table::ResAuthoritySnapshotV1)>,
) -> Result<BootstrapInitialImageBindingV1, ProcError> {
    let identity = registration
        .planned_address_identity()
        .ok_or(ProcError::Busy)?;
    let install = InitialImageInstallReservationV1::reserve(
        identity.pid,
        delivery_authority.map(|(creator_pid, _)| creator_pid),
    )?;
    let reserved: BootstrapInitialImageReservedOwnerV1<'static, SLOTS> = BOOTSTRAP_CREATIONS
        .reserve_invisible(BootstrapInitialImageIdentityV1 {
            pid: identity.pid,
            root: identity.root,
            address_revision: identity.address_revision,
        })
        .map_err(|_| ProcError::Busy)?;
    let binding = reserved.binding();
    let commitment = registration.take_readonly_cap_commitment();
    if commitment
        .as_ref()
        .is_some_and(|c| !c.matches_handoff(identity.pid, identity.root))
    {
        return Err(ProcError::Busy);
    }
    let (pid, pin) = match registration.publish_creating() {
        Ok(published) => published,
        Err(error) => {
            let invalidated = reserved
                .invalidate(
                    binding,
                    BootstrapInitialImageInvalidationReasonV1::ResourcePreparationRejected,
                )
                .map_err(|_| ProcError::Busy)?;
            invalidated.clear_exact().map_err(|_| ProcError::Busy)?;
            return Err(error);
        }
    };
    if pid != identity.pid || !pin_matches_identity(&pin, identity) {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    let owner = reserved
        .begin_prepare(binding)
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    let delivery_provenance = delivery_authority.map(|(creator_pid, abort_authority)| {
        InitialImageBootstrapDeliveryProvenanceV1 {
            creator_pid,
            binding,
            abort_authority,
        }
    });
    let custody = InitialImageCustodySlotV1::BootstrapPreparing {
        binding,
        pin,
        owner,
        prepared: false,
        delivery_provenance,
    };
    let delivery_key = delivery_provenance.map(|provenance| provenance.delivery_key());
    install.publish_with_bootstrap_delivery(custody, delivery_key, commitment);
    Ok(binding)
}

/// One-shot resource/image preparation completion.  This mechanism does not
/// know whether the image was ELF, KEX, or PE; libOS calls it only after its
/// complete loader and resource preparation suffix succeeds.
fn mark_initial_image_prepared_inner(
    pid: u32,
    root: u64,
    creator_pid: Option<u32>,
) -> Result<(), ProcError> {
    let slot_index = slot_index(pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    let state = core::mem::replace(
        &mut registry.slots[slot_index],
        InitialImageCustodySlotV1::Committing { pid, creator_pid },
    );
    match state {
        InitialImageCustodySlotV1::DynamicCreating {
            binding,
            pin,
            owner,
        } => {
            let identity = ProcExecutionAddressIdentityV1 {
                pid,
                root,
                address_revision: binding.target_address_revision,
            };
            if creator_pid != Some(binding.initiator_pid) {
                registry.slots[slot_index] = InitialImageCustodySlotV1::DynamicCreating {
                    binding,
                    pin,
                    owner,
                };
                return Err(ProcError::InvalidPid);
            }
            if binding.target_pid != pid
                || binding.target_root != root
                || !pin_matches_identity(&pin, identity)
                || !proc_entry_matches_closed_identity(
                    identity,
                    abi::proc::ENV_CREATION_PHASE_CREATING,
                )
                || !proc_entry_matches_creator(
                    identity,
                    binding.initiator_pid,
                    abi::proc::ENV_CREATION_PHASE_CREATING,
                )
            {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = match owner.prepare(binding) {
                Ok(owner) => owner,
                Err(_) => {
                    registry.slots[slot_index] =
                        InitialImageCustodySlotV1::QuarantinedClosed { pid };
                    return Err(ProcError::Busy);
                }
            };
            registry.slots[slot_index] = InitialImageCustodySlotV1::DynamicPrepared {
                binding,
                pin,
                owner,
            };
            Ok(())
        }
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding,
            pin,
            owner,
            prepared: false,
            delivery_provenance,
        } => {
            let identity = ProcExecutionAddressIdentityV1 {
                pid,
                root,
                address_revision: binding.identity.address_revision,
            };
            let delivery_identity_exact = match delivery_provenance {
                Some(provenance) => {
                    registry.bootstrap_delivery_keys[slot_index] == Some(provenance.delivery_key())
                        && provenance.binding == binding
                        && creator_pid == Some(provenance.creator_pid)
                }
                None => {
                    registry.bootstrap_delivery_keys[slot_index].is_none() && creator_pid.is_none()
                }
            };
            if !delivery_identity_exact {
                registry.slots[slot_index] = InitialImageCustodySlotV1::BootstrapPreparing {
                    binding,
                    pin,
                    owner,
                    prepared: false,
                    delivery_provenance,
                };
                return Err(ProcError::InvalidPid);
            }
            if creator_pid.is_some_and(|creator_pid| {
                !proc_entry_matches_creator(
                    identity,
                    creator_pid,
                    abi::proc::ENV_CREATION_PHASE_CREATING,
                )
            }) {
                registry.slots[slot_index] = InitialImageCustodySlotV1::BootstrapPreparing {
                    binding,
                    pin,
                    owner,
                    prepared: false,
                    delivery_provenance,
                };
                return Err(ProcError::InvalidPid);
            }
            if binding.identity.pid != pid
                || binding.identity.root != root
                || !pin_matches_identity(&pin, identity)
                || !proc_entry_matches_closed_identity(
                    identity,
                    abi::proc::ENV_CREATION_PHASE_CREATING,
                )
            {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let prepared_phase = if delivery_provenance.is_some() {
                match crate::sched::execution_retirement::begin_delivered_bootstrap_prepared_phase_v1(pid) {
                    Ok(phase) => Some(phase),
                    Err(_) => {
                        registry.slots[slot_index] = InitialImageCustodySlotV1::BootstrapPreparing {
                            binding, pin, owner, prepared: false, delivery_provenance,
                        };
                        return Err(ProcError::Busy);
                    }
                }
            } else {
                None
            };
            registry.slots[slot_index] = InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                pin,
                owner,
                prepared: true,
                delivery_provenance,
            };
            // A successful prepared transition is the libOS acknowledgement
            // that the delivered envelope was accepted. Reconciliation is a
            // negative-delivery path and must no longer be able to tear down
            // this validated target.
            registry.bootstrap_delivery_keys[slot_index] = None;
            registry.bootstrap_delivery_reconcile_in_progress[slot_index] = false;
            if let Some(phase) = prepared_phase {
                phase.commit();
            }
            Ok(())
        }
        other => {
            registry.slots[slot_index] = other;
            Err(ProcError::Busy)
        }
    }
}

/// Creator-authorized one-shot preparation transition used by the syscall
/// boundary.  Authorization is checked against the retained non-Copy custody
/// and the exact Proc creation authority; no copyable binding can recreate it.
pub(crate) fn mark_initial_image_prepared_by_creator(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> Result<(), ProcError> {
    if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) || creator_pid == pid {
        return Err(ProcError::InvalidPid);
    }
    mark_initial_image_prepared_inner(pid, root, Some(creator_pid))
}

/// Creatorless bootstrap completion is an internal boot-only mechanism.  The
/// dynamic branch rejects this path, so a syscall caller can never bypass the
/// retained A4.0 initiator authority.
pub(crate) fn mark_initial_image_prepared(pid: u32, root: u64) -> Result<(), ProcError> {
    mark_initial_image_prepared_inner(pid, root, None)
}

/// Reserve Proc phase under the retained image slot, preserving the existing
/// INITIAL_IMAGE_CUSTODY -> PROC_TABLE lock order. The syscall caller retains
/// the authenticated init/abort RES reservation throughout this operation.
pub(crate) fn reserve_initial_image_creator_phase(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
    destination: crate::sched::execution_retirement::PreparedBootstrapCloseV1,
) -> Result<(), ProcError> {
    use crate::sched::execution_retirement::PreparedBootstrapCloseV1;
    let slot_index = slot_index(pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    let (prepared, bootstrap) = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicCreating { binding, .. }
            if binding.initiator_pid == creator_pid
                && binding.target_pid == pid
                && binding.target_root == root =>
        {
            (false, false)
        }
        InitialImageCustodySlotV1::DynamicPrepared { binding, .. }
            if binding.initiator_pid == creator_pid
                && binding.target_pid == pid
                && binding.target_root == root =>
        {
            (true, false)
        }
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding,
            prepared,
            delivery_provenance: Some(provenance),
            ..
        } if provenance.creator_pid == creator_pid
            && provenance.binding == *binding
            && binding.identity.pid == pid
            && binding.identity.root == root =>
        {
            (*prepared, true)
        }
        _ => return Err(ProcError::Busy),
    };
    match (destination, prepared, bootstrap) {
        (PreparedBootstrapCloseV1::Commit, true, true) => {
            super::reserve_prepared_bootstrap_creation_commit(
                pid,
                creator_pid,
                abort_res_id,
                abort_generation,
                root,
            )
        }
        (PreparedBootstrapCloseV1::Abort, true, true) => {
            super::reserve_prepared_bootstrap_creation_abort(
                pid,
                creator_pid,
                abort_res_id,
                abort_generation,
                root,
            )
        }
        (PreparedBootstrapCloseV1::Commit, true, false) => {
            super::reserve_creation_commit(pid, creator_pid, abort_res_id, abort_generation, root)
        }
        (PreparedBootstrapCloseV1::Abort, _, _) => {
            super::reserve_creation_abort(pid, creator_pid, abort_res_id, abort_generation, root)
        }
        _ => Err(ProcError::Busy),
    }
}

fn initial_image_owned_by_creator_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
    expected_prepared: Option<bool>,
) -> bool {
    let Ok(slot_index) = slot_index(pid) else {
        return false;
    };
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    let (identity, pin, retained_creator, prepared, binding_exact) =
        match &registry.slots[slot_index] {
            InitialImageCustodySlotV1::DynamicCreating { binding, pin, .. } => (
                ProcExecutionAddressIdentityV1 {
                    pid,
                    root,
                    address_revision: binding.target_address_revision,
                },
                pin,
                binding.initiator_pid,
                false,
                binding.target_pid == pid && binding.target_root == root,
            ),
            InitialImageCustodySlotV1::DynamicPrepared { binding, pin, .. } => (
                ProcExecutionAddressIdentityV1 {
                    pid,
                    root,
                    address_revision: binding.target_address_revision,
                },
                pin,
                binding.initiator_pid,
                true,
                binding.target_pid == pid && binding.target_root == root,
            ),
            InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                pin,
                prepared,
                delivery_provenance: Some(provenance),
                ..
            } => (
                ProcExecutionAddressIdentityV1 {
                    pid,
                    root,
                    address_revision: binding.identity.address_revision,
                },
                pin,
                provenance.creator_pid,
                *prepared,
                provenance.binding == *binding
                    && binding.identity.pid == pid && binding.identity.root == root
                    && (!*prepared || crate::sched::execution_retirement::delivered_bootstrap_prepared_phase_is_exact_v1(pid)),
            ),
            _ => return false,
        };
    binding_exact
        && retained_creator == creator_pid
        && expected_prepared.map_or(true, |expected| prepared == expected)
        && pin_matches_identity(pin, identity)
        // Abort also owns a partially loaded image: entry/stack installation
        // is required only before prepare/commit, never before exact teardown.
        && proc_entry_matches_identity(
            identity,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            expected_prepared.is_some(),
        )
        && proc_entry_matches_creator(
            identity,
            creator_pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
        )
}

pub(crate) enum InitialImageCaptureError {
    RegistryContended,
    InvalidOwner,
}

/// Retains the actual unprepared image slot through a bounded memory effect.
/// Root/capability and MappingLease authority must already be held by the
/// caller. Try-lock avoids waiting on a registry transition under that custody.
#[must_use = "initial-image phase custody must cover the complete memory effect"]
pub(crate) struct InitialImageMutationCustodyV1 {
    registry: crate::sync::MutexGuard<'static, InitialImageCustodyRegistryV1>,
    pid: u32,
    root: u64,
    creator_pid: u32,
}

impl InitialImageMutationCustodyV1 {
    /// Only this held actual unprepared Creating slot may start a declared
    /// publication. Source/Root CAP and RES authority are separate caller guards.
    pub(crate) fn begin_readonly_capability_publication(
        &mut self,
        input_digest: abi::proof::Digest256,
        cap: crate::cap::Capability,
    ) -> Result<(usize, abi::proof::Digest256), ProcError> {
        if !self.revalidate() {
            return Err(ProcError::Busy);
        }
        let index = slot_index(self.pid)?;
        let commitment = self.registry.readonly_cap_commitments[index]
            .as_mut()
            .ok_or(ProcError::Busy)?;
        let entry = commitment
            .begin(self.pid, self.root, input_digest, cap)
            .ok_or(ProcError::Busy)?;
        Ok((entry, commitment.sealed_digest()))
    }
    pub(crate) fn finish_readonly_capability_publication(
        &mut self,
        index: usize,
        publication_epoch: u64,
    ) -> Result<(), ProcError> {
        let slot = slot_index(self.pid)?;
        self.registry.readonly_cap_commitments[slot]
            .as_mut()
            .filter(|c| c.matches_handoff(self.pid, self.root))
            .is_some_and(|c| c.finish(index, publication_epoch))
            .then_some(())
            .ok_or(ProcError::Busy)
    }
    pub(crate) fn capture(
        pid: u32,
        root: u64,
        creator_pid: u32,
    ) -> Result<Self, InitialImageCaptureError> {
        let Some(registry) = INITIAL_IMAGE_CUSTODY.try_lock() else {
            return Err(InitialImageCaptureError::RegistryContended);
        };
        let owner = Self {
            registry,
            pid,
            root,
            creator_pid,
        };
        owner
            .revalidate()
            .then_some(owner)
            .ok_or(InitialImageCaptureError::InvalidOwner)
    }

    pub(crate) fn matches_target(&self, pid: u32, root: u64) -> bool {
        self.pid == pid && self.root == root
    }

    /// Call outside ProcMem's record mutex: this checks Proc mirrors as well
    /// as the retained slot, so it must not invert the Proc -> ProcMem order.
    pub(crate) fn revalidate(&self) -> bool {
        let Some(entry) = PROC_TABLE.lock().get_opt(self.pid) else {
            return false;
        };
        self.matches_proc_entry(entry)
    }

    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    fn matches_proc_entry(&self, entry: super::aarch_registration_core::ProcEntry) -> bool {
        let Ok(index) = slot_index(self.pid) else {
            return false;
        };
        let pin = match &self.registry.slots[index] {
            InitialImageCustodySlotV1::DynamicCreating {
                binding,
                pin,
                owner,
            } if owner.binding() == *binding
                && binding.target_pid == self.pid
                && binding.target_root == self.root
                && binding.initiator_pid == self.creator_pid
                && binding.target_address_revision == pin.address_revision() =>
            {
                pin
            }
            InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                pin,
                owner,
                prepared: false,
                ..
            } if owner.binding() == *binding
                && binding.identity.pid == self.pid
                && binding.identity.root == self.root
                && binding.identity.address_revision == pin.address_revision() =>
            {
                pin
            }
            _ => return false,
        };
        let current =
            super::execution_address_identity::proc_execution_address_identity_for_pid(self.pid);
        pin.pid() == self.pid
            && pin.root() == self.root
            && pin.revalidate()
            && !initial_image_creator_exit_gate_blocks_exact(&self.registry, self.creator_pid)
            && crate::memory::image_copy::ImageCopyContextV1 {
                pid: self.pid,
                root: self.root,
                address_revision: pin.address_revision(),
                creator_pid: self.creator_pid,
            }
            .matches_creation_observation(
                current.map(|identity| (identity.pid, identity.root, identity.address_revision)),
                entry.cr3_phys,
                entry.creation_phase,
                entry.creation_root,
                entry.creation_creator_pid,
            )
    }
    /// Publish Proc entry/stack and invalidate the saved snapshot while both
    /// writers and the unprepared image owner are retained. An error from the
    /// raw Proc setter is mutation-zero; no ordinary error follows its success.
    pub(crate) fn publish_entry_stack(
        &self,
        request: crate::memory::image_entry::ImageEntryRequestV1,
        mut authority_is_exact: impl FnMut() -> bool,
    ) -> Result<(), InitialImageCaptureError> {
        use InitialImageCaptureError::{InvalidOwner, RegistryContended};
        if !self.revalidate() || !authority_is_exact() {
            return Err(InvalidOwner);
        }
        let mut table = PROC_TABLE.lock();
        let current = table.get_opt(self.pid).ok_or(InvalidOwner)?;
        if !self.matches_proc_entry(current) {
            return Err(InvalidOwner);
        }
        let context =
            crate::arch::aarch64::usermode::context::PreparedInitialImageContextResetV1::prepare(
                self,
            )
            .map_err(|contended| {
                if contended {
                    RegistryContended
                } else {
                    InvalidOwner
                }
            })?;
        if !authority_is_exact() {
            return Err(InvalidOwner);
        }
        table
            .set_entry_stack(self.pid, request.entry(), request.stack())
            .map_err(|_| InvalidOwner)?;
        context.commit_infallible();
        if !authority_is_exact()
            || !table.get_opt(self.pid).is_some_and(|entry| {
                self.matches_proc_entry(entry)
                    && entry.entry == request.entry()
                    && entry.stack == request.stack()
            })
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        Ok(())
    }
}

/// Authorization-only preflight for the prepared syscall. This deliberately
/// does not bless pin, Proc phase, or core-state integrity: once the retained
/// creator is authenticated, any such internal drift is an unknown outcome
/// and must be quarantined instead of being reported as a harmless caller
/// error.
pub(crate) fn initial_image_creator_authorized_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> bool {
    let Ok(slot_index) = slot_index(pid) else {
        return false;
    };
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicCreating { binding, .. }
        | InitialImageCustodySlotV1::DynamicPrepared { binding, .. } => {
            binding.target_pid == pid
                && binding.target_root == root
                && binding.initiator_pid == creator_pid
        }
        InitialImageCustodySlotV1::BootstrapPreparing { binding, .. } => {
            let identity = ProcExecutionAddressIdentityV1 {
                pid,
                root,
                address_revision: binding.identity.address_revision,
            };
            binding.identity.pid == pid
                && binding.identity.root == root
                && proc_entry_matches_creator(
                    identity,
                    creator_pid,
                    abi::proc::ENV_CREATION_PHASE_CREATING,
                )
        }
        _ => false,
    }
}

/// Observe only an already terminally closed initial-image outcome for one
/// exact full-generation PID.
///
/// This grants no transition authority.  It exists so the syscall boundary
/// can acknowledge a linear libOS owner's final Drop after the Kernel already
/// consumed the same abort generation while closing an unknown outcome.  A
/// cleared mechanism slot counts only when both Proc and execution-admission
/// mirrors are `POISONED`; a successfully committed/runnable target can never
/// satisfy this predicate.
pub(crate) fn initial_image_terminally_closed_exact(pid: u32) -> bool {
    let Ok(slot_index) = slot_index(pid) else {
        return false;
    };
    let slot_state = {
        let registry = INITIAL_IMAGE_CUSTODY.lock();
        match &registry.slots[slot_index] {
            InitialImageCustodySlotV1::QuarantinedClosed { pid: marker } if *marker == pid => 1,
            InitialImageCustodySlotV1::Empty => 2,
            _ => 0,
        }
    };
    match slot_state {
        1 | 2 => {
            // This observation-only helper returns a best-effort snapshot and
            // therefore does not hold INITIAL_IMAGE_CUSTODY while entering
            // Proc/admission locks.  The mutating acknowledgement publisher
            // below revalidates the same mirrors atomically under the registry
            // lock; callers must not treat this snapshot itself as authority.
            let proc_phase = PROC_TABLE
                .lock()
                .get_opt(pid)
                .map(|entry| entry.creation_phase);
            let admission_poisoned =
                crate::sched::execution_retirement::creation_admission_matches_exact(
                    pid,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                );
            terminal_close_observations_are_exact(slot_state, proc_phase, admission_poisoned)
        }
        _ => false,
    }
}

fn terminal_close_observations_are_exact(
    slot_state: u8,
    proc_phase: Option<u8>,
    admission_poisoned: bool,
) -> bool {
    matches!(slot_state, 1 | 2)
        && proc_phase == Some(abi::proc::ENV_CREATION_PHASE_POISONED)
        && admission_poisoned
}

/// Exact terminal observation while the original abort RES generation is
/// still live.  Unlike the consumed-generation acknowledgement below, this
/// path can bind the caller-supplied root to the still-retained Proc creation
/// journal before releasing that live authority.
pub(crate) fn initial_image_terminally_closed_live_transaction_exact(
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_res_id: u32,
    abort_generation: u16,
) -> bool {
    if !initial_image_terminally_closed_exact(target_pid) {
        return false;
    }
    let exact_proc = PROC_TABLE.lock().get_opt(target_pid).is_some_and(|entry| {
        entry.creation_phase == abi::proc::ENV_CREATION_PHASE_POISONED
            && entry.creation_creator_pid == creator_pid
            && entry.creation_abort_res_id == abort_res_id
            && entry.creation_abort_generation == abort_generation
            && entry.creation_root == root
            && entry.cr3_phys == root
    });
    exact_proc
        && crate::sched::execution_retirement::creation_admission_matches_exact(
            target_pid,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
}

/// Install an exact replay acknowledgement before releasing the abort RES
/// generation whose authenticated operation ended in terminal quarantine.
///
/// The consumed witness was created while the exact generation guard was held,
/// so an error suffix may install the acknowledgement either immediately
/// before release or after a failed post-release teardown without re-running
/// expiry policy. This function owns no policy or resource transition.
pub(crate) fn record_initial_image_closed_transaction_exact(
    authenticated: InitialImageAuthenticatedAbortGenerationV1,
) {
    let InitialImageAuthenticatedAbortGenerationV1 {
        target_pid,
        creator_pid,
        root,
        abort_cap,
        abort_authority,
        _not_copy_or_send: _,
    } = authenticated;
    let abort_meta = abort_authority.meta;
    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    if !abi::proc::exact_pid_identity_is_valid_v1(target_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(creator_pid)
        || creator_pid == target_pid
        || root == 0
        || abort_meta.owner != creator_pid
        || abort_meta.generation == 0
        || abort_authority.incarnation == 0
        || abort_res.ty() != abi::proc::ENV_ABORT_RESOURCE_TYPE
        || abort_res.payload() != target_pid
        || abort_cap.rights != crate::cap::Rights::A.bits()
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    let slot_index =
        slot_index(target_pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    let exact = InitialImageClosedTransactionAckV1 {
        target_pid,
        creator_pid,
        root,
        abort_cap,
        abort_authority,
    };
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    let slot_state = match registry.slots[slot_index] {
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if pid == target_pid => 1,
        InitialImageCustodySlotV1::Empty => 2,
        _ => 0,
    };
    // Publish the exact acknowledgement under the same registry lock that
    // serializes quarantine retirement and PID-slot reuse.  This closes the
    // otherwise possible check/retire/install race: a retired target cannot
    // acquire a fresh slot between the terminal mirror observation and the
    // acknowledgement write.  `mark_initial_image_prepared_inner` already
    // establishes the nested INITIAL -> Proc order.  Retirement observes Proc
    // and admission in separate temporary guards, drops them, and only then
    // enters INITIAL, so this atomic publication does not introduce an inverse
    // held-lock edge.
    let proc_phase = PROC_TABLE
        .lock()
        .get_opt(target_pid)
        .map(|entry| entry.creation_phase);
    let admission_poisoned = crate::sched::execution_retirement::creation_admission_matches_exact(
        target_pid,
        abi::proc::ENV_CREATION_PHASE_POISONED,
    );
    if !terminal_close_observations_are_exact(slot_state, proc_phase, admission_poisoned) {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    match registry.closed_transaction_acks[slot_index] {
        None => registry.closed_transaction_acks[slot_index] = Some(exact),
        Some(existing) if existing == exact => {}
        Some(_) => super::proc_group_exit_preclaimed_fail_stop(),
    }
}

/// Observation-only acknowledgement of one already-consumed abort generation.
///
/// No RES owner or copyable creation binding is mutated here.  The exact
/// registry record is observable only while both Proc and execution admission
/// still report `POISONED`; retirement cannot expose a stale closed result
/// after either mirror has cleared.  A stale token can therefore acknowledge
/// only its own exact terminal record and never authorize a new transition.
pub(crate) fn initial_image_closed_transaction_ack_exact(
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_cap: crate::cap::Capability,
) -> bool {
    let Ok(slot_index) = slot_index(target_pid) else {
        return false;
    };
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    if !closed_transaction_ack_matches_registry_exact(
        &registry,
        slot_index,
        target_pid,
        creator_pid,
        root,
        abort_cap,
    ) {
        return false;
    }
    let slot_state = match registry.slots[slot_index] {
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if pid == target_pid => 1,
        InitialImageCustodySlotV1::Empty => 2,
        _ => 0,
    };
    let proc_phase = PROC_TABLE
        .lock()
        .get_opt(target_pid)
        .map(|entry| entry.creation_phase);
    let admission_poisoned = crate::sched::execution_retirement::creation_admission_matches_exact(
        target_pid,
        abi::proc::ENV_CREATION_PHASE_POISONED,
    );
    terminal_close_observations_are_exact(slot_state, proc_phase, admission_poisoned)
}

fn closed_transaction_ack_matches_registry_exact(
    registry: &InitialImageCustodyRegistryV1,
    slot_index: usize,
    target_pid: u32,
    creator_pid: u32,
    root: u64,
    abort_cap: crate::cap::Capability,
) -> bool {
    let closed_slot = matches!(
        registry.slots[slot_index],
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if pid == target_pid
    ) || matches!(registry.slots[slot_index], InitialImageCustodySlotV1::Empty);
    closed_slot
        && registry.closed_transaction_acks[slot_index]
            .is_some_and(|ack| ack.matches_exact(target_pid, creator_pid, root, abort_cap))
}

/// Resolve the retained endpoint RES identity for one exact creator-owned
/// initial image. The caller must turn the returned metadata into a read pin
/// before crossing a preparation, abort, or commit transition.
///
/// Bootstrap/reserved initial images predate the dynamic endpoint protocol and
/// therefore return `Ok(None)`. A dynamic binding whose endpoint has rotated,
/// changed owner, or retired is rejected without trusting ring header state.
pub(crate) fn current_initial_image_endpoint_meta_by_creator_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> Result<
    Option<(
        crate::cap::resid::ResId,
        crate::cap::res_table::ResAuthoritySnapshotV1,
    )>,
    ProcError,
> {
    let slot_index = slot_index(pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    let binding = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicCreating { binding, .. }
        | InitialImageCustodySlotV1::DynamicPrepared { binding, .. }
            if binding.target_pid == pid
                && binding.target_root == root
                && binding.initiator_pid == creator_pid
                && binding.endpoint_pid == creator_pid =>
        {
            *binding
        }
        InitialImageCustodySlotV1::BootstrapPreparing { binding, .. }
            if binding.identity.pid == pid && binding.identity.root == root =>
        {
            return Ok(None);
        }
        _ => return Err(ProcError::Busy),
    };
    let endpoint_res = crate::cap::resid::ResId::make(
        abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
        binding.endpoint_pid,
    );
    let Some(authority) =
        crate::RES_TABLE
            .authority_snapshot_of(endpoint_res)
            .filter(|authority| {
                authority.meta.owner == binding.endpoint_pid
                    && u64::from(authority.meta.generation) == binding.endpoint_binding_generation
                    && authority.meta.generation != 0
                    && authority.incarnation != 0
            })
    else {
        return Err(ProcError::Busy);
    };
    Ok(Some((endpoint_res, authority)))
}

pub(crate) fn initial_image_preparable_by_creator_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> bool {
    initial_image_owned_by_creator_exact(pid, root, creator_pid, Some(false))
}

pub(crate) fn initial_image_abortable_by_creator_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> bool {
    initial_image_owned_by_creator_exact(pid, root, creator_pid, None)
}

pub(crate) fn initial_image_commit_ready_by_creator_exact(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> bool {
    initial_image_owned_by_creator_exact(pid, root, creator_pid, Some(true))
}

/// Observe the complete retained binding for one prepared EndpointBound
/// dynamic initial image.
///
/// The returned copy is correlation data only.  It grants no lifecycle,
/// creation, commit, or run-admission authority; the non-Copy prepared owner
/// remains in `INITIAL_IMAGE_CUSTODY` and is revalidated again by the commit
/// transition.  Keeping this lookup exact lets syscall 626 reject a fabricated
/// offer before reserving a lifecycle mailbox slot.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the D4 lifecycle offer syscall consumes this retained-binding preflight"
    )
)]
pub(crate) fn dynamic_prepared_initial_image_binding_by_creator_exact_v1(
    pid: u32,
    creator_pid: u32,
) -> Result<ExecutionCreationBindingV1, ProcError> {
    dynamic_prepared_initial_image_binding_for_admission_exact_v1(
        pid,
        creator_pid,
        abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
    )
}

pub(crate) fn dynamic_local_prepared_initial_image_binding_by_creator_exact_v1(
    pid: u32,
    creator_pid: u32,
) -> Result<ExecutionCreationBindingV1, ProcError> {
    dynamic_prepared_initial_image_binding_for_admission_exact_v1(
        pid,
        creator_pid,
        abi::execution_creation::EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1,
    )
}

fn dynamic_prepared_initial_image_binding_for_admission_exact_v1(
    pid: u32,
    creator_pid: u32,
    admission_class: u32,
) -> Result<ExecutionCreationBindingV1, ProcError> {
    let slot_index = slot_index(pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    let InitialImageCustodySlotV1::DynamicPrepared { binding, pin, .. } =
        &registry.slots[slot_index]
    else {
        return Err(ProcError::Busy);
    };
    let identity = ProcExecutionAddressIdentityV1 {
        pid,
        root: binding.target_root,
        address_revision: binding.target_address_revision,
    };
    if binding.target_pid != pid
        || binding.initiator_pid != creator_pid
        || binding.flags != admission_class
        || binding.endpoint_pid != creator_pid
        || !pin_matches_identity(pin, identity)
        || !proc_entry_matches_closed_identity(identity, abi::proc::ENV_CREATION_PHASE_CREATING)
        || !proc_entry_matches_creator(
            identity,
            creator_pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
        )
    {
        return Err(ProcError::Busy);
    }
    Ok(*binding)
}

pub(crate) fn bootstrap_prepared_initial_image_generation_by_creator_exact_v1(
    pid: u32,
    root: u64,
    creator_pid: u32,
) -> Result<u64, ProcError> {
    let slot_index = slot_index(pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    let InitialImageCustodySlotV1::BootstrapPreparing {
        binding,
        pin,
        prepared: true,
        delivery_provenance: Some(delivery_provenance),
        ..
    } = &registry.slots[slot_index]
    else {
        return Err(ProcError::Busy);
    };
    let identity = ProcExecutionAddressIdentityV1 {
        pid,
        root,
        address_revision: binding.identity.address_revision,
    };
    if binding.identity.pid != pid
        || binding.identity.root != root
        || binding.seal_generation == 0
        || delivery_provenance.creator_pid != creator_pid
        || !crate::sched::execution_retirement::delivered_bootstrap_prepared_phase_is_exact_v1(pid)
        || !pin_matches_identity(pin, identity)
        || !proc_entry_matches_closed_identity(identity, abi::proc::ENV_CREATION_PHASE_CREATING)
        || !proc_entry_matches_creator(
            identity,
            creator_pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
        )
    {
        return Err(ProcError::Busy);
    }
    Ok(binding.seal_generation)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageRequestReconcilePreflightV1 {
    Pending {
        binding: ExecutionCreationBindingV1,
    },
    TargetAbsent {
        receipt: abi::proc::EnvCreateReconcileReceiptV1,
    },
}

pub(crate) enum InitialImageRequestReconcileAuthorityPreflightV1 {
    Resume(InitialImageRequestReconcileAfterPinReleaseV1),
    Pending(InitialImageRequestReconcileAuthorityV1),
    TargetAbsent {
        receipt: abi::proc::EnvCreateReconcileReceiptV1,
    },
}

/// Non-Copy reconciliation authority derived only from retained Kernel state.
/// It intentionally contains no capability token or MAC: the original result
/// is unvalidated, while the exact Proc journal, retained creation binding,
/// current creator, and live RES-generation guard are sufficient to authorize
/// terminal closure without creating any new positive authority.
#[must_use = "request-key reconcile authority must close or restore its RES generation by Drop"]
pub(crate) struct InitialImageRequestReconcileAuthorityV1 {
    binding: ExecutionCreationBindingV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    abort_authority_guard: crate::cap::res_table::ResGenerationGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
}

#[must_use = "claimed request-key reconciliation must consume abort generation or fail-stop"]
pub(crate) struct InitialImageRequestReconcileClaimedAuthorityV1 {
    binding: ExecutionCreationBindingV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    abort_authority_guard: crate::cap::res_table::ResGenerationGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
    claim: InitialImageRequestReconcileClaimV1,
}

pub(crate) enum InitialImageRequestReconcileClaimV1 {
    OpenQuarantined {
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
    },
    RetainedQuarantine {
        binding: ExecutionCreationBindingV1,
    },
}

#[must_use = "request-key reconcile teardown custody must reach exact target absence"]
pub(crate) struct InitialImageRequestReconcileAfterPinReleaseV1 {
    binding: ExecutionCreationBindingV1,
    active: bool,
}

impl InitialImageRequestReconcileClaimV1 {
    pub(crate) fn binding(&self) -> ExecutionCreationBindingV1 {
        match self {
            Self::OpenQuarantined { binding, .. } | Self::RetainedQuarantine { binding } => {
                *binding
            }
        }
    }

    /// Release the address pin at the last possible point before Proc teardown.
    /// The returned non-Copy owner keeps the exact binding live until target
    /// absence is revalidated after the teardown suffix.
    pub(crate) fn release_pin_for_teardown(
        self,
    ) -> Result<InitialImageRequestReconcileAfterPinReleaseV1, Self> {
        match self {
            Self::OpenQuarantined { binding, pin } => match pin.release_exact() {
                Ok(()) => Ok(InitialImageRequestReconcileAfterPinReleaseV1 {
                    binding,
                    active: true,
                }),
                Err(pin) => Err(Self::OpenQuarantined { binding, pin }),
            },
            Self::RetainedQuarantine { binding } => {
                Ok(InitialImageRequestReconcileAfterPinReleaseV1 {
                    binding,
                    active: true,
                })
            }
        }
    }
}

impl InitialImageRequestReconcileAuthorityV1 {
    pub(crate) fn claim(
        self,
        request: &abi::proc::EnvCreateRequestV3,
        creator_pid: u32,
    ) -> Result<InitialImageRequestReconcileClaimedAuthorityV1, ProcError> {
        let abort_res = crate::cap::resid::ResId::make(
            abi::proc::ENV_ABORT_RESOURCE_TYPE,
            self.binding.target_pid,
        );
        if !self
            .abort_authority_guard
            .matches_authority_exact(abort_res, self.abort_authority)
        {
            return Err(ProcError::Busy);
        }
        let claim = claim_initial_image_request_key_reconcile(
            request,
            self.binding.target_pid,
            creator_pid,
        )?;
        if claim.binding() != self.binding {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        Ok(InitialImageRequestReconcileClaimedAuthorityV1 {
            binding: self.binding,
            abort_authority: self.abort_authority,
            abort_authority_guard: self.abort_authority_guard,
            claim,
        })
    }
}

impl InitialImageRequestReconcileClaimedAuthorityV1 {
    /// The request-key claim already made the target non-introducible. Commit
    /// the exact abort RES release and transfer the remaining address-pin /
    /// retained-quarantine custody into the teardown suffix.
    pub(crate) fn commit_abort_generation(self) -> InitialImageRequestReconcileClaimV1 {
        let Self {
            binding,
            abort_authority,
            abort_authority_guard,
            claim,
        } = self;
        if claim.binding() != binding {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let abort_res =
            crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, binding.target_pid);
        if !abort_authority_guard.matches_authority_exact(abort_res, abort_authority) {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        abort_authority_guard.commit_release();
        claim
    }
}

impl InitialImageRequestReconcileAfterPinReleaseV1 {
    pub(crate) fn binding(&self) -> ExecutionCreationBindingV1 {
        self.binding
    }

    pub(crate) fn defer(self) {
        let pid = self.binding.target_pid;
        let i = slot_index(pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if !self.active
            || !matches!(registry.slots[i], InitialImageCustodySlotV1::QuarantinedClosed { pid: p } if p == pid)
            || !DYNAMIC_CREATIONS
                .quarantined_record_for_target(pid)
                .is_some_and(|q| q.binding == self.binding)
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.slots[i] = InitialImageCustodySlotV1::DeferredRequest(self);
    }

    pub(crate) fn finish_target_absent(mut self) -> ExecutionCreationBindingV1 {
        if PROC_TABLE.lock().get_opt(self.binding.target_pid).is_some()
            || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(
                self.binding.target_pid,
            )
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        self.active = false;
        self.binding
    }
}

impl Drop for InitialImageRequestReconcileAfterPinReleaseV1 {
    fn drop(&mut self) {
        if self.active {
            super::proc_group_exit_preclaimed_fail_stop();
        }
    }
}

fn request_reconcile_receipt(
    binding: ExecutionCreationBindingV1,
    replayed: bool,
) -> abi::proc::EnvCreateReconcileReceiptV1 {
    abi::proc::EnvCreateReconcileReceiptV1 {
        version: abi::proc::ENV_CREATE_RECONCILE_RECEIPT_VERSION_V1,
        size: abi::proc::ENV_CREATE_RECONCILE_RECEIPT_SIZE_V1,
        state: abi::proc::ENV_CREATE_RECONCILE_STATE_TARGET_ABSENT_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        replayed: u8::from(replayed),
        returned_pid: binding.target_pid,
        reserved0: 0,
        binding,
    }
}

fn request_key_matches_binding(
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
    creator_pid: u32,
    binding: ExecutionCreationBindingV1,
) -> bool {
    abi::proc::env_create_request_key_matches_binding_v3(
        request,
        returned_pid,
        creator_pid,
        &binding,
    )
}

fn request_reconcile_ack_exact(
    registry: &InitialImageCustodyRegistryV1,
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
    creator_pid: u32,
) -> Option<abi::proc::EnvCreateReconcileReceiptV1> {
    let slot_index = slot_index(returned_pid).ok()?;
    let ack = registry.request_reconcile_acks[slot_index]?;
    request_key_matches_binding(request, returned_pid, creator_pid, ack.binding)
        .then(|| request_reconcile_receipt(ack.binding, true))
}

fn proc_journal_matches_request_reconcile_binding(
    binding: ExecutionCreationBindingV1,
    expected_phase: u8,
) -> bool {
    let abort_res =
        crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, binding.target_pid);
    PROC_TABLE
        .lock()
        .get_opt(binding.target_pid)
        .is_some_and(|entry| {
            entry.cr3_phys == binding.target_root
                && entry.creation_phase == expected_phase
                && entry.creation_creator_pid == binding.initiator_pid
                && entry.creation_root == binding.target_root
                && entry.creation_abort_res_id == abort_res.0
                && entry.creation_abort_generation != 0
        })
}

/// Observation-only request-key preflight. No result-buffer field or current
/// endpoint generation participates. All mutable work is deferred until the
/// syscall adapter has pinned the exact retained abort generation.
pub(crate) fn preflight_initial_image_request_key_reconcile(
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
    creator_pid: u32,
) -> Result<InitialImageRequestReconcilePreflightV1, ProcError> {
    if abi::proc::validate_env_create_request_v3(request).is_err()
        || !abi::proc::is_dynamic_pid_v1(returned_pid)
        || request.initiator_pid != creator_pid
    {
        return Err(ProcError::InvalidPid);
    }
    let slot_index = slot_index(returned_pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    if let Some(receipt) =
        request_reconcile_ack_exact(&registry, request, returned_pid, creator_pid)
    {
        if PROC_TABLE.lock().get_opt(returned_pid).is_none()
            && crate::sched::execution_retirement::creation_admission_is_cleared_exact(returned_pid)
        {
            return Ok(InitialImageRequestReconcilePreflightV1::TargetAbsent { receipt });
        }
        return Err(ProcError::Busy);
    }
    let (binding, expected_phase, pin_exact) = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicCreating { binding, pin, .. }
        | InitialImageCustodySlotV1::DynamicPrepared { binding, pin, .. } => (
            *binding,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            pin.revalidate(),
        ),
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if *pid == returned_pid => {
            let binding = DYNAMIC_CREATIONS
                .quarantined_record_for_target(returned_pid)
                .map(|record| record.binding)
                .ok_or(ProcError::Busy)?;
            (binding, abi::proc::ENV_CREATION_PHASE_POISONED, true)
        }
        _ => return Err(ProcError::Busy),
    };
    if !request_key_matches_binding(request, returned_pid, creator_pid, binding)
        || !pin_exact
        || !proc_journal_matches_request_reconcile_binding(binding, expected_phase)
    {
        return Err(ProcError::Busy);
    }
    Ok(InitialImageRequestReconcilePreflightV1::Pending { binding })
}

pub(crate) fn reserve_initial_image_request_key_reconcile_authority(
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
    creator_pid: u32,
) -> Result<InitialImageRequestReconcileAuthorityPreflightV1, ProcError> {
    {
        let i = slot_index(returned_pid)?;
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if let InitialImageCustodySlotV1::DeferredRequest(owner) = &registry.slots[i] {
            if !owner.active
                || abi::proc::validate_env_create_request_v3(request).is_err()
                || !abi::proc::is_dynamic_pid_v1(returned_pid)
                || request.initiator_pid != creator_pid
                || !request_key_matches_binding(request, returned_pid, creator_pid, owner.binding)
                || !DYNAMIC_CREATIONS
                    .quarantined_record_for_target(returned_pid)
                    .is_some_and(|q| q.binding == owner.binding)
                || !proc_journal_matches_request_reconcile_binding(
                    owner.binding,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                )
                || !crate::sched::execution_retirement::creation_admission_matches_exact(
                    returned_pid,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                )
            {
                return Err(ProcError::Busy);
            }
            let InitialImageCustodySlotV1::DeferredRequest(owner) = core::mem::replace(
                &mut registry.slots[i],
                InitialImageCustodySlotV1::QuarantinedClosed { pid: returned_pid },
            ) else {
                super::proc_group_exit_preclaimed_fail_stop();
            };
            return Ok(InitialImageRequestReconcileAuthorityPreflightV1::Resume(
                owner,
            ));
        }
    }
    let binding =
        match preflight_initial_image_request_key_reconcile(request, returned_pid, creator_pid)? {
            InitialImageRequestReconcilePreflightV1::TargetAbsent { receipt } => {
                return Ok(
                    InitialImageRequestReconcileAuthorityPreflightV1::TargetAbsent { receipt },
                );
            }
            InitialImageRequestReconcilePreflightV1::Pending { binding } => binding,
        };
    let abort_res =
        crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, returned_pid);
    let Some(journal_generation) = PROC_TABLE
        .lock()
        .get_opt(returned_pid)
        .filter(|entry| {
            entry.creation_abort_res_id == abort_res.0
                && entry.creation_abort_generation != 0
                && entry.creation_creator_pid == creator_pid
                && entry.creation_root == binding.target_root
                && entry.cr3_phys == binding.target_root
        })
        .map(|entry| entry.creation_abort_generation)
    else {
        return Err(ProcError::Busy);
    };
    let Some(abort_authority) =
        crate::RES_TABLE
            .authority_snapshot_of(abort_res)
            .filter(|authority| {
                authority.meta.owner == creator_pid
                    && authority.meta.generation == journal_generation
                    && authority.incarnation != 0
            })
    else {
        return Err(ProcError::Busy);
    };
    let abort_authority_guard = crate::RES_TABLE
        .reserve_authority(abort_res, abort_authority)
        .map_err(|_| ProcError::Busy)?;
    if !abort_authority_guard.matches_authority_exact(abort_res, abort_authority) {
        return Err(ProcError::Busy);
    }
    match preflight_initial_image_request_key_reconcile(request, returned_pid, creator_pid)? {
        InitialImageRequestReconcilePreflightV1::Pending { binding: current }
            if current == binding => {}
        InitialImageRequestReconcilePreflightV1::Pending { .. }
        | InitialImageRequestReconcilePreflightV1::TargetAbsent { .. } => {
            return Err(ProcError::Busy);
        }
    }
    Ok(InitialImageRequestReconcileAuthorityPreflightV1::Pending(
        InitialImageRequestReconcileAuthorityV1 {
            binding,
            abort_authority,
            abort_authority_guard,
        },
    ))
}

/// Atomically consume an open request-key match into non-introducible
/// quarantine after the syscall adapter pinned and authenticated the exact
/// abort generation. A target already quarantined by endpoint rotation is
/// accepted only when its retained core binding matches the same request key.
pub(crate) fn claim_initial_image_request_key_reconcile(
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
    creator_pid: u32,
) -> Result<InitialImageRequestReconcileClaimV1, ProcError> {
    let slot_index = slot_index(returned_pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if request_reconcile_ack_exact(&registry, request, returned_pid, creator_pid).is_some() {
        return Err(ProcError::Busy);
    }
    let state = core::mem::replace(
        &mut registry.slots[slot_index],
        InitialImageCustodySlotV1::QuarantinedClosed { pid: returned_pid },
    );
    match state {
        InitialImageCustodySlotV1::DynamicCreating {
            binding,
            pin,
            owner,
        } if request_key_matches_binding(request, returned_pid, creator_pid, binding) => {
            owner
                .quarantine_unknown_outcome()
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            poison_surviving_target_after_creation_quarantine(returned_pid);
            return Ok(InitialImageRequestReconcileClaimV1::OpenQuarantined { binding, pin });
        }
        InitialImageCustodySlotV1::DynamicPrepared {
            binding,
            pin,
            owner,
        } if request_key_matches_binding(request, returned_pid, creator_pid, binding) => {
            owner
                .quarantine_unknown_outcome()
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            poison_surviving_target_after_creation_quarantine(returned_pid);
            return Ok(InitialImageRequestReconcileClaimV1::OpenQuarantined { binding, pin });
        }
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if pid == returned_pid => {
            let Some(binding) = DYNAMIC_CREATIONS
                .quarantined_record_for_target(returned_pid)
                .map(|record| record.binding)
                .filter(|binding| {
                    request_key_matches_binding(request, returned_pid, creator_pid, *binding)
                })
            else {
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            };
            if !proc_journal_matches_request_reconcile_binding(
                binding,
                abi::proc::ENV_CREATION_PHASE_POISONED,
            ) || !crate::sched::execution_retirement::creation_admission_matches_exact(
                returned_pid,
                abi::proc::ENV_CREATION_PHASE_POISONED,
            ) {
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            return Ok(InitialImageRequestReconcileClaimV1::RetainedQuarantine { binding });
        }
        other => {
            registry.slots[slot_index] = other;
            return Err(ProcError::Busy);
        }
    }
}

/// Publish replayable absence only after the exact full-generation target and
/// its execution-admission mirror are gone. This record never blocks or owns a
/// later PID generation.
pub(crate) fn record_initial_image_request_key_target_absent(
    binding: ExecutionCreationBindingV1,
) -> abi::proc::EnvCreateReconcileReceiptV1 {
    let slot_index = slot_index(binding.target_pid)
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if PROC_TABLE.lock().get_opt(binding.target_pid).is_some()
        || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(
            binding.target_pid,
        )
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    registry.request_reconcile_acks[slot_index] =
        Some(InitialImageRequestReconcileAckV1 { binding });
    request_reconcile_receipt(binding, false)
}

pub(crate) enum BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1 {
    Resume(BootstrapInitialImageDeliveryAfterPinReleaseV1),
    Pending(BootstrapInitialImageDeliveryReconcileAuthorityV1),
    TargetAbsent {
        receipt: abi::proc::BootstrapInitialImageReconcileReceiptV1,
    },
}

#[must_use = "bootstrap delivery reconcile authority must close or restore its generation"]
pub(crate) struct BootstrapInitialImageDeliveryReconcileAuthorityV1 {
    key: InitialImageBootstrapDeliveryKeyV1,
    abort_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    abort_authority_guard: crate::cap::res_table::ResGenerationGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
}

pub(crate) enum BootstrapInitialImageDeliveryReconcileClaimV1 {
    OpenQuarantined {
        key: InitialImageBootstrapDeliveryKeyV1,
        pin: ProcExecutionAddressIdentityPinV1,
    },
    RetainedQuarantine {
        key: InitialImageBootstrapDeliveryKeyV1,
    },
}

#[must_use = "bootstrap reconcile teardown custody must reach exact target absence"]
pub(crate) struct BootstrapInitialImageDeliveryAfterPinReleaseV1 {
    key: InitialImageBootstrapDeliveryKeyV1,
    active: bool,
}

fn bootstrap_reconcile_receipt(
    creator_pid: u32,
    binding: BootstrapInitialImageBindingV1,
    replayed: bool,
) -> abi::proc::BootstrapInitialImageReconcileReceiptV1 {
    abi::proc::BootstrapInitialImageReconcileReceiptV1 {
        version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_VERSION_V1,
        size: abi::proc::BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_SIZE_V1,
        state: abi::proc::BOOTSTRAP_INITIAL_IMAGE_RECONCILE_STATE_TARGET_ABSENT_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        replayed: u8::from(replayed),
        returned_pid: binding.identity.pid,
        expected_reserved_pid: binding.identity.pid,
        creator_pid,
        reserved0: 0,
        target_root: binding.identity.root,
        seal_generation: binding.seal_generation,
        target_address_revision: binding.identity.address_revision,
    }
}

fn bootstrap_delivery_key_is_valid(
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(expected_pid)
        && abi::proc::pid_slot_v1(expected_pid) < abi::proc::PID_RESERVED_SERVICE_BOUND_V1
        && abi::proc::pid_generation_v1(expected_pid) == 0
        && delivery_epoch != 0
        && delivery_epoch <= abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
        && abi::proc::exact_pid_identity_is_valid_v1(creator_pid)
        && creator_pid != expected_pid
}

fn bootstrap_delivery_key_matches_exact(
    key: InitialImageBootstrapDeliveryKeyV1,
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> bool {
    let abort_res =
        crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, expected_pid);
    bootstrap_delivery_key_is_valid(expected_pid, delivery_epoch, creator_pid)
        && key.creator_pid == creator_pid
        && key.binding.identity.pid == expected_pid
        && key.binding.seal_generation == delivery_epoch
        && key.abort_authority.meta.owner == creator_pid
        && key.abort_authority.meta.generation != 0
        && key.abort_authority.incarnation != 0
        && abort_res.0 != 0
}

fn bootstrap_delivery_abort_authority_matches_exact(
    key: InitialImageBootstrapDeliveryKeyV1,
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
    current: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> bool {
    bootstrap_delivery_key_matches_exact(key, expected_pid, delivery_epoch, creator_pid)
        && current == key.abort_authority
}

fn bootstrap_binding_matches_delivery_key(
    binding: BootstrapInitialImageBindingV1,
    key: InitialImageBootstrapDeliveryKeyV1,
    expected_phase: u8,
) -> bool {
    binding == key.binding
        && binding.seal_generation != 0
        && binding.identity.root != 0
        && binding.identity.address_revision != 0
        && proc_journal_matches_bootstrap_delivery(binding, key.creator_pid, expected_phase)
}

fn proc_journal_matches_bootstrap_delivery(
    binding: BootstrapInitialImageBindingV1,
    creator_pid: u32,
    expected_phase: u8,
) -> bool {
    let abort_res =
        crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, binding.identity.pid);
    PROC_TABLE
        .lock()
        .get_opt(binding.identity.pid)
        .is_some_and(|entry| {
            entry.cr3_phys == binding.identity.root
                && entry.creation_phase == expected_phase
                && entry.creation_creator_pid == creator_pid
                && entry.creation_root == binding.identity.root
                && entry.creation_abort_res_id == abort_res.0
                && entry.creation_abort_generation != 0
        })
}

fn bootstrap_reconcile_ack_exact(
    registry: &InitialImageCustodyRegistryV1,
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> Option<abi::proc::BootstrapInitialImageReconcileReceiptV1> {
    let slot_index = slot_index(expected_pid).ok()?;
    if !matches!(registry.slots[slot_index], InitialImageCustodySlotV1::Empty) {
        return None;
    }
    let ack = registry.bootstrap_reconcile_acks[slot_index]?;
    (ack.creator_pid == creator_pid
        && bootstrap_delivery_key_is_valid(expected_pid, delivery_epoch, creator_pid)
        && ack.binding.identity.pid == expected_pid
        && ack.binding.seal_generation == delivery_epoch)
        .then(|| bootstrap_reconcile_receipt(creator_pid, ack.binding, true))
}

fn preflight_bootstrap_initial_image_delivery_reconcile(
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> Result<
    Result<InitialImageBootstrapDeliveryKeyV1, abi::proc::BootstrapInitialImageReconcileReceiptV1>,
    ProcError,
> {
    if !bootstrap_delivery_key_is_valid(expected_pid, delivery_epoch, creator_pid) {
        return Err(ProcError::InvalidPid);
    }
    let slot_index = slot_index(expected_pid)?;
    let registry = INITIAL_IMAGE_CUSTODY.lock();
    // A replay ACK is authoritative only while this exact reserved slot is
    // empty. Reserved PIDs are reused with a new seal/address revision; an
    // older ACK must never shadow a newer BootstrapPreparing transaction for
    // the same PID and creator.
    if matches!(registry.slots[slot_index], InitialImageCustodySlotV1::Empty) {
        let receipt =
            bootstrap_reconcile_ack_exact(&registry, expected_pid, delivery_epoch, creator_pid)
                .ok_or(ProcError::Busy)?;
        if PROC_TABLE.lock().get_opt(expected_pid).is_none()
            && crate::sched::execution_retirement::creation_admission_is_cleared_exact(expected_pid)
        {
            return Ok(Err(receipt));
        }
        return Err(ProcError::Busy);
    }
    let key = registry.bootstrap_delivery_keys[slot_index]
        .filter(|key| {
            bootstrap_delivery_key_matches_exact(*key, expected_pid, delivery_epoch, creator_pid)
        })
        .ok_or(ProcError::Busy)?;
    let (binding, expected_phase, pin_exact) = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding,
            pin,
            prepared: false,
            delivery_provenance: Some(provenance),
            ..
        } if provenance.delivery_key() == key => (
            *binding,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            pin.revalidate(),
        ),
        InitialImageCustodySlotV1::BootstrapPreparing { .. } => {
            // A live 622 selector and its retained private lifecycle
            // provenance are one invariant. Treat duplicated-state drift as
            // corruption, never as authority for a best-effort teardown.
            super::proc_group_exit_preclaimed_fail_stop();
        }
        InitialImageCustodySlotV1::QuarantinedClosed { pid } if *pid == expected_pid => {
            let binding = BOOTSTRAP_CREATIONS
                .quarantined_record_for_target(expected_pid)
                .map(|record| record.binding)
                .ok_or(ProcError::Busy)?;
            (binding, abi::proc::ENV_CREATION_PHASE_POISONED, true)
        }
        _ => return Err(ProcError::Busy),
    };
    if !pin_exact || !bootstrap_binding_matches_delivery_key(binding, key, expected_phase) {
        return Err(ProcError::Busy);
    }
    Ok(Ok(key))
}

pub(crate) fn reserve_bootstrap_initial_image_delivery_reconcile_authority(
    expected_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> Result<BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1, ProcError> {
    {
        let i = slot_index(expected_pid)?;
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if let InitialImageCustodySlotV1::DeferredBootstrap(owner) = &registry.slots[i] {
            if !owner.active
                || !registry.bootstrap_delivery_reconcile_in_progress[i]
                || registry.bootstrap_delivery_keys[i] != Some(owner.key)
                || !bootstrap_delivery_key_matches_exact(
                    owner.key,
                    expected_pid,
                    delivery_epoch,
                    creator_pid,
                )
                || BOOTSTRAP_CREATIONS
                    .quarantined_record(owner.key.binding)
                    .is_none()
                || !bootstrap_binding_matches_delivery_key(
                    owner.key.binding,
                    owner.key,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                )
                || !crate::sched::execution_retirement::creation_admission_matches_exact(
                    expected_pid,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                )
            {
                return Err(ProcError::Busy);
            }
            let InitialImageCustodySlotV1::DeferredBootstrap(owner) = core::mem::replace(
                &mut registry.slots[i],
                InitialImageCustodySlotV1::QuarantinedClosed { pid: expected_pid },
            ) else {
                super::proc_group_exit_preclaimed_fail_stop();
            };
            return Ok(BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1::Resume(owner));
        }
    }
    let key = match preflight_bootstrap_initial_image_delivery_reconcile(
        expected_pid,
        delivery_epoch,
        creator_pid,
    )? {
        Ok(key) => key,
        Err(receipt) => {
            return Ok(
                BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1::TargetAbsent {
                    receipt,
                },
            );
        }
    };
    let abort_res =
        crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, expected_pid);
    let journal_matches = PROC_TABLE
        .lock()
        .get_opt(expected_pid)
        .is_some_and(|entry| {
            entry.creation_abort_res_id == abort_res.0
                && entry.creation_abort_generation == key.abort_authority.meta.generation
                && entry.creation_creator_pid == creator_pid
                && entry.creation_root == key.binding.identity.root
        });
    if !journal_matches {
        return Err(ProcError::Busy);
    }
    let abort_authority = crate::RES_TABLE
        .authority_snapshot_of(abort_res)
        .filter(|authority| {
            bootstrap_delivery_abort_authority_matches_exact(
                key,
                expected_pid,
                delivery_epoch,
                creator_pid,
                *authority,
            )
        })
        .ok_or(ProcError::Busy)?;
    let abort_authority_guard = crate::RES_TABLE
        .reserve_authority(abort_res, abort_authority)
        .map_err(|_| ProcError::Busy)?;
    if !abort_authority_guard.matches_authority_exact(abort_res, abort_authority) {
        return Err(ProcError::Busy);
    }
    match preflight_bootstrap_initial_image_delivery_reconcile(
        expected_pid,
        delivery_epoch,
        creator_pid,
    )? {
        Ok(current) if current == key => {}
        Ok(_) | Err(_) => return Err(ProcError::Busy),
    }
    Ok(
        BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1::Pending(
            BootstrapInitialImageDeliveryReconcileAuthorityV1 {
                key,
                abort_authority,
                abort_authority_guard,
            },
        ),
    )
}

impl BootstrapInitialImageDeliveryReconcileAuthorityV1 {
    pub(crate) fn claim(self) -> Result<BootstrapInitialImageDeliveryReconcileClaimV1, ProcError> {
        let target_pid = self.key.binding.identity.pid;
        let abort_res =
            crate::cap::resid::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, target_pid);
        if !self
            .abort_authority_guard
            .matches_authority_exact(abort_res, self.abort_authority)
        {
            return Err(ProcError::Busy);
        }
        let slot_index = slot_index(target_pid)?;
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.bootstrap_delivery_keys[slot_index] != Some(self.key) {
            return Err(ProcError::Busy);
        }
        let state = core::mem::replace(
            &mut registry.slots[slot_index],
            InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid },
        );
        let claim = match state {
            InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                pin,
                owner,
                prepared: false,
                delivery_provenance: Some(provenance),
            } if binding == self.key.binding && provenance.delivery_key() == self.key => {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                poison_surviving_target_after_creation_quarantine(binding.identity.pid);
                BootstrapInitialImageDeliveryReconcileClaimV1::OpenQuarantined {
                    key: self.key,
                    pin,
                }
            }
            InitialImageCustodySlotV1::BootstrapPreparing { .. } => {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            InitialImageCustodySlotV1::QuarantinedClosed { pid }
                if pid == target_pid
                    && BOOTSTRAP_CREATIONS
                        .quarantined_record(self.key.binding)
                        .is_some() =>
            {
                BootstrapInitialImageDeliveryReconcileClaimV1::RetainedQuarantine { key: self.key }
            }
            other => {
                registry.slots[slot_index] = other;
                return Err(ProcError::Busy);
            }
        };
        registry.bootstrap_delivery_reconcile_in_progress[slot_index] = true;
        if !self
            .abort_authority_guard
            .matches_authority_exact(abort_res, self.abort_authority)
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        self.abort_authority_guard.commit_release();
        Ok(claim)
    }
}

impl BootstrapInitialImageDeliveryReconcileClaimV1 {
    pub(crate) fn release_pin_for_teardown(
        self,
    ) -> Result<BootstrapInitialImageDeliveryAfterPinReleaseV1, Self> {
        match self {
            Self::OpenQuarantined { key, pin } => match pin.release_exact() {
                Ok(()) => Ok(BootstrapInitialImageDeliveryAfterPinReleaseV1 { key, active: true }),
                Err(pin) => Err(Self::OpenQuarantined { key, pin }),
            },
            Self::RetainedQuarantine { key } => {
                Ok(BootstrapInitialImageDeliveryAfterPinReleaseV1 { key, active: true })
            }
        }
    }
}

pub(crate) fn finish_bootstrap_initial_image_delivery_target_absent(
    mut owner: BootstrapInitialImageDeliveryAfterPinReleaseV1,
) -> abi::proc::BootstrapInitialImageReconcileReceiptV1 {
    let target_pid = owner.key.binding.identity.pid;
    let slot_index =
        slot_index(target_pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if PROC_TABLE.lock().get_opt(target_pid).is_some()
        || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(target_pid)
        || !matches!(
            registry.slots[slot_index],
            InitialImageCustodySlotV1::QuarantinedClosed { pid } if pid == target_pid
        )
        || registry.bootstrap_delivery_keys[slot_index] != Some(owner.key)
        || !registry.bootstrap_delivery_reconcile_in_progress[slot_index]
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    BOOTSTRAP_CREATIONS
        .retire_quarantined_after_target_absent(owner.key.binding)
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    registry.readonly_cap_commitments[slot_index] = None;
    registry.slots[slot_index] = InitialImageCustodySlotV1::Empty;
    registry.bootstrap_delivery_keys[slot_index] = None;
    registry.bootstrap_delivery_reconcile_in_progress[slot_index] = false;
    let ack = InitialImageBootstrapReconcileAckV1 {
        creator_pid: owner.key.creator_pid,
        binding: owner.key.binding,
    };
    match registry.bootstrap_reconcile_acks[slot_index] {
        None => registry.bootstrap_reconcile_acks[slot_index] = Some(ack),
        Some(existing) if existing == ack => {}
        Some(_) => super::proc_group_exit_preclaimed_fail_stop(),
    }
    owner.active = false;
    bootstrap_reconcile_receipt(owner.key.creator_pid, owner.key.binding, false)
}

impl BootstrapInitialImageDeliveryAfterPinReleaseV1 {
    pub(super) fn target_pid(&self) -> u32 {
        self.key.binding.identity.pid
    }

    pub(crate) fn defer(self) {
        let pid = self.target_pid();
        let i = slot_index(pid).unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if !self.active
            || !matches!(registry.slots[i], InitialImageCustodySlotV1::QuarantinedClosed { pid: p } if p == pid)
            || !registry.bootstrap_delivery_reconcile_in_progress[i]
            || registry.bootstrap_delivery_keys[i] != Some(self.key)
            || BOOTSTRAP_CREATIONS
                .quarantined_record(self.key.binding)
                .is_none()
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        registry.slots[i] = InitialImageCustodySlotV1::DeferredBootstrap(self);
    }
}

impl Drop for BootstrapInitialImageDeliveryAfterPinReleaseV1 {
    fn drop(&mut self) {
        if self.active {
            super::proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Seal any unexpected post-reservation failure without attempting to reopen
/// the copyable syscall surface. The caller separately poisons the Proc phase;
/// this function consumes whichever retained initial-image owner still exists
/// and makes its local registry permanently closed.
pub(crate) fn quarantine_initial_image_unknown_outcome(pid: u32) -> Result<(), ProcError> {
    let slot_index = slot_index(pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    let prepared_phase = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding, prepared: true, delivery_provenance: Some(_), ..
        } if binding.identity.pid == pid => Some(
            crate::sched::execution_retirement::close_delivered_bootstrap_prepared_phase_v1(
                pid,
                crate::sched::execution_retirement::PreparedBootstrapCloseV1::NormalizeForQuarantine,
            ).map_err(|_| ProcError::Busy)?,
        ),
        InitialImageCustodySlotV1::BootstrapPreparing { binding, .. }
            if binding.identity.pid == pid => None,
        InitialImageCustodySlotV1::DynamicCreating { binding, .. }
        | InitialImageCustodySlotV1::DynamicPrepared { binding, .. }
            if binding.target_pid == pid => None,
        InitialImageCustodySlotV1::QuarantinedClosed { pid: marker } if *marker == pid => None,
        // An owner outside the registry, or another generation, is not ours
        // to consume. Preserve it and do not authorize poison/ACK/RES release.
        _ => return Err(ProcError::Busy),
    };
    let state = core::mem::replace(
        &mut registry.slots[slot_index],
        InitialImageCustodySlotV1::QuarantinedClosed { pid },
    );
    if let Some(phase) = prepared_phase {
        phase.commit();
    }
    match state {
        InitialImageCustodySlotV1::DynamicCreating { binding, owner, .. }
            if binding.target_pid == pid =>
        {
            owner
                .quarantine_unknown_outcome()
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        }
        InitialImageCustodySlotV1::DynamicPrepared { binding, owner, .. }
            if binding.target_pid == pid =>
        {
            owner
                .quarantine_unknown_outcome()
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        }
        InitialImageCustodySlotV1::BootstrapPreparing { binding, owner, .. }
            if binding.identity.pid == pid =>
        {
            owner
                .quarantine_unknown_outcome()
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        }
        InitialImageCustodySlotV1::QuarantinedClosed { pid: marker } if marker == pid => {}
        other => {
            // A stale same-slot PID, an owner currently held outside this
            // registry, or an empty slot cannot be converted into exact
            // quarantine custody by overwriting its marker. Restore the
            // original state and stop: silently continuing would either erase
            // a replacement generation or claim closure while another owner
            // can still publish.
            registry.slots[slot_index] = other;
            super::proc_group_exit_preclaimed_fail_stop();
        }
    }
    Ok(())
}

/// Assert the post-owner-loss execution admission invariant for one target.
fn poison_surviving_target_after_creation_quarantine(target_pid: u32) {
    super::poison_creation(target_pid);
    if PROC_TABLE
        .lock()
        .get_opt(target_pid)
        .is_some_and(|entry| entry.creation_phase != abi::proc::ENV_CREATION_PHASE_POISONED)
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    if let Ok(introduction) = crate::sched::execution_retirement::begin_introduction(target_pid) {
        drop(introduction);
        super::proc_group_exit_preclaimed_fail_stop();
    }
}

fn binding_uses_invalidated_endpoint_generation(
    binding: ExecutionCreationBindingV1,
    endpoint_pid: u32,
    invalidated_generation: u64,
) -> bool {
    binding.initiator_pid == endpoint_pid
        && binding.endpoint_pid == endpoint_pid
        && binding.endpoint_binding_generation == invalidated_generation
}

/// Close every still-open creation authorized by the exact endpoint
/// generation that has just been rotated out.
///
/// The syscall adapter invokes this after the RES generation transition and
/// before publishing the replacement lease. Current-generation, committing,
/// invalidating, bootstrap, and already-quarantined custody are left intact.
pub(crate) fn quarantine_open_initial_images_after_endpoint_rotation(
    endpoint_pid: u32,
    invalidated_generation: u64,
) {
    if !abi::proc::exact_pid_identity_is_valid_v1(endpoint_pid)
        || invalidated_generation == 0
        || invalidated_generation >= u16::MAX as u64
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    for slot_index in 0..SLOTS {
        let state = core::mem::replace(
            &mut registry.slots[slot_index],
            InitialImageCustodySlotV1::Empty,
        );
        match state {
            InitialImageCustodySlotV1::DynamicCreating {
                binding,
                pin,
                owner,
            } if binding_uses_invalidated_endpoint_generation(
                binding,
                endpoint_pid,
                invalidated_generation,
            ) =>
            {
                let target_pid = binding.target_pid;
                registry.slots[slot_index] =
                    InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid };
                let quarantine = owner
                    .quarantine_endpoint_lease_invalidated()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                if DYNAMIC_CREATIONS.quarantined_record_for_target(target_pid) != Some(quarantine) {
                    super::proc_group_exit_preclaimed_fail_stop();
                }
                poison_surviving_target_after_creation_quarantine(target_pid);
                drop(pin);
            }
            InitialImageCustodySlotV1::DynamicPrepared {
                binding,
                pin,
                owner,
            } if binding_uses_invalidated_endpoint_generation(
                binding,
                endpoint_pid,
                invalidated_generation,
            ) =>
            {
                let target_pid = binding.target_pid;
                registry.slots[slot_index] =
                    InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid };
                let quarantine = owner
                    .quarantine_endpoint_lease_invalidated()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                if DYNAMIC_CREATIONS.quarantined_record_for_target(target_pid) != Some(quarantine) {
                    super::proc_group_exit_preclaimed_fail_stop();
                }
                poison_surviving_target_after_creation_quarantine(target_pid);
                drop(pin);
            }
            other => registry.slots[slot_index] = other,
        }
    }
}

fn creation_record_at_teardown(slot: &InitialImageCustodySlotV1) -> CreationRecordAtTeardownV1 {
    match slot {
        InitialImageCustodySlotV1::Empty => CreationRecordAtTeardownV1::Empty,
        InitialImageCustodySlotV1::QuarantinedClosed { pid } => {
            CreationRecordAtTeardownV1::Quarantined { pid: *pid }
        }
        InitialImageCustodySlotV1::Invalidating { pid, .. } => {
            CreationRecordAtTeardownV1::TakenBack { pid: *pid }
        }
        _ => CreationRecordAtTeardownV1::Other,
    }
}

/// Retire one exact initial-image quarantine from the active finite PID slot only
/// after the target's production teardown has made Proc absent, cleared the
/// execution-admission word, and crossed every fallible teardown frontier.
///
/// The first two conditions are revalidated here. A typed caller may place
/// this bounded cleanup immediately before or after its final ResTable commit,
/// but the quarantine record never authorizes PID reuse or reopens execution.
/// The record is retained in the core last-record diagnostic slot.
pub(crate) fn retire_quarantine_after_target_teardown(
    target_pid: u32,
) -> Result<Option<abi::execution_creation::ExecutionCreationQuarantineV1>, ProcError> {
    let dynamic = abi::proc::is_dynamic_pid_v1(target_pid);
    let reserved_bootstrap = abi::proc::exact_pid_identity_is_valid_v1(target_pid)
        && abi::proc::pid_slot_v1(target_pid) < abi::proc::PID_RESERVED_SERVICE_BOUND_V1
        && abi::proc::pid_generation_v1(target_pid) == 0;
    if !dynamic && !reserved_bootstrap {
        return Err(ProcError::InvalidPid);
    }
    if PROC_TABLE.lock().get_opt(target_pid).is_some()
        || !crate::sched::execution_retirement::creation_admission_is_cleared_exact(target_pid)
    {
        return Err(ProcError::Busy);
    }
    let slot_index = slot_index(target_pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    if reserved_bootstrap {
        match creation_record_after_teardown(
            creation_record_at_teardown(&registry.slots[slot_index]),
            target_pid,
        ) {
            CreationRecordAfterTeardownV1::LeftToItsOwner => return Ok(None),
            CreationRecordAfterTeardownV1::NothingLeft => {
                if registry.bootstrap_delivery_keys[slot_index].is_some()
                    || registry.bootstrap_delivery_reconcile_in_progress[slot_index]
                {
                    super::proc_group_exit_preclaimed_fail_stop();
                }
                return Ok(None);
            }
            CreationRecordAfterTeardownV1::RetireQuarantine => {}
            CreationRecordAfterTeardownV1::Contradiction => {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        }
        // Syscall 622 retains its own post-pin linear owner across the Proc
        // teardown. It alone publishes the exact replay ACK after validating
        // its delivery key; generic teardown must not consume that custody.
        if registry.bootstrap_delivery_reconcile_in_progress[slot_index] {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let binding = BOOTSTRAP_CREATIONS
            .quarantined_record_for_target(target_pid)
            .map(|record| record.binding)
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        BOOTSTRAP_CREATIONS
            .retire_quarantined_after_target_absent(binding)
            .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        if let Some(key) = registry.bootstrap_delivery_keys[slot_index] {
            if key.binding != binding {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            let ack = InitialImageBootstrapReconcileAckV1 {
                creator_pid: key.creator_pid,
                binding,
            };
            match registry.bootstrap_reconcile_acks[slot_index] {
                None => registry.bootstrap_reconcile_acks[slot_index] = Some(ack),
                Some(existing) if existing == ack => {}
                Some(_) => super::proc_group_exit_preclaimed_fail_stop(),
            }
        }
        registry.closed_transaction_acks[slot_index] = None;
        registry.bootstrap_delivery_keys[slot_index] = None;
        registry.bootstrap_delivery_reconcile_in_progress[slot_index] = false;
        registry.readonly_cap_commitments[slot_index] = None;
        registry.slots[slot_index] = InitialImageCustodySlotV1::Empty;
        return Ok(None);
    }
    match creation_record_after_teardown(
        creation_record_at_teardown(&registry.slots[slot_index]),
        target_pid,
    ) {
        CreationRecordAfterTeardownV1::LeftToItsOwner => return Ok(None),
        CreationRecordAfterTeardownV1::NothingLeft => {
            if registry.bootstrap_delivery_keys[slot_index].is_some()
                || registry.bootstrap_delivery_reconcile_in_progress[slot_index]
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            match registry.closed_transaction_acks[slot_index] {
                Some(ack) if ack.target_pid == target_pid => {
                    registry.closed_transaction_acks[slot_index] = None;
                    return Ok(None);
                }
                None => return Ok(None),
                Some(_) => super::proc_group_exit_preclaimed_fail_stop(),
            }
        }
        CreationRecordAfterTeardownV1::RetireQuarantine => {}
        CreationRecordAfterTeardownV1::Contradiction => {
            super::proc_group_exit_preclaimed_fail_stop();
        }
    }
    let retirement = DYNAMIC_CREATIONS
        .begin_quarantine_retirement_for_target(target_pid)
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    let expected = retirement.record();
    let retired = retirement
        .retire_after_target_teardown()
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
    if retired != expected
        || DYNAMIC_CREATIONS.quarantined_record_for_target(target_pid) != Some(retired)
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    if registry.closed_transaction_acks[slot_index].is_some_and(|ack| ack.target_pid != target_pid)
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    registry.closed_transaction_acks[slot_index] = None;
    registry.readonly_cap_commitments[slot_index] = None;
    registry.slots[slot_index] = InitialImageCustodySlotV1::Empty;
    Ok(Some(retired))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootstrapCreatorExitVerdictV1 {
    Unrelated,
    ExactOwner,
    InvariantLoss,
}

fn bootstrap_creator_exit_verdict(
    binding: BootstrapInitialImageBindingV1,
    prepared: bool,
    provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
    delivery_key: Option<InitialImageBootstrapDeliveryKeyV1>,
    reconcile_in_progress: bool,
    initiator_pid: u32,
) -> BootstrapCreatorExitVerdictV1 {
    let Some(provenance) = provenance else {
        return if delivery_key.is_none() && !reconcile_in_progress {
            BootstrapCreatorExitVerdictV1::Unrelated
        } else {
            BootstrapCreatorExitVerdictV1::InvariantLoss
        };
    };
    if provenance.creator_pid != initiator_pid {
        return BootstrapCreatorExitVerdictV1::Unrelated;
    }
    let target_pid = binding.identity.pid;
    let authority = provenance.abort_authority;
    if provenance.binding != binding
        || provenance.creator_pid == target_pid
        || authority.meta.owner != initiator_pid
        || authority.meta.generation == 0
        || authority.incarnation == 0
        || reconcile_in_progress
    {
        return BootstrapCreatorExitVerdictV1::InvariantLoss;
    }
    let selector_exact = if prepared {
        delivery_key.is_none()
    } else {
        delivery_key == Some(provenance.delivery_key())
    };
    if selector_exact {
        BootstrapCreatorExitVerdictV1::ExactOwner
    } else {
        BootstrapCreatorExitVerdictV1::InvariantLoss
    }
}

fn bootstrap_creator_exit_cohort_verdict(
    binding: BootstrapInitialImageBindingV1,
    prepared: bool,
    provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
    delivery_key: Option<InitialImageBootstrapDeliveryKeyV1>,
    reconcile_in_progress: bool,
    creator_pids: &[u32],
) -> BootstrapCreatorExitVerdictV1 {
    let Some(provenance) = provenance else {
        return if delivery_key.is_none() && !reconcile_in_progress {
            BootstrapCreatorExitVerdictV1::Unrelated
        } else {
            BootstrapCreatorExitVerdictV1::InvariantLoss
        };
    };
    if creator_pids.binary_search(&provenance.creator_pid).is_err() {
        return BootstrapCreatorExitVerdictV1::Unrelated;
    }
    bootstrap_creator_exit_verdict(
        binding,
        prepared,
        Some(provenance),
        delivery_key,
        reconcile_in_progress,
        provenance.creator_pid,
    )
}

fn creator_exit_cohort_should_reserve_target_absent_tombstone(
    state: InitialImageAbortTargetAbsentTombstoneV1,
    creator_pids: &[u32],
) -> Result<bool, ()> {
    match state {
        InitialImageAbortTargetAbsentTombstoneV1::Empty => Ok(false),
        InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, receipt }
            if creator_pids
                .binary_search(&key.selector.creator_pid)
                .is_ok() =>
        {
            if !key.matches_authenticated_selector_exact(&key.selector)
                || !abort_target_absent_receipt_matches_key_exact(key, &receipt)
            {
                return Err(());
            }
            Ok(true)
        }
        InitialImageAbortTargetAbsentTombstoneV1::Reserved { key }
        | InitialImageAbortTargetAbsentTombstoneV1::GenerationConsumedPending { key }
            if creator_pids
                .binary_search(&key.selector.creator_pid)
                .is_ok() =>
        {
            Err(())
        }
        InitialImageAbortTargetAbsentTombstoneV1::Delivering { key, .. }
            if creator_pids
                .binary_search(&key.selector.creator_pid)
                .is_ok() =>
        {
            Err(())
        }
        InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent {
            initiator_pid: owner,
            ..
        } if creator_pids.binary_search(&owner).is_ok() => Err(()),
        InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent { .. } => Err(()),
        _ => Ok(false),
    }
}

/// Two-phase pre-offer invalidation custody for every open initial image owned
/// by one exact creator generation.
///
/// Reservation atomically moves exact slots and replayable tombstones into
/// nonce-bound registry variants, publishes an exact creator gate, and then
/// releases the registry lock. Drop restores every reserved variant. Commit closes every exact
/// dynamic/bootstrap owner into typed `OwnerCustodyLost` quarantine, moves the
/// target address pins into a fixed pending ledger, releases the registry, and
/// only then poisons surviving Proc/admission mirrors.
#[must_use = "dropping the owner aborts creator-exit invalidation without mutation"]
pub(crate) struct InitialImageCreatorExitInvalidationOwnerV1 {
    creator_pids: alloc::vec::Vec<u32>,
    prior_gates: alloc::vec::Vec<InitialImageCreatorExitGateV1>,
    reservation_nonce: u64,
    reserved_slots: [u64; CREATOR_EXIT_RESERVATION_WORDS],
    reserved_tombstones: [u64; CREATOR_EXIT_RESERVATION_WORDS],
    active: bool,
}

const CREATOR_EXIT_RESERVATION_WORDS: usize = SLOTS / 64;
const _: () = assert!(SLOTS % 64 == 0);

pub(crate) fn begin_initial_image_creator_exit_invalidation_v1(
    initiator_pid: u32,
) -> Result<InitialImageCreatorExitInvalidationOwnerV1, ProcError> {
    begin_initial_image_creator_exit_invalidation_cohort_v1(core::slice::from_ref(&initiator_pid))
}

fn validate_initial_image_creator_exit_cohort_v1(creator_pids: &[u32]) -> Result<(), ProcError> {
    if creator_pids.is_empty() || creator_pids.len() > SLOTS {
        return Err(ProcError::InvalidPid);
    }
    for (offset, creator_pid) in creator_pids.iter().copied().enumerate() {
        if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) {
            return Err(ProcError::InvalidPid);
        }
        if offset != 0 && creator_pids[offset - 1] >= creator_pid {
            return Err(ProcError::Busy);
        }
        let slot = abi::proc::pid_slot_v1(creator_pid);
        if slot >= SLOTS
            || creator_pids[..offset]
                .iter()
                .any(|prior| abi::proc::pid_slot_v1(*prior) == slot)
        {
            return Err(ProcError::Busy);
        }
    }
    Ok(())
}

fn preflight_initial_image_creator_exit_registry_v1(
    registry: &InitialImageCustodyRegistryV1,
    exact_creator_pids: &[u32],
    prior_gates: &mut [InitialImageCreatorExitGateV1],
) -> Result<
    (
        u64,
        [u64; CREATOR_EXIT_RESERVATION_WORDS],
        [u64; CREATOR_EXIT_RESERVATION_WORDS],
    ),
    ProcError,
> {
    if registry.creator_exit_active_nonce != 0 || prior_gates.len() != exact_creator_pids.len() {
        return Err(ProcError::Busy);
    }
    for (offset, creator_pid) in exact_creator_pids.iter().copied().enumerate() {
        let creator_slot = abi::proc::pid_slot_v1(creator_pid);
        let prior_gate = registry.creator_exit_gates[creator_slot];
        match prior_gate {
            InitialImageCreatorExitGateV1::Empty => {}
            InitialImageCreatorExitGateV1::Reserved { .. } => return Err(ProcError::Busy),
            InitialImageCreatorExitGateV1::ExitedExact { pid }
                if abi::proc::pid_generation_v1(creator_pid)
                    <= abi::proc::pid_generation_v1(pid) =>
            {
                return Err(ProcError::Busy);
            }
            InitialImageCreatorExitGateV1::ExitedExact { .. } => {}
        }
        prior_gates[offset] = prior_gate;
    }
    let reservation_nonce = registry
        .creator_exit_nonce
        .checked_add(1)
        .filter(|nonce| *nonce != 0)
        .ok_or(ProcError::Busy)?;
    let mut reserved_slots = [0_u64; CREATOR_EXIT_RESERVATION_WORDS];
    let mut reserved_tombstones = [0_u64; CREATOR_EXIT_RESERVATION_WORDS];
    for slot_index in 0..SLOTS {
        let tombstone = registry.abort_target_absent_tombstones[slot_index];
        if creator_exit_cohort_should_reserve_target_absent_tombstone(tombstone, exact_creator_pids)
            .map_err(|()| ProcError::Busy)?
        {
            creator_exit_slot_set(&mut reserved_tombstones, slot_index);
        }
        if registry.creator_exit_pending_poison[slot_index] != 0
            || registry.creator_exit_pending_pins[slot_index].is_some()
        {
            return Err(ProcError::Busy);
        }
        let reserve = match &registry.slots[slot_index] {
            InitialImageCustodySlotV1::Installing {
                creator_pid: Some(creator_pid),
                ..
            } if exact_creator_pids.binary_search(creator_pid).is_ok() => {
                return Err(ProcError::Busy);
            }
            InitialImageCustodySlotV1::Committing {
                creator_pid: Some(creator_pid),
                ..
            }
            | InitialImageCustodySlotV1::Invalidating {
                creator_pid: Some(creator_pid),
                ..
            } if exact_creator_pids.binary_search(creator_pid).is_ok() => {
                return Err(ProcError::Busy);
            }
            InitialImageCustodySlotV1::DynamicCreating { binding, .. }
            | InitialImageCustodySlotV1::DynamicPrepared { binding, .. } => exact_creator_pids
                .binary_search(&binding.initiator_pid)
                .is_ok(),
            InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                prepared,
                delivery_provenance,
                ..
            } => match bootstrap_creator_exit_cohort_verdict(
                *binding,
                *prepared,
                *delivery_provenance,
                registry.bootstrap_delivery_keys[slot_index],
                registry.bootstrap_delivery_reconcile_in_progress[slot_index],
                exact_creator_pids,
            ) {
                BootstrapCreatorExitVerdictV1::Unrelated => false,
                BootstrapCreatorExitVerdictV1::ExactOwner => true,
                BootstrapCreatorExitVerdictV1::InvariantLoss => return Err(ProcError::Busy),
            },
            InitialImageCustodySlotV1::CreatorExitReservedDynamicCreating { .. }
            | InitialImageCustodySlotV1::CreatorExitReservedDynamicPrepared { .. }
            | InitialImageCustodySlotV1::CreatorExitReservedBootstrapPreparing { .. } => {
                return Err(ProcError::Busy);
            }
            _ => false,
        };
        if reserve {
            creator_exit_slot_set(&mut reserved_slots, slot_index);
        }
    }
    Ok((reservation_nonce, reserved_slots, reserved_tombstones))
}

pub(crate) fn begin_initial_image_creator_exit_invalidation_cohort_v1(
    creator_pids: &[u32],
) -> Result<InitialImageCreatorExitInvalidationOwnerV1, ProcError> {
    validate_initial_image_creator_exit_cohort_v1(creator_pids)?;
    let mut exact_creator_pids = alloc::vec::Vec::new();
    exact_creator_pids
        .try_reserve_exact(creator_pids.len())
        .map_err(|_| ProcError::Busy)?;
    exact_creator_pids.extend_from_slice(creator_pids);
    let mut prior_gates = alloc::vec::Vec::new();
    prior_gates
        .try_reserve_exact(creator_pids.len())
        .map_err(|_| ProcError::Busy)?;
    prior_gates.resize(creator_pids.len(), InitialImageCreatorExitGateV1::Empty);
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    let (reservation_nonce, planned_slots, planned_tombstones) =
        preflight_initial_image_creator_exit_registry_v1(
            &registry,
            &exact_creator_pids,
            &mut prior_gates,
        )?;
    registry.creator_exit_nonce = reservation_nonce;
    registry.creator_exit_active_nonce = reservation_nonce;
    for creator_pid in exact_creator_pids.iter().copied() {
        registry.creator_exit_gates[abi::proc::pid_slot_v1(creator_pid)] =
            InitialImageCreatorExitGateV1::Reserved {
                pid: creator_pid,
                nonce: reservation_nonce,
            };
    }
    let mut creator_exit = InitialImageCreatorExitInvalidationOwnerV1 {
        creator_pids: exact_creator_pids,
        prior_gates,
        reservation_nonce,
        reserved_slots: [0; CREATOR_EXIT_RESERVATION_WORDS],
        reserved_tombstones: [0; CREATOR_EXIT_RESERVATION_WORDS],
        active: true,
    };
    let result = (|| -> Result<(), ProcError> {
        for slot_index in 0..SLOTS {
            if !creator_exit_slot_is_set(&planned_slots, slot_index) {
                continue;
            }
            let prepared_phase = match &registry.slots[slot_index] {
            InitialImageCustodySlotV1::BootstrapPreparing {
                binding, prepared: true, delivery_provenance: Some(_), ..
            } => Some(crate::sched::execution_retirement::close_delivered_bootstrap_prepared_phase_v1(
                binding.identity.pid,
                crate::sched::execution_retirement::PreparedBootstrapCloseV1::NormalizeForQuarantine,
            ).map_err(|_| ProcError::Busy)?),
            _ => None,
        };
            let state = core::mem::replace(
                &mut registry.slots[slot_index],
                InitialImageCustodySlotV1::Empty,
            );
            registry.slots[slot_index] = match state {
                InitialImageCustodySlotV1::DynamicCreating {
                    binding,
                    pin,
                    owner,
                } if creator_exit
                    .creator_pids
                    .binary_search(&binding.initiator_pid)
                    .is_ok() =>
                {
                    InitialImageCustodySlotV1::CreatorExitReservedDynamicCreating {
                        reservation_nonce,
                        initiator_pid: binding.initiator_pid,
                        binding,
                        pin,
                        owner,
                    }
                }
                InitialImageCustodySlotV1::DynamicPrepared {
                    binding,
                    pin,
                    owner,
                } if creator_exit
                    .creator_pids
                    .binary_search(&binding.initiator_pid)
                    .is_ok() =>
                {
                    InitialImageCustodySlotV1::CreatorExitReservedDynamicPrepared {
                        reservation_nonce,
                        initiator_pid: binding.initiator_pid,
                        binding,
                        pin,
                        owner,
                    }
                }
                InitialImageCustodySlotV1::BootstrapPreparing {
                    binding,
                    pin,
                    owner,
                    prepared,
                    delivery_provenance,
                } => {
                    let initiator_pid = delivery_provenance
                        .map(|provenance| provenance.creator_pid)
                        .filter(|creator_pid| {
                            creator_exit.creator_pids.binary_search(creator_pid).is_ok()
                        })
                        .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
                    InitialImageCustodySlotV1::CreatorExitReservedBootstrapPreparing {
                        reservation_nonce,
                        initiator_pid,
                        binding,
                        pin,
                        owner,
                        prepared,
                        delivery_provenance,
                        prepared_phase,
                    }
                }
                other => {
                    registry.slots[slot_index] = other;
                    super::proc_group_exit_preclaimed_fail_stop();
                }
            };
            creator_exit_slot_set(&mut creator_exit.reserved_slots, slot_index);
        }
        for slot_index in 0..SLOTS {
            if !creator_exit_slot_is_set(&planned_tombstones, slot_index) {
                continue;
            }
            let tombstone = registry.abort_target_absent_tombstones[slot_index];
            let InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, receipt } = tombstone
            else {
                super::proc_group_exit_preclaimed_fail_stop();
            };
            let initiator_pid = key.selector.creator_pid;
            if creator_exit
                .creator_pids
                .binary_search(&initiator_pid)
                .is_err()
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            registry.abort_target_absent_tombstones[slot_index] =
                InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent {
                    reservation_nonce,
                    initiator_pid,
                    key,
                    receipt,
                };
            creator_exit_slot_set(&mut creator_exit.reserved_tombstones, slot_index);
        }
        Ok(())
    })();
    // The rollback owner reacquires the registry. Never Drop it under this lock.
    drop(registry);
    if let Err(error) = result {
        drop(creator_exit);
        return Err(error);
    }
    Ok(creator_exit)
}

impl InitialImageCreatorExitInvalidationOwnerV1 {
    pub(crate) fn matches_exact_cohort(&self, creator_pids: &[u32]) -> bool {
        self.active && self.creator_pids.as_slice() == creator_pids
    }

    pub(crate) fn commit_infallible(self, exiting_pids: &[u32]) {
        let mut creator_exit = self;
        if creator_exit.creator_pids.as_slice() != exiting_pids
            || creator_exit.prior_gates.len() != creator_exit.creator_pids.len()
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.creator_exit_active_nonce != creator_exit.reservation_nonce {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        for creator_pid in creator_exit.creator_pids.iter().copied() {
            if registry.creator_exit_gates[abi::proc::pid_slot_v1(creator_pid)]
                != (InitialImageCreatorExitGateV1::Reserved {
                    pid: creator_pid,
                    nonce: creator_exit.reservation_nonce,
                })
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        }
        for slot_index in 0..SLOTS {
            if creator_exit_slot_is_set(&creator_exit.reserved_slots, slot_index)
                && !creator_exit_reserved_slot_matches_cohort(
                    &registry.slots[slot_index],
                    &creator_exit.creator_pids,
                    creator_exit.reservation_nonce,
                )
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            if creator_exit_slot_is_set(&creator_exit.reserved_tombstones, slot_index)
                && !matches!(
                    registry.abort_target_absent_tombstones[slot_index],
                    InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent {
                        reservation_nonce,
                        initiator_pid,
                        key,
                        receipt,
                    } if reservation_nonce == creator_exit.reservation_nonce
                        && creator_exit.creator_pids.binary_search(&initiator_pid).is_ok()
                        && key.selector.creator_pid == initiator_pid
                        && key.matches_authenticated_selector_exact(&key.selector)
                        && abort_target_absent_receipt_matches_key_exact(key, &receipt)
                )
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            if registry.creator_exit_pending_poison[slot_index] != 0
                || registry.creator_exit_pending_pins[slot_index].is_some()
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        }
        for slot_index in 0..SLOTS {
            if creator_exit_slot_is_set(&creator_exit.reserved_tombstones, slot_index) {
                registry.abort_target_absent_tombstones[slot_index] =
                    InitialImageAbortTargetAbsentTombstoneV1::Empty;
            }
            if !creator_exit_slot_is_set(&creator_exit.reserved_slots, slot_index) {
                continue;
            }
            let bootstrap_delivery_key = registry.bootstrap_delivery_keys[slot_index];
            let state = core::mem::replace(
                &mut registry.slots[slot_index],
                InitialImageCustodySlotV1::Empty,
            );
            match state {
                InitialImageCustodySlotV1::CreatorExitReservedDynamicCreating {
                    reservation_nonce,
                    initiator_pid,
                    binding,
                    pin,
                    owner,
                } if reservation_nonce == creator_exit.reservation_nonce
                    && creator_exit
                        .creator_pids
                        .binary_search(&initiator_pid)
                        .is_ok()
                    && binding.initiator_pid == initiator_pid =>
                {
                    let target_pid = binding.target_pid;
                    registry.slots[slot_index] =
                        InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid };
                    drop(owner);
                    let quarantine = DYNAMIC_CREATIONS
                        .quarantined_record_for_target(target_pid)
                        .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
                    if quarantine.binding != binding
                        || quarantine.reason
                            != abi::execution_creation::ExecutionCreationQuarantineReasonV1::OwnerCustodyLost
                                as u32
                        || !quarantine.is_non_acceptance()
                    {
                        super::proc_group_exit_preclaimed_fail_stop();
                    }
                    publish_creator_exit_quarantine_pending_poison_infallible(
                        &mut registry,
                        slot_index,
                        target_pid,
                        pin,
                    );
                }
                InitialImageCustodySlotV1::CreatorExitReservedDynamicPrepared {
                    reservation_nonce,
                    initiator_pid,
                    binding,
                    pin,
                    owner,
                } if reservation_nonce == creator_exit.reservation_nonce
                    && creator_exit
                        .creator_pids
                        .binary_search(&initiator_pid)
                        .is_ok()
                    && binding.initiator_pid == initiator_pid =>
                {
                    let target_pid = binding.target_pid;
                    registry.slots[slot_index] =
                        InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid };
                    drop(owner);
                    let quarantine = DYNAMIC_CREATIONS
                        .quarantined_record_for_target(target_pid)
                        .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
                    if quarantine.binding != binding
                        || quarantine.reason
                            != abi::execution_creation::ExecutionCreationQuarantineReasonV1::OwnerCustodyLost
                                as u32
                        || !quarantine.is_non_acceptance()
                    {
                        super::proc_group_exit_preclaimed_fail_stop();
                    }
                    publish_creator_exit_quarantine_pending_poison_infallible(
                        &mut registry,
                        slot_index,
                        target_pid,
                        pin,
                    );
                }
                InitialImageCustodySlotV1::CreatorExitReservedBootstrapPreparing {
                    reservation_nonce,
                    initiator_pid,
                    binding,
                    pin,
                    owner,
                    prepared,
                    delivery_provenance,
                    prepared_phase,
                } if reservation_nonce == creator_exit.reservation_nonce
                    && creator_exit
                        .creator_pids
                        .binary_search(&initiator_pid)
                        .is_ok()
                    && bootstrap_creator_exit_verdict(
                        binding,
                        prepared,
                        delivery_provenance,
                        bootstrap_delivery_key,
                        registry.bootstrap_delivery_reconcile_in_progress[slot_index],
                        initiator_pid,
                    ) == BootstrapCreatorExitVerdictV1::ExactOwner =>
                {
                    let target_pid = binding.identity.pid;
                    registry.bootstrap_delivery_keys[slot_index] = None;
                    registry.bootstrap_reconcile_acks[slot_index] = None;
                    registry.bootstrap_delivery_reconcile_in_progress[slot_index] = false;
                    registry.slots[slot_index] =
                        InitialImageCustodySlotV1::QuarantinedClosed { pid: target_pid };
                    if let Some(phase) = prepared_phase {
                        phase.commit();
                    }
                    drop(owner);
                    let quarantine = BOOTSTRAP_CREATIONS
                        .quarantined_record_for_target(target_pid)
                        .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
                    if quarantine.binding != binding
                        || quarantine.reason
                            != crate::sched::bootstrap_initial_image::BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost
                        || !quarantine.is_non_acceptance()
                    {
                        super::proc_group_exit_preclaimed_fail_stop();
                    }
                    publish_creator_exit_quarantine_pending_poison_infallible(
                        &mut registry,
                        slot_index,
                        target_pid,
                        pin,
                    );
                }
                other => {
                    registry.slots[slot_index] = other;
                    super::proc_group_exit_preclaimed_fail_stop();
                }
            }
        }
        drop(registry);
        for slot_index in 0..SLOTS {
            if !creator_exit_slot_is_set(&creator_exit.reserved_slots, slot_index) {
                continue;
            }
            let pending = {
                let mut registry = INITIAL_IMAGE_CUSTODY.lock();
                let target_pid = registry.creator_exit_pending_poison[slot_index];
                let pin = registry.creator_exit_pending_pins[slot_index].take();
                registry.creator_exit_pending_poison[slot_index] = 0;
                match (target_pid, pin) {
                    (0, None) => None,
                    (0, Some(_)) | (_, None) => {
                        super::proc_group_exit_preclaimed_fail_stop();
                    }
                    (target_pid, Some(pin)) if abi::proc::pid_slot_v1(target_pid) == slot_index => {
                        Some((target_pid, pin))
                    }
                    _ => super::proc_group_exit_preclaimed_fail_stop(),
                }
            };
            let Some((target_pid, pin)) = pending else {
                continue;
            };
            if creator_exit_should_poison_surviving_target(target_pid, &creator_exit.creator_pids) {
                poison_surviving_target_after_creation_quarantine(target_pid);
            }
            drop(pin);
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.creator_exit_active_nonce != creator_exit.reservation_nonce {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        for creator_pid in creator_exit.creator_pids.iter().copied() {
            let creator_slot = abi::proc::pid_slot_v1(creator_pid);
            if registry.creator_exit_gates[creator_slot]
                != (InitialImageCreatorExitGateV1::Reserved {
                    pid: creator_pid,
                    nonce: creator_exit.reservation_nonce,
                })
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            registry.creator_exit_gates[creator_slot] =
                InitialImageCreatorExitGateV1::ExitedExact { pid: creator_pid };
        }
        registry.creator_exit_active_nonce = 0;
        drop(registry);
        creator_exit.active = false;
    }
}

impl Drop for InitialImageCreatorExitInvalidationOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        if registry.creator_exit_active_nonce != self.reservation_nonce
            || self.prior_gates.len() != self.creator_pids.len()
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        for creator_pid in self.creator_pids.iter().copied() {
            if registry.creator_exit_gates[abi::proc::pid_slot_v1(creator_pid)]
                != (InitialImageCreatorExitGateV1::Reserved {
                    pid: creator_pid,
                    nonce: self.reservation_nonce,
                })
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        }
        for slot_index in 0..SLOTS {
            if creator_exit_slot_is_set(&self.reserved_slots, slot_index)
                && !creator_exit_reserved_slot_matches_cohort(
                    &registry.slots[slot_index],
                    &self.creator_pids,
                    self.reservation_nonce,
                )
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
            if creator_exit_slot_is_set(&self.reserved_tombstones, slot_index)
                && !matches!(
                    registry.abort_target_absent_tombstones[slot_index],
                    InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent {
                        reservation_nonce,
                        initiator_pid,
                        key,
                        receipt,
                    } if reservation_nonce == self.reservation_nonce
                        && self.creator_pids.binary_search(&initiator_pid).is_ok()
                        && key.selector.creator_pid == initiator_pid
                        && key.matches_authenticated_selector_exact(&key.selector)
                        && abort_target_absent_receipt_matches_key_exact(key, &receipt)
                )
            {
                super::proc_group_exit_preclaimed_fail_stop();
            }
        }
        // Acquisition mutates gates -> slots -> tombstones in ascending
        // order. Abort restores the exact reverse suffix.
        for slot_index in (0..SLOTS).rev() {
            if !creator_exit_slot_is_set(&self.reserved_tombstones, slot_index) {
                continue;
            }
            let tombstone = registry.abort_target_absent_tombstones[slot_index];
            registry.abort_target_absent_tombstones[slot_index] = match tombstone {
                InitialImageAbortTargetAbsentTombstoneV1::CreatorExitReservedTargetAbsent {
                    reservation_nonce,
                    initiator_pid,
                    key,
                    receipt,
                } if reservation_nonce == self.reservation_nonce
                    && self.creator_pids.binary_search(&initiator_pid).is_ok()
                    && key.selector.creator_pid == initiator_pid =>
                {
                    InitialImageAbortTargetAbsentTombstoneV1::TargetAbsent { key, receipt }
                }
                _ => super::proc_group_exit_preclaimed_fail_stop(),
            };
        }
        for slot_index in (0..SLOTS).rev() {
            if !creator_exit_slot_is_set(&self.reserved_slots, slot_index) {
                continue;
            }
            let state = core::mem::replace(
                &mut registry.slots[slot_index],
                InitialImageCustodySlotV1::Empty,
            );
            let (restored, prepared_phase) = restore_creator_exit_reserved_slot_infallible(
                state,
                &self.creator_pids,
                self.reservation_nonce,
            );
            registry.slots[slot_index] = restored;
            drop(prepared_phase);
        }
        for (creator_pid, prior_gate) in self
            .creator_pids
            .iter()
            .copied()
            .zip(self.prior_gates.iter().copied())
            .rev()
        {
            registry.creator_exit_gates[abi::proc::pid_slot_v1(creator_pid)] = prior_gate;
        }
        registry.creator_exit_active_nonce = 0;
        self.active = false;
    }
}

fn creator_exit_slot_set(
    reserved_slots: &mut [u64; CREATOR_EXIT_RESERVATION_WORDS],
    slot_index: usize,
) {
    reserved_slots[slot_index / 64] |= 1_u64 << (slot_index % 64);
}

fn creator_exit_slot_is_set(
    reserved_slots: &[u64; CREATOR_EXIT_RESERVATION_WORDS],
    slot_index: usize,
) -> bool {
    reserved_slots[slot_index / 64] & (1_u64 << (slot_index % 64)) != 0
}

fn creator_exit_should_poison_surviving_target(target_pid: u32, exiting_pids: &[u32]) -> bool {
    exiting_pids.binary_search(&target_pid).is_err()
}

fn creator_exit_reserved_slot_matches_cohort(
    state: &InitialImageCustodySlotV1,
    creator_pids: &[u32],
    reservation_nonce: u64,
) -> bool {
    match state {
        InitialImageCustodySlotV1::CreatorExitReservedDynamicCreating {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            ..
        }
        | InitialImageCustodySlotV1::CreatorExitReservedDynamicPrepared {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            ..
        } => {
            *nonce == reservation_nonce
                && creator_pids.binary_search(owner).is_ok()
                && binding.initiator_pid == *owner
        }
        InitialImageCustodySlotV1::CreatorExitReservedBootstrapPreparing {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            prepared,
            prepared_phase,
            delivery_provenance: Some(provenance),
            ..
        } => {
            *nonce == reservation_nonce
                && creator_pids.binary_search(owner).is_ok()
                && provenance.creator_pid == *owner
                && prepared_phase.is_some() == *prepared
                && prepared_phase.as_ref().map_or(true, |phase| phase.matches_prepared_close_exact(
                    binding.identity.pid,
                    crate::sched::execution_retirement::PreparedBootstrapCloseV1::NormalizeForQuarantine,
                ))
        }
        _ => false,
    }
}

fn restore_creator_exit_reserved_slot_infallible(
    state: InitialImageCustodySlotV1,
    creator_pids: &[u32],
    reservation_nonce: u64,
) -> (
    InitialImageCustodySlotV1,
    Option<crate::sched::execution_retirement::ProductionExecutionCreationPhaseTransitionV1>,
) {
    match state {
        InitialImageCustodySlotV1::CreatorExitReservedDynamicCreating {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            pin,
            owner: creation,
        } if nonce == reservation_nonce
            && creator_pids.binary_search(&owner).is_ok()
            && binding.initiator_pid == owner =>
        {
            (
                InitialImageCustodySlotV1::DynamicCreating {
                    binding,
                    pin,
                    owner: creation,
                },
                None,
            )
        }
        InitialImageCustodySlotV1::CreatorExitReservedDynamicPrepared {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            pin,
            owner: creation,
        } if nonce == reservation_nonce
            && creator_pids.binary_search(&owner).is_ok()
            && binding.initiator_pid == owner =>
        {
            (
                InitialImageCustodySlotV1::DynamicPrepared {
                    binding,
                    pin,
                    owner: creation,
                },
                None,
            )
        }
        InitialImageCustodySlotV1::CreatorExitReservedBootstrapPreparing {
            reservation_nonce: nonce,
            initiator_pid: owner,
            binding,
            pin,
            owner: creation,
            prepared,
            delivery_provenance,
            prepared_phase,
        } if nonce == reservation_nonce
            && creator_pids.binary_search(&owner).is_ok()
            && delivery_provenance.is_some_and(|provenance| provenance.creator_pid == owner) =>
        {
            (
                InitialImageCustodySlotV1::BootstrapPreparing {
                    binding,
                    pin,
                    owner: creation,
                    prepared,
                    delivery_provenance,
                },
                prepared_phase,
            )
        }
        _ => super::proc_group_exit_preclaimed_fail_stop(),
    }
}

fn publish_creator_exit_quarantine_pending_poison_infallible(
    registry: &mut InitialImageCustodyRegistryV1,
    slot_index: usize,
    target_pid: u32,
    pin: ProcExecutionAddressIdentityPinV1,
) {
    if target_pid == 0
        || abi::proc::pid_slot_v1(target_pid) != slot_index
        || registry.creator_exit_pending_poison[slot_index] != 0
        || registry.creator_exit_pending_pins[slot_index].is_some()
    {
        super::proc_group_exit_preclaimed_fail_stop();
    }
    registry.creator_exit_pending_poison[slot_index] = target_pid;
    registry.creator_exit_pending_pins[slot_index] = Some(pin);
}

#[must_use = "commit custody must finalize, quarantine, or close its registry marker"]
pub(crate) enum InitialImageCommitOwnerV1 {
    Dynamic {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationCommittingOwnerV1<'static, SLOTS>,
    },
    Bootstrap {
        queue: Option<crate::sched::arch::PreparedInitialRunQueueV1>,
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        binding: BootstrapInitialImageBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: BootstrapInitialImageCommittingOwnerV1<'static, SLOTS>,
        delivery_provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
    },
}

pub(crate) fn begin_initial_image_commit(
    pid: u32,
    root: u64,
) -> Result<InitialImageCommitOwnerV1, ProcError> {
    let slot_index = slot_index(pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    // Delivered Bootstrap requires the authenticated precommit queue path.
    // The raw internal entry remains available only for creatorless boot and
    // the existing dynamic lifecycle contracts.
    if matches!(
        &registry.slots[slot_index],
        InitialImageCustodySlotV1::BootstrapPreparing {
            delivery_provenance: Some(_),
            ..
        }
    ) {
        return Err(ProcError::Busy);
    }
    begin_initial_image_commit_locked(&mut registry, slot_index, pid, root, None)
}

/// A borrow of the actual prepared owner under INITIAL_IMAGE_CUSTODY. It
/// permits reserving queue capacity, never publishing a runnable source.
pub(crate) struct BootstrapInitialImageQueuePrecommitBorrowV1<'a> {
    owner: &'a BootstrapInitialImagePreparingOwnerV1<'static, SLOTS>,
    pin: &'a ProcExecutionAddressIdentityPinV1,
    provenance: &'a InitialImageBootstrapDeliveryProvenanceV1,
    authenticated: &'a InitialImageAuthenticatedAbortGenerationV1,
    configuration: &'a crate::sched::config::InitialRunConfigurationFreezeV1,
    irq: crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
}

impl BootstrapInitialImageQueuePrecommitBorrowV1<'_> {
    pub(crate) fn into_queue_inputs(
        self,
    ) -> (
        Option<BootstrapInitialImageBindingV1>,
        crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
    ) {
        let binding = self.owner.binding();
        let identity = ProcExecutionAddressIdentityV1 {
            pid: binding.identity.pid,
            root: binding.identity.root,
            address_revision: binding.identity.address_revision,
        };
        let exact = self.provenance.binding == binding
            && self.provenance.creator_pid == self.authenticated.creator_pid
            && self.provenance.abort_authority == self.authenticated.abort_authority
            && identity.pid == self.authenticated.target_pid
            && identity.root == self.authenticated.root
            && binding.seal_generation != 0
            && pin_matches_identity(self.pin, identity)
            && self.configuration.retained_exact(identity.pid)
            && crate::sched::execution_retirement::delivered_bootstrap_prepared_phase_is_exact_v1(
                identity.pid,
            )
            && proc_entry_matches_identity(identity, abi::proc::ENV_CREATION_PHASE_CREATING, true)
            && proc_entry_matches_creator(
                identity,
                self.authenticated.creator_pid,
                abi::proc::ENV_CREATION_PHASE_CREATING,
            );
        (exact.then_some(binding), self.irq)
    }
}

pub(crate) fn begin_prepared_bootstrap_initial_image_commit_exact<const N: usize>(
    authenticated: &InitialImageAuthenticatedAbortGenerationV1,
    authority: &crate::cap::res_table::ResGenerationGuard<'_, N>,
    admission_generation: u64,
    configuration: &crate::sched::config::InitialRunConfigurationFreezeV1,
) -> Result<InitialImageCommitOwnerV1, ProcError> {
    let pid = authenticated.target_pid;
    let slot_index = slot_index(pid)?;
    let abort_res = crate::cap::resid::ResId::new(authenticated.abort_cap.res_id);
    if admission_generation == 0
        || !authority.matches_authority_exact(abort_res, authenticated.abort_authority)
    {
        return Err(ProcError::Busy);
    }
    // Both holders are declared before the registry. Every reversible failure
    // releases the registry before restoring IRQ, including failures after
    // queue reservation but before the Proc phase transition.
    let mut irq =
        Some(crate::arch::aarch64::cpu::reversible_daif_mask().map_err(|_| ProcError::Busy)?);
    // Existing publication holds Queue while clearing its Registry marker.
    // Acquire the raw lock before Registry; it carries no IRQ/image authority.
    let queue_lock = crate::sched::arch::lock_bootstrap_initial_run_queue_exact(
        irq.as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop()),
    )
    .map_err(|_| ProcError::Busy)?;
    let mut queue = None;
    let result = {
        let mut registry = INITIAL_IMAGE_CUSTODY.lock();
        (|| {
            // Early errors drop this raw queue only. IRQ remains outside.
            let queue_lock = queue_lock;
            if initial_image_creator_exit_gate_blocks_exact(&registry, authenticated.creator_pid) {
                return Err(ProcError::Busy);
            }
            let InitialImageCustodySlotV1::BootstrapPreparing {
                binding,
                pin,
                owner,
                prepared: true,
                delivery_provenance: Some(provenance),
            } = &registry.slots[slot_index]
            else {
                return Err(ProcError::Busy);
            };
            if binding.seal_generation != admission_generation || owner.binding() != *binding {
                return Err(ProcError::Busy);
            }
            let prepared = BootstrapInitialImageQueuePrecommitBorrowV1 {
                owner,
                pin,
                provenance,
                authenticated,
                configuration,
                irq: irq
                    .take()
                    .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop()),
            };
            let mut failure_detail = crate::sched::arch::InitialRunQueuePrepareDetailV1::default();
            match crate::sched::arch::prepare_initial_run_queue_exact(
                prepared,
                queue_lock,
                &mut failure_detail,
            ) {
                Ok(prepared_queue) => queue = Some(prepared_queue),
                Err((error, retained_irq)) => {
                    use crate::sched::arch::InitialRunQueuePrepareErrorV1 as E;
                    use abi::image_replacement_timing::{
                        InitialRunCommitFailureReason as R,
                        InitialRunCommitFailureRecord as Record, InitialRunCommitFailureSite as S,
                    };
                    super::image_replacement_observer::timing::initial_run_commit_failure(Record {
                        core: crate::arch::aarch64::cpu::current_core_id() as u32,
                        creator_pid: authenticated.creator_pid,
                        target_pid: pid,
                        root: authenticated.root,
                        admission_generation,
                        site: S::QueueSources,
                        reason: match error {
                            E::InvalidAdmission => R::QueueInvalidAdmission,
                            E::IrqUnavailable => R::QueueIrqUnavailable,
                            E::PidUnavailable => R::QueuePidUnavailable,
                            E::SelectionUnavailable => R::QueueSelectionUnavailable,
                            E::SourcePresent => R::QueueSourcePresent,
                            E::ObservationUnavailable => R::QueueObservationUnavailable,
                            E::CapacityUnavailable => R::QueueCapacityUnavailable,
                        },
                        authenticated_owner: true,
                        reported_pid: None,
                        detail: failure_detail.phase,
                        subreason: failure_detail.subreason,
                        rejected_core: failure_detail.rejected_core,
                    });
                    irq = Some(retained_irq);
                    return Err(ProcError::Busy);
                }
            }
            super::reserve_prepared_bootstrap_creation_commit(
                pid,
                authenticated.creator_pid,
                abort_res.0,
                authenticated.abort_authority.meta.generation,
                authenticated.root,
            )?;
            // The exact owner remains locked through the successful Proc
            // transition. Invariant loss from here is not retryable Busy.
            let committing = begin_initial_image_commit_locked(
                &mut registry,
                slot_index,
                pid,
                authenticated.root,
                queue.take(),
            )
            .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(committing)
        })()
    };
    drop(queue);
    drop(irq);
    result
}

fn begin_initial_image_commit_locked(
    registry: &mut InitialImageCustodyRegistryV1,
    slot_index: usize,
    pid: u32,
    root: u64,
    queue: Option<crate::sched::arch::PreparedInitialRunQueueV1>,
) -> Result<InitialImageCommitOwnerV1, ProcError> {
    if queue.is_some()
        && !matches!(
            &registry.slots[slot_index],
            InitialImageCustodySlotV1::BootstrapPreparing {
                prepared: true,
                delivery_provenance: Some(_),
                ..
            }
        )
    {
        // Queue owns the IRQ mask while the caller holds the registry. This
        // is after the successful Proc phase reservation: never drop queue
        // through an Err return and restore IRQ under that registry lock.
        super::proc_group_exit_preclaimed_fail_stop();
    }
    let marker_creator_pid = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicPrepared { binding, .. } => Some(binding.initiator_pid),
        InitialImageCustodySlotV1::BootstrapPreparing {
            delivery_provenance,
            ..
        } => delivery_provenance.map(|provenance| provenance.creator_pid),
        _ => None,
    };
    let state = core::mem::replace(
        &mut registry.slots[slot_index],
        InitialImageCustodySlotV1::Committing {
            pid,
            creator_pid: marker_creator_pid,
        },
    );
    match state {
        InitialImageCustodySlotV1::DynamicPrepared {
            binding,
            pin,
            owner,
        } => {
            let identity = ProcExecutionAddressIdentityV1 {
                pid,
                root,
                address_revision: binding.target_address_revision,
            };
            if binding.target_pid != pid
                || binding.target_root != root
                || !pin_matches_identity(&pin, identity)
                || !proc_entry_matches_closed_identity(
                    identity,
                    abi::proc::ENV_CREATION_PHASE_COMMITTING,
                )
            {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = owner
                .begin_finalize(binding)
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(InitialImageCommitOwnerV1::Dynamic {
                marker: InitialImageTransitionMarkerV1::committing(
                    pid,
                    Some(binding.initiator_pid),
                ),
                pid,
                binding,
                pin,
                owner,
            })
        }
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding,
            pin,
            owner,
            prepared: true,
            delivery_provenance,
        } => {
            let identity = ProcExecutionAddressIdentityV1 {
                pid,
                root,
                address_revision: binding.identity.address_revision,
            };
            if binding.identity.pid != pid
                || binding.identity.root != root
                || queue.is_some() != delivery_provenance.is_some()
                || !pin_matches_identity(&pin, identity)
                || !proc_entry_matches_closed_identity(
                    identity,
                    abi::proc::ENV_CREATION_PHASE_COMMITTING,
                )
            {
                if queue.is_some() {
                    super::proc_group_exit_preclaimed_fail_stop();
                }
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = owner
                .begin_commit(binding)
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(InitialImageCommitOwnerV1::Bootstrap {
                queue,
                marker: InitialImageTransitionMarkerV1::committing(
                    pid,
                    delivery_provenance.map(|provenance| provenance.creator_pid),
                ),
                pid,
                binding,
                pin,
                owner,
                delivery_provenance,
            })
        }
        other => {
            registry.slots[slot_index] = other;
            Err(ProcError::Busy)
        }
    }
}

#[must_use = "committed-dormant custody must hand off or quarantine exactly"]
pub(crate) enum InitialImageCommittedOwnerV1 {
    Dynamic {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        binding: ExecutionCreationBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationCommittedDormantOwnerV1<'static, SLOTS>,
    },
    Bootstrap {
        queue: Option<crate::sched::arch::PreparedInitialRunQueueV1>,
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        binding: BootstrapInitialImageBindingV1,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: BootstrapInitialImageCommittedDormantOwnerV1<'static, SLOTS>,
        delivery_provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
    },
}

impl InitialImageCommitOwnerV1 {
    pub(crate) fn finalize_dormant(self) -> InitialImageCommittedOwnerV1 {
        match self {
            Self::Dynamic {
                marker,
                pid,
                binding,
                pin,
                owner,
            } => {
                let owner = owner
                    .finalize_dormant(binding)
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                InitialImageCommittedOwnerV1::Dynamic {
                    marker,
                    pid,
                    binding,
                    pin,
                    owner,
                }
            }
            Self::Bootstrap {
                queue,
                marker,
                pid,
                binding,
                pin,
                owner,
                delivery_provenance,
            } => {
                let owner = owner
                    .commit_dormant(binding)
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                InitialImageCommittedOwnerV1::Bootstrap {
                    queue,
                    marker,
                    pid,
                    binding,
                    pin,
                    owner,
                    delivery_provenance,
                }
            }
        }
    }
}

/// Dynamic committed-dormant custody, disjoint from bootstrap
/// owner.
#[must_use = "dynamic committed owner requires the matching lifecycle claim"]
pub(crate) struct DynamicInitialImageCommittedOwnerV1 {
    marker: InitialImageTransitionMarkerV1,
    pid: u32,
    binding: ExecutionCreationBindingV1,
    pin: ProcExecutionAddressIdentityPinV1,
    owner: ExecutionCreationCommittedDormantOwnerV1<'static, SLOTS>,
}

/// Bootstrap committed-dormant custody. Creator-owned images retain their
/// exact delivery provenance; Kernel-internal images carry None. Its typed
/// handoff accepts only BootServiceAdmissionOwnerV1, without LinuxCompat policy.
#[must_use = "bootstrap committed owner requires boot-service admission custody"]
pub(crate) struct BootstrapInitialImageCommittedOwnerV1 {
    queue: Option<crate::sched::arch::PreparedInitialRunQueueV1>,
    marker: InitialImageTransitionMarkerV1,
    pid: u32,
    binding: BootstrapInitialImageBindingV1,
    pin: ProcExecutionAddressIdentityPinV1,
    owner: BootstrapInitialImageCommittedDormantOwnerV1<'static, SLOTS>,
    delivery_provenance: Option<InitialImageBootstrapDeliveryProvenanceV1>,
}

/// Dynamic `LocalDirect` committed custody.
///
/// The wrapper owns the existing dynamic committed owner directly; it never
/// recreates custody from PID/root/binding scalars.
#[must_use = "LocalDirect committed custody must enter its disjoint run-admission chain"]
pub(crate) struct DynamicLocalInitialImageCommittedOwnerV1 {
    owner: DynamicInitialImageCommittedOwnerV1,
}

impl InitialImageCommittedOwnerV1 {
    pub(crate) fn into_dynamic_typed(self) -> Result<DynamicInitialImageCommittedOwnerV1, Self> {
        match self {
            Self::Dynamic {
                marker,
                pid,
                binding,
                pin,
                owner,
            } => Ok(DynamicInitialImageCommittedOwnerV1 {
                marker,
                pid,
                binding,
                pin,
                owner,
            }),
            other => Err(other),
        }
    }

    pub(crate) fn into_bootstrap_typed(
        self,
    ) -> Result<BootstrapInitialImageCommittedOwnerV1, Self> {
        match self {
            Self::Bootstrap {
                queue,
                marker,
                pid,
                binding,
                pin,
                owner,
                delivery_provenance,
            } => Ok(BootstrapInitialImageCommittedOwnerV1 {
                queue,
                marker,
                pid,
                binding,
                pin,
                owner,
                delivery_provenance,
            }),
            other => Err(other),
        }
    }
}

/// The only bootstrap-side run-admission input. Construction borrows the live
/// non-Copy bootstrap owner and consumes the Proc suffix; PID/root copies alone
/// cannot create this owner.
#[must_use = "boot-service admission owner must enter the bootstrap handoff"]
pub(crate) struct BootServiceAdmissionOwnerV1 {
    binding: BootstrapInitialImageBindingV1,
    seal: super::ProductionExecutionRunAdmissionSealV1,
    configuration_freeze: Option<crate::sched::config::InitialRunConfigurationFreezeV1>,
    _not_copy_or_send: core::marker::PhantomData<*mut ()>,
}

impl BootServiceAdmissionOwnerV1 {
    pub(crate) fn initial_run_queue_binding_exact(&self) -> Option<BootstrapInitialImageBindingV1> {
        let identity = ProcExecutionAddressIdentityV1 {
            pid: self.binding.identity.pid,
            root: self.binding.identity.root,
            address_revision: self.binding.identity.address_revision,
        };
        (self.binding.seal_generation != 0
            && self
                .configuration_freeze
                .as_ref()
                .is_some_and(|configuration| configuration.retained_exact(identity.pid))
            && self.seal.matches_boot_service_exact(identity))
        .then_some(self.binding)
    }
}

/// The only dynamic-local run-admission input. It binds the exact future
/// admission class and creation transaction generation while retaining the
/// non-Copy Proc/admission seal.
#[must_use = "LocalDirect admission custody must join the exact committed owner"]
pub(crate) struct LocalDirectRunAdmissionOwnerV1 {
    binding: ExecutionCreationBindingV1,
    admission_generation: u64,
    seal: super::ProductionExecutionRunAdmissionSealV1,
}

/// Module-private construction token closing the seal's final publish to the
/// typed Ready composites below.
pub(crate) struct InitialImageRunAdmissionPublishPermitV1 {
    _private: (),
}

/// Minted only after the EndpointBound commit claim and retained seal have
/// been joined. It keeps execution closed until the once queue publication.
pub(crate) struct InitialImageEndpointRunAdmissionPublishPermitV1 {
    expected: crate::sched::execution_lifecycle::ExecutionLifecycleCommitProjectionV1,
}
impl InitialImageEndpointRunAdmissionPublishPermitV1 {
    pub(crate) fn projection(
        &self,
    ) -> crate::sched::execution_lifecycle::ExecutionLifecycleCommitProjectionV1 {
        self.expected
    }
}

pub(crate) struct DynamicInitialImageRunAdmissionPreparePermitV1 {
    _private: (),
}

/// Dynamic final composite. Dropping it consumes the A1 claim into sticky
/// quarantine, poisons the sealed run admission, and drops the retained
/// creation owner closed; no runnable or retryable state leaks.
#[must_use = "dynamic run admission must publish through the exact final composite"]
pub(crate) struct InitialImageRunAdmissionReadyV1<'a, const MAILBOX: usize, const PID_SLOTS: usize>
{
    owner: Option<DynamicInitialImageCommittedOwnerV1>,
    claim: Option<
        crate::sched::execution_lifecycle::ExecutionLifecycleCommitClaimV1<'a, MAILBOX, PID_SLOTS>,
    >,
    seal: Option<super::ProductionExecutionRunAdmissionSealV1>,
    expected: crate::sched::execution_lifecycle::ExecutionLifecycleCommitProjectionV1,
}

impl<const MAILBOX: usize, const PID_SLOTS: usize>
    InitialImageRunAdmissionReadyV1<'_, MAILBOX, PID_SLOTS>
{
    pub(crate) fn digest_projection(
        &self,
    ) -> crate::sched::execution_lifecycle::ExecutionLifecycleProspectiveAdmissionProjectionV1 {
        self.claim
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop())
            .digest_projection()
    }

    /// Exact revalidation is the final check. Both following transitions are
    /// fixed-size and have no fallible return; invariant loss fail-stops.
    pub(crate) fn publish_infallible(
        mut self,
        digests: crate::sched::execution_lifecycle::ExecutionLifecycleAdmissionDigestSetV1,
    ) -> crate::sched::execution_lifecycle::ExecutionLifecycleAdmittedProjectionV1 {
        let claim = self
            .claim
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let seal = self
            .seal
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let owner = self
            .owner
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        if claim.projection() != self.expected
            || !seal.matches_dynamic_claim_exact(claim)
            || !crate::sched::execution_creation::dynamic_initial_image_matches_lifecycle_commit_v1(
                owner.binding,
                self.expected,
            )
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let DynamicInitialImageCommittedOwnerV1 {
            mut marker,
            pid,
            binding,
            pin,
            owner,
        } = self
            .owner
            .take()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let identity = ProcExecutionAddressIdentityV1 {
            pid,
            root: binding.target_root,
            address_revision: binding.target_address_revision,
        };
        InitialImageRuntimeLifecycleHandoffSuffixV1 {
            identity,
            pin,
            owner,
        }
        .consume(|owner| owner.handoff_to_runtime_lifecycle(binding))
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        marker.clear_exact();
        let claim = self
            .claim
            .take()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let admitted = claim
            .commit(digests)
            .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        let seal = self
            .seal
            .take()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        seal.publish_endpoint_initial_queue_pending_infallible(
            InitialImageEndpointRunAdmissionPublishPermitV1 {
                expected: self.expected,
            },
        );
        admitted
    }
}

impl<const MAILBOX: usize, const PID_SLOTS: usize> Drop
    for InitialImageRunAdmissionReadyV1<'_, MAILBOX, PID_SLOTS>
{
    fn drop(&mut self) {
        if let Some(claim) = self.claim.take() {
            claim.quarantine_closed_infallible();
        }
        drop(self.seal.take());
        drop(self.owner.take());
    }
}

/// Bootstrap final composite. It deliberately contains no lifecycle claim and
/// no LinuxCompat reference.
#[must_use = "bootstrap run admission must publish through boot-service custody"]
pub(crate) struct BootstrapInitialImageRunAdmissionReadyV1 {
    // Abandoning a prepared composite releases queue custody first, then
    // closes admission/configuration before releasing the image address pin.
    queue: Option<crate::sched::arch::PreparedInitialRunQueueV1>,
    admission: BootServiceAdmissionOwnerV1,
    owner: BootstrapInitialImageCommittedOwnerV1,
}

impl BootstrapInitialImageRunAdmissionReadyV1 {
    pub(crate) fn publish_infallible(self) {
        let Self {
            owner,
            mut admission,
            mut queue,
        } = self;
        let identity = owner.run_admission_identity_exact();
        if admission.binding != owner.binding
            || !admission.seal.matches_boot_service_exact(identity)
            || !owner.configuration_freeze_matches_exact(admission.configuration_freeze.as_ref())
            || queue.is_some() != owner.delivery_provenance.is_some()
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let BootstrapInitialImageCommittedOwnerV1 {
            mut marker,
            binding,
            pin,
            owner,
            ..
        } = owner;
        InitialImageRuntimeLifecycleHandoffSuffixV1 {
            identity,
            pin,
            owner,
        }
        .consume(|owner| owner.handoff_to_runtime_lifecycle(binding))
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        if let Some(queue) = queue.as_mut() {
            queue.publish_infallible(&admission);
        }
        marker.clear_exact();
        admission
            .seal
            .publish_run_admission_infallible(InitialImageRunAdmissionPublishPermitV1 {
                _private: (),
            });
        // Queue/selection remain held while admission opens and configuration
        // is restored. No first dispatch can observe the FROZEN config phase.
        if let Some(configuration) = admission.configuration_freeze.take() {
            configuration.release_infallible(identity.pid);
        }
        if let Some(queue) = queue {
            queue.complete_after_admission_and_configuration_infallible(
                InitialImageRunAdmissionPublishPermitV1 { _private: () },
            );
        }
    }
}

impl BootstrapInitialImageCommittedOwnerV1 {
    fn configuration_freeze_matches_exact(
        &self,
        configuration: Option<&crate::sched::config::InitialRunConfigurationFreezeV1>,
    ) -> bool {
        match (self.delivery_provenance, configuration) {
            (None, None) => true,
            (Some(provenance), Some(configuration)) => {
                provenance.binding == self.binding
                    && provenance.abort_authority.meta.owner == provenance.creator_pid
                    && configuration.retained_exact(self.pid)
            }
            _ => false,
        }
    }

    pub(crate) fn run_admission_identity_exact(&self) -> ProcExecutionAddressIdentityV1 {
        ProcExecutionAddressIdentityV1 {
            pid: self.pid,
            root: self.binding.identity.root,
            address_revision: self.binding.identity.address_revision,
        }
    }

    pub(crate) const fn admission_generation_exact(&self) -> u64 {
        self.binding.seal_generation
    }

    pub(crate) fn prepare_boot_service_admission_owner(
        &self,
        proc_suffix: super::InitialImageProcCommitSuffixV1,
        admission_generation: u64,
        configuration_freeze: Option<crate::sched::config::InitialRunConfigurationFreezeV1>,
    ) -> Result<BootServiceAdmissionOwnerV1, ProcError> {
        let identity = self.run_admission_identity_exact();
        if admission_generation == 0
            || admission_generation != self.binding.seal_generation
            || !pin_matches_identity(&self.pin, identity)
            || !self.configuration_freeze_matches_exact(configuration_freeze.as_ref())
        {
            return Err(ProcError::Busy);
        }
        let seal = proc_suffix.prepare_boot_service_run_admission_seal(self)?;
        Ok(BootServiceAdmissionOwnerV1 {
            binding: self.binding,
            seal,
            configuration_freeze,
            _not_copy_or_send: core::marker::PhantomData,
        })
    }

    pub(crate) fn handoff_boot_service_before_run_admission(
        mut self,
        admission: BootServiceAdmissionOwnerV1,
    ) -> Result<BootstrapInitialImageRunAdmissionReadyV1, ProcError> {
        let identity = self.run_admission_identity_exact();
        if admission.binding != self.binding
            || !admission.seal.matches_boot_service_exact(identity)
            || !pin_matches_identity(&self.pin, identity)
            || !self.configuration_freeze_matches_exact(admission.configuration_freeze.as_ref())
            || self.queue.is_some() != self.delivery_provenance.is_some()
        {
            return Err(ProcError::Busy);
        }
        let queue = self.queue.take();
        Ok(BootstrapInitialImageRunAdmissionReadyV1 {
            owner: self,
            admission,
            queue,
        })
    }
}

impl DynamicInitialImageCommittedOwnerV1 {
    pub(crate) fn into_dynamic_local_direct_typed(
        self,
    ) -> Result<DynamicLocalInitialImageCommittedOwnerV1, Self> {
        if !crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
            self.binding,
            self.binding.transaction_generation,
        ) {
            return Err(self);
        }
        Ok(DynamicLocalInitialImageCommittedOwnerV1 { owner: self })
    }

    pub(crate) fn prepare_run_admission<'a, const MAILBOX: usize, const PID_SLOTS: usize>(
        self,
        proc_suffix: super::InitialImageProcCommitSuffixV1,
        claim: crate::sched::execution_lifecycle::ExecutionLifecycleCommitClaimV1<
            'a,
            MAILBOX,
            PID_SLOTS,
        >,
    ) -> Result<InitialImageRunAdmissionReadyV1<'a, MAILBOX, PID_SLOTS>, ProcError> {
        let expected = claim.projection();
        let pid = self.pid;
        let binding = self.binding;
        let identity = ProcExecutionAddressIdentityV1 {
            pid,
            root: binding.target_root,
            address_revision: binding.target_address_revision,
        };
        if !crate::sched::execution_creation::dynamic_initial_image_matches_lifecycle_commit_v1(
            binding, expected,
        ) || !pin_matches_identity(&self.pin, identity)
        {
            claim.quarantine_closed_infallible();
            return Err(ProcError::Busy);
        }
        let seal = match proc_suffix.prepare_dynamic_run_admission_seal(
            &claim,
            DynamicInitialImageRunAdmissionPreparePermitV1 { _private: () },
        ) {
            Ok(seal) => seal,
            Err(error) => {
                claim.quarantine_closed_infallible();
                return Err(error);
            }
        };
        if !seal.matches_dynamic_claim_exact(&claim) {
            claim.quarantine_closed_infallible();
            return Err(ProcError::Busy);
        }
        Ok(InitialImageRunAdmissionReadyV1 {
            owner: Some(self),
            claim: Some(claim),
            seal: Some(seal),
            expected,
        })
    }
}

impl DynamicLocalInitialImageCommittedOwnerV1 {
    pub(crate) const fn binding_exact(&self) -> ExecutionCreationBindingV1 {
        self.owner.binding
    }

    fn run_admission_identity_exact(&self) -> ProcExecutionAddressIdentityV1 {
        let binding = self.binding_exact();
        ProcExecutionAddressIdentityV1 {
            pid: self.owner.pid,
            root: binding.target_root,
            address_revision: binding.target_address_revision,
        }
    }

    pub(crate) fn prepare_local_direct_admission_owner(
        &self,
        proc_suffix: super::InitialImageProcCommitSuffixV1,
        admission_generation: u64,
    ) -> Result<LocalDirectRunAdmissionOwnerV1, ProcError> {
        let binding = self.binding_exact();
        let identity = self.run_admission_identity_exact();
        if !crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
            binding,
            admission_generation,
        ) || binding.target_pid != identity.pid
            || !pin_matches_identity(&self.owner.pin, identity)
        {
            return Err(ProcError::Busy);
        }
        let seal =
            proc_suffix.prepare_local_direct_run_admission_seal(self, admission_generation)?;
        if !seal.matches_local_direct_exact(binding, admission_generation) {
            return Err(ProcError::Busy);
        }
        Ok(LocalDirectRunAdmissionOwnerV1 {
            binding,
            admission_generation,
            seal,
        })
    }

    pub(crate) fn handoff_local_direct_before_run_admission(
        self,
        admission: LocalDirectRunAdmissionOwnerV1,
    ) -> Result<DynamicLocalInitialImageRunAdmissionReadyV1, ProcError> {
        let binding = self.binding_exact();
        let identity = self.run_admission_identity_exact();
        if admission.binding != binding
            || !crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
                binding,
                admission.admission_generation,
            )
            || !admission
                .seal
                .matches_local_direct_exact(binding, admission.admission_generation)
            || !pin_matches_identity(&self.owner.pin, identity)
        {
            return Err(ProcError::Busy);
        }
        Ok(DynamicLocalInitialImageRunAdmissionReadyV1 {
            owner: Some(self),
            admission: Some(admission),
        })
    }
}

/// Final LocalDirect composite. It contains neither a lifecycle permit nor
/// boot-service custody. Losing it poisons the run-admission seal before the
/// committed owner publishes exact creation quarantine.
#[must_use = "LocalDirect Ready custody must publish through the exact owner pair"]
pub(crate) struct DynamicLocalInitialImageRunAdmissionReadyV1 {
    owner: Option<DynamicLocalInitialImageCommittedOwnerV1>,
    admission: Option<LocalDirectRunAdmissionOwnerV1>,
}

impl DynamicLocalInitialImageRunAdmissionReadyV1 {
    pub(crate) fn publish_infallible(mut self) {
        let owner = self
            .owner
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let admission = self
            .admission
            .as_ref()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        let binding = owner.binding_exact();
        let identity = owner.run_admission_identity_exact();
        if admission.binding != binding
            || !crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
                binding,
                admission.admission_generation,
            )
            || !admission
                .seal
                .matches_local_direct_exact(binding, admission.admission_generation)
            || !pin_matches_identity(&owner.owner.pin, identity)
        {
            super::proc_group_exit_preclaimed_fail_stop();
        }

        let DynamicLocalInitialImageCommittedOwnerV1 {
            owner:
                DynamicInitialImageCommittedOwnerV1 {
                    mut marker,
                    pid,
                    binding,
                    pin,
                    owner,
                },
        } = self
            .owner
            .take()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        InitialImageRuntimeLifecycleHandoffSuffixV1 {
            identity: ProcExecutionAddressIdentityV1 {
                pid,
                root: binding.target_root,
                address_revision: binding.target_address_revision,
            },
            pin,
            owner,
        }
        .consume(|owner| owner.handoff_to_runtime_lifecycle(binding))
        .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
        marker.clear_exact();

        let LocalDirectRunAdmissionOwnerV1 { seal, .. } = self
            .admission
            .take()
            .unwrap_or_else(|| super::proc_group_exit_preclaimed_fail_stop());
        seal.publish_run_admission_infallible(InitialImageRunAdmissionPublishPermitV1 {
            _private: (),
        });
    }
}

impl Drop for DynamicLocalInitialImageRunAdmissionReadyV1 {
    fn drop(&mut self) {
        drop(self.admission.take());
        drop(self.owner.take());
    }
}

/// Single consuming suffix for the runtime lifecycle owner and the exact
/// execution-address pin. The pin remains live while the core handoff runs and
/// is explicitly released only after that handoff succeeds.
#[must_use = "runtime lifecycle handoff suffix must be consumed exactly"]
struct InitialImageRuntimeLifecycleHandoffSuffixV1<Owner> {
    identity: ProcExecutionAddressIdentityV1,
    pin: ProcExecutionAddressIdentityPinV1,
    owner: Owner,
}

fn handoff_owner_before_pin_release_v1<Owner, Record, Error>(
    owner: Owner,
    handoff: impl FnOnce(Owner) -> Result<Record, Error>,
    release_pin: impl FnOnce() -> Result<(), Error>,
) -> Result<Record, Error> {
    let record = handoff(owner)?;
    release_pin()?;
    Ok(record)
}

impl<Owner> InitialImageRuntimeLifecycleHandoffSuffixV1<Owner> {
    fn consume<Record, HandoffError>(
        self,
        handoff: impl FnOnce(Owner) -> Result<Record, HandoffError>,
    ) -> Result<Record, ()> {
        if !pin_matches_identity(&self.pin, self.identity) {
            return Err(());
        }
        let Self {
            identity: _,
            pin,
            owner,
        } = self;
        handoff_owner_before_pin_release_v1(
            owner,
            |owner| handoff(owner).map_err(|_| ()),
            || pin.release_exact().map_err(|_| ()),
        )
    }
}

impl InitialImageCommittedOwnerV1 {
    /// Seal an authenticated post-custody failure as permanently unknown.
    /// Registry closure is published before the exact core owner and address
    /// pin are dropped, so no copyable binding can recreate either owner.
    pub(crate) fn quarantine_unknown_outcome(self) {
        match self {
            Self::Dynamic {
                mut marker,
                pin,
                owner,
                ..
            } => {
                marker.quarantine_exact();
                drop(owner);
                drop(pin);
            }
            Self::Bootstrap {
                queue,
                mut marker,
                pin,
                owner,
                ..
            } => {
                drop(queue);
                marker.quarantine_exact();
                drop(owner);
                drop(pin);
            }
        }
    }
}

#[must_use = "invalidation custody must release its pin, quarantine, or close exactly"]
pub(crate) enum InitialImageInvalidatedOwnerV1 {
    Dynamic {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: ExecutionCreationInvalidatedOwnerV1<'static, SLOTS>,
    },
    Bootstrap {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        pin: ProcExecutionAddressIdentityPinV1,
        owner: BootstrapInitialImageInvalidatedOwnerV1<'static, SLOTS>,
    },
}

pub(crate) fn begin_initial_image_invalidation(
    pid: u32,
    root: u64,
) -> Result<InitialImageInvalidatedOwnerV1, ProcError> {
    let slot_index = slot_index(pid)?;
    let mut registry = INITIAL_IMAGE_CUSTODY.lock();
    let marker_creator_pid = match &registry.slots[slot_index] {
        InitialImageCustodySlotV1::DynamicCreating { binding, .. }
        | InitialImageCustodySlotV1::DynamicPrepared { binding, .. } => Some(binding.initiator_pid),
        InitialImageCustodySlotV1::BootstrapPreparing {
            delivery_provenance,
            ..
        } => delivery_provenance.map(|provenance| provenance.creator_pid),
        _ => None,
    };
    let state = core::mem::replace(
        &mut registry.slots[slot_index],
        InitialImageCustodySlotV1::Invalidating {
            pid,
            creator_pid: marker_creator_pid,
        },
    );
    match state {
        InitialImageCustodySlotV1::DynamicCreating {
            binding,
            pin,
            owner,
        } => {
            if binding.target_pid != pid || binding.target_root != root || !pin.revalidate() {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = owner
                .revoke(
                    binding,
                    ExecutionCreationInvalidationReasonV1::ExplicitRevoke,
                )
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(InitialImageInvalidatedOwnerV1::Dynamic {
                marker: InitialImageTransitionMarkerV1::invalidating(
                    pid,
                    Some(binding.initiator_pid),
                ),
                pid,
                pin,
                owner,
            })
        }
        InitialImageCustodySlotV1::DynamicPrepared {
            binding,
            pin,
            owner,
        } => {
            if binding.target_pid != pid || binding.target_root != root || !pin.revalidate() {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = owner
                .revoke(
                    binding,
                    ExecutionCreationInvalidationReasonV1::ExplicitRevoke,
                )
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(InitialImageInvalidatedOwnerV1::Dynamic {
                marker: InitialImageTransitionMarkerV1::invalidating(
                    pid,
                    Some(binding.initiator_pid),
                ),
                pid,
                pin,
                owner,
            })
        }
        InitialImageCustodySlotV1::BootstrapPreparing {
            binding,
            pin,
            owner,
            delivery_provenance,
            ..
        } => {
            if binding.identity.pid != pid || binding.identity.root != root || !pin.revalidate() {
                owner
                    .quarantine_unknown_outcome()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                registry.slots[slot_index] = InitialImageCustodySlotV1::QuarantinedClosed { pid };
                return Err(ProcError::Busy);
            }
            let owner = owner
                .invalidate(
                    binding,
                    BootstrapInitialImageInvalidationReasonV1::ExplicitRevoke,
                )
                .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
            Ok(InitialImageInvalidatedOwnerV1::Bootstrap {
                marker: InitialImageTransitionMarkerV1::invalidating(
                    pid,
                    delivery_provenance.map(|provenance| provenance.creator_pid),
                ),
                pid,
                pin,
                owner,
            })
        }
        other => {
            registry.slots[slot_index] = other;
            Err(ProcError::Busy)
        }
    }
}

impl InitialImageInvalidatedOwnerV1 {
    /// Release the exact address pin only after Proc/admission moved to the
    /// closed aborting phase.  The returned owner must remain live through
    /// Proc teardown and clear the mechanism slot only after Proc absence.
    pub(crate) fn release_pin_for_teardown(self) -> InitialImageInvalidatedAfterPinReleaseV1 {
        match self {
            Self::Dynamic {
                marker,
                pid,
                pin,
                owner,
            } => {
                pin.release_exact()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                InitialImageInvalidatedAfterPinReleaseV1::Dynamic { marker, pid, owner }
            }
            Self::Bootstrap {
                marker,
                pid,
                pin,
                owner,
            } => {
                pin.release_exact()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                InitialImageInvalidatedAfterPinReleaseV1::Bootstrap { marker, pid, owner }
            }
        }
    }
}

#[must_use = "post-pin invalidation custody must clear or quarantine exactly"]
pub(crate) enum InitialImageInvalidatedAfterPinReleaseV1 {
    Dynamic {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        owner: ExecutionCreationInvalidatedOwnerV1<'static, SLOTS>,
    },
    Bootstrap {
        marker: InitialImageTransitionMarkerV1,
        pid: u32,
        owner: BootstrapInitialImageInvalidatedOwnerV1<'static, SLOTS>,
    },
}

impl InitialImageInvalidatedAfterPinReleaseV1 {
    /// Teardown failed after the address pin was irreversibly released.  The
    /// Proc caller must poison the still-visible creation; this consumes local
    /// custody into a permanent closed quarantine instead of reopening a
    /// runnable or retryable state.
    pub(crate) fn quarantine_after_failed_teardown(self) {
        match self {
            Self::Dynamic {
                mut marker, owner, ..
            } => {
                marker.quarantine_exact();
                // Dropping the retained core invalidation owner converts its
                // exact slot to QUARANTINED_CLOSED (OwnerCustodyLost).
                drop(owner);
            }
            Self::Bootstrap {
                mut marker, owner, ..
            } => {
                marker.quarantine_exact();
                // Dropping the retained core invalidation owner converts its
                // exact slot to QUARANTINED_CLOSED (OwnerCustodyLost).
                drop(owner);
            }
        }
    }

    pub(crate) fn clear_after_proc_release(self) {
        let pid = match &self {
            Self::Dynamic { pid, .. } | Self::Bootstrap { pid, .. } => *pid,
        };
        if PROC_TABLE.lock().get_opt(pid).is_some() {
            super::proc_group_exit_preclaimed_fail_stop();
        }
        let mut marker = match self {
            Self::Dynamic { marker, owner, .. } => {
                owner
                    .clear_exact()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                marker
            }
            Self::Bootstrap { marker, owner, .. } => {
                owner
                    .clear_exact()
                    .unwrap_or_else(|_| super::proc_group_exit_preclaimed_fail_stop());
                marker
            }
        };
        marker.clear_exact();
    }
}

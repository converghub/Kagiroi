//! Production ownership for the architecture-neutral execution-retirement
//! coordinator.
//!
//! This adapter intentionally contains no Linux thread-group, target-selection,
//! timeout, or retry policy. Callers supply the exact generation-tagged PID
//! set; the kernel only closes execution admission and exposes the bounded
//! reservation/guard mechanism.

use super::creation_admission_phase::{
    EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
    EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(kagiroi_linux_personality_active)]
use abi::image_replacement_observer::{CreationRejectionKindV3, CreationRejectionV3};

#[cfg(target_arch = "aarch64")]
pub(crate) use super::creation_admission_phase::PreparedBootstrapCloseV1;

#[cfg(target_arch = "aarch64")]
use crate::sched::execution_retirement_core::{
    ExactPidSetV1, ExecutionCoreAckOutcomeV2, ExecutionCoreObservationV2,
    ExecutionRemoteQuiescenceV2, ExecutionSafePointStateV2, RetiringAddressIdentityV2,
    TopologyIdentityV2,
};
use crate::sched::execution_retirement_core::{
    ExecutionCoreAckErrorV2, ExecutionCoreAckLedgerV2, ExecutionIntroductionGuardV1,
    ExecutionMutationGuardV1, ExecutionRetirementErrorV1, ExecutionSetRetirementDrainV1,
    ExecutionSetRetirementReservationV1, ExecutionSetRetirementV1,
};

const EXECUTION_SLOT_COUNT: usize = crate::proc::MAX_ENVS;
const EXECUTION_CORE_COUNT: usize = crate::sched::arch::MAX_CORE;

#[cfg_attr(
    target_arch = "aarch64",
    unsafe(export_name = "KAGIROI_EXECUTION_RETIREMENT_V1")
)]
static EXECUTION_RETIREMENT: ExecutionSetRetirementV1<EXECUTION_SLOT_COUNT> =
    ExecutionSetRetirementV1::new();
static EXECUTION_CORE_ACKS: ExecutionCoreAckLedgerV2<EXECUTION_CORE_COUNT, EXECUTION_SLOT_COUNT> =
    ExecutionCoreAckLedgerV2::new();
static PUBLISHED_EPOCH: AtomicU32 = AtomicU32::new(0);
static CREATION_ADMISSION_COHORT_ROOT: [AtomicU64; EXECUTION_SLOT_COUNT] =
    [const { AtomicU64::new(0) }; EXECUTION_SLOT_COUNT];
static CREATION_ADMISSION_COHORT_ROOT_GENERATION: [AtomicU64; EXECUTION_SLOT_COUNT] =
    [const { AtomicU64::new(0) }; EXECUTION_SLOT_COUNT];
/// Nonzero means the exact PID slot is owned by one resident N=2 execution
/// gate.  Creation admission cannot reuse the slot until that gate clears its
/// globally unique nonce after raw rollback or terminal teardown.
static EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1: [AtomicU64; EXECUTION_SLOT_COUNT] =
    [const { AtomicU64::new(0) }; EXECUTION_SLOT_COUNT];

pub type ProductionExecutionIntroductionGuardV1 =
    ExecutionIntroductionGuardV1<'static, EXECUTION_SLOT_COUNT>;
pub(crate) type ProductionExecutionMutationGuardV1 =
    ExecutionMutationGuardV1<'static, EXECUTION_SLOT_COUNT>;

const fn is_private_run_admission_phase_v1(phase: u8) -> bool {
    phase == EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1
        || phase == EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1
}

#[cold]
#[track_caller]
fn execution_creation_admission_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::CreationAdmission,
        &[],
    );
}

#[must_use = "creation admission reservation must publish or abort exactly once"]
pub(crate) struct ProductionExecutionCreationAdmissionReservationV1 {
    pid: u32,
    active: bool,
}

/// Move-only ownership of both per-PID resident-pair membership markers.
///
/// Minting is jointly anchored by each already-reserved creation-admission
/// slot and its exact cohort binding. The caller's move-only prepared cohort
/// retains those reservations; the marker owner may clear only before raw
/// staging or after both raw slots have returned to the empty terminal state.
#[must_use = "resident pair markers must remain retained across raw COMMITTED or clear outside it"]
#[cfg(target_arch = "aarch64")]
pub(crate) struct ProductionExecutionPairResidentMemberMarkersV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    nonce: u64,
    active: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

#[cfg(target_arch = "aarch64")]
impl ProductionExecutionPairResidentMemberMarkersV1 {
    pub(crate) fn retained_exact(
        &self,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
        nonce: u64,
    ) -> bool {
        self.active
            && self.identities == identities
            && self.nonce == nonce
            && nonce != 0
            && identities.iter().all(|identity| {
                EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1
                    .get(crate::proc::pid_index(identity.full_pid()))
                    .is_some_and(|marker| marker.load(Ordering::Acquire) == nonce)
            })
    }

    pub(crate) fn clear_outside_raw_committed_window_infallible(mut self) {
        if !self.retained_exact(self.identities, self.nonce)
            || self.identities.iter().any(|identity| {
                !EXECUTION_RETIREMENT
                    .creation_admission_snapshot(identity.full_pid())
                    .is_ok_and(|(pid, phase)| {
                        (pid == identity.full_pid()
                            && phase == EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
                            || (pid == 0 && phase == 0)
                    })
            })
        {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        for identity in self.identities.into_iter().rev() {
            let marker = EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1
                .get(crate::proc::pid_index(identity.full_pid()))
                .unwrap_or_else(|| execution_creation_admission_fail_stop());
            if marker
                .compare_exchange(self.nonce, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                core::mem::forget(self);
                execution_creation_admission_fail_stop();
            }
        }
        self.active = false;
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for ProductionExecutionPairResidentMemberMarkersV1 {
    fn drop(&mut self) {
        if self.active {
            execution_creation_admission_fail_stop();
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn reserve_execution_pair_resident_member_markers_exact_v1(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    nonce: u64,
) -> Result<ProductionExecutionPairResidentMemberMarkersV1, ExecutionRetirementErrorV1> {
    if nonce == 0
        || identities[0].full_pid() == identities[1].full_pid()
        || crate::proc::pid_index(identities[0].full_pid())
            == crate::proc::pid_index(identities[1].full_pid())
        || identities.iter().any(|identity| {
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
            ) != Some(*identity)
        })
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    let indices = identities.map(|identity| crate::proc::pid_index(identity.full_pid()));
    if indices.iter().any(|index| {
        *index >= EXECUTION_SLOT_COUNT
            || EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1[*index].load(Ordering::Acquire) != 0
    }) || identities.iter().zip(indices).any(|(identity, index)| {
        CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) != identity.root()
            || CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                != identity.root_generation()
            || !EXECUTION_RETIREMENT
                .creation_admission_snapshot(identity.full_pid())
                .is_ok_and(|(pid, phase)| {
                    pid == identity.full_pid()
                        && phase == EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1
                })
    }) {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    if EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1[indices[0]]
        .compare_exchange(0, nonce, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    if EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1[indices[1]]
        .compare_exchange(0, nonce, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1[indices[0]]
            .compare_exchange(nonce, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    Ok(ProductionExecutionPairResidentMemberMarkersV1 {
        identities,
        nonce,
        active: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

pub(crate) fn execution_pair_resident_member_nonce_exact_v1(pid: u32) -> Option<u64> {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
        return None;
    }
    EXECUTION_PAIR_RESIDENT_MEMBER_NONCES_V1
        .get(crate::proc::pid_index(pid))
        .map(|marker| marker.load(Ordering::Acquire))
}

impl ProductionExecutionCreationAdmissionReservationV1 {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn observation_cell_exact(&self, pid: u32) -> Option<&AtomicU64> {
        if !self.matches_reserved_closed_exact(pid) {
            return None;
        }
        EXECUTION_RETIREMENT.creation_admission_observation_cell_exact(
            pid,
            EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        )
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn matches_reserved_closed_exact(&self, pid: u32) -> bool {
        self.active
            && self.pid == pid
            && creation_admission_matches_exact(pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
    }

    pub(crate) fn publish_infallible(mut self, phase: u8) {
        if is_private_run_admission_phase_v1(phase)
            || EXECUTION_RETIREMENT
                .transition_creation_admission(
                    self.pid,
                    EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
                    phase,
                )
                .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }
}

impl Drop for ProductionExecutionCreationAdmissionReservationV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if EXECUTION_RETIREMENT
            .clear_creation_admission(self.pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) type ProductionExecutionCreationPhaseTransitionV1 =
    super::creation_admission_phase::CreationAdmissionPhaseTransitionV1<
        'static,
        EXECUTION_SLOT_COUNT,
    >;

/// Non-Copy ownership of one exact `COMMITTING` creation-admission mirror.
///
/// While this owner is live, the generic fallible phase transition entry
/// rejects the pinned PID. The sole final method revalidates the exact full PID
/// and performs the already-prepared `COMMITTING -> COMMITTED` publication as
/// a bounded fail-stop suffix.
#[cfg(target_arch = "aarch64")]
#[must_use = "run-admission pin must publish or be dropped closed"]
pub(crate) struct ProductionExecutionRunAdmissionPinV1 {
    pid: u32,
    active: bool,
    _not_copy_or_send: core::marker::PhantomData<*mut ()>,
}

#[cfg(target_arch = "aarch64")]
impl ProductionExecutionRunAdmissionPinV1 {
    pub(crate) fn matches_committing_exact(&self, pid: u32) -> bool {
        self.active
            && self.pid == pid
            && creation_admission_matches_exact(pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1)
    }

    pub(crate) fn publish_committed_infallible(mut self) {
        if !self.matches_committing_exact(self.pid)
            || EXECUTION_RETIREMENT
                .transition_creation_admission(
                    self.pid,
                    EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
                    abi::proc::ENV_CREATION_PHASE_COMMITTED,
                )
                .is_err()
        {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }

    pub(crate) fn publish_endpoint_initial_queue_pending_infallible(mut self) {
        if !abi::proc::is_dynamic_pid_v1(self.pid) || !self.matches_committing_exact(self.pid) {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        match super::creation_admission_phase::begin_endpoint_initial_queue_pending_phase_v1(
            &EXECUTION_RETIREMENT,
            self.pid,
        ) {
            Ok(transition) => transition.commit(),
            Err(_) => {
                core::mem::forget(self);
                execution_creation_admission_fail_stop();
            }
        }
        self.active = false;
    }

    pub(crate) fn poison_closed_infallible(mut self) {
        if !self.matches_committing_exact(self.pid)
            || EXECUTION_RETIREMENT
                .transition_creation_admission(
                    self.pid,
                    EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
                    abi::proc::ENV_CREATION_PHASE_POISONED,
                )
                .is_err()
        {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for ProductionExecutionRunAdmissionPinV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if EXECUTION_RETIREMENT
            .transition_creation_admission(
                self.pid,
                EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
                abi::proc::ENV_CREATION_PHASE_COMMITTING,
            )
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn pin_execution_run_admission_committing_exact(
    pid: u32,
) -> Result<ProductionExecutionRunAdmissionPinV1, ExecutionRetirementErrorV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
        return Err(ExecutionRetirementErrorV1::InvalidPid);
    }
    if crate::proc::pid_index(pid) >= EXECUTION_SLOT_COUNT {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionMismatch);
    }
    EXECUTION_RETIREMENT.transition_creation_admission(
        pid,
        abi::proc::ENV_CREATION_PHASE_COMMITTING,
        EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
    )?;
    Ok(ProductionExecutionRunAdmissionPinV1 {
        pid,
        active: true,
        _not_copy_or_send: core::marker::PhantomData,
    })
}

#[must_use = "creation admission retirement must clear or restore exactly once"]
#[cfg(target_arch = "aarch64")]
pub(crate) struct ProductionExecutionCreationAdmissionRetirementV1 {
    pid: u32,
    previous_phase: u8,
    active: bool,
}

#[cfg(target_arch = "aarch64")]
impl ProductionExecutionCreationAdmissionRetirementV1 {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn matches_closed_exact(&self, pid: u32) -> bool {
        self.active
            && self.pid == pid
            && creation_admission_matches_exact(pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn clear_infallible(mut self) {
        if EXECUTION_RETIREMENT
            .clear_creation_admission(self.pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        clear_creation_admission_cohort_binding_infallible(self.pid);
        self.active = false;
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for ProductionExecutionCreationAdmissionRetirementV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if EXECUTION_RETIREMENT
            .transition_creation_admission(
                self.pid,
                EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
                self.previous_phase,
            )
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        self.active = false;
    }
}

pub(crate) fn reserve_creation_admission(
    pid: u32,
) -> Result<ProductionExecutionCreationAdmissionReservationV1, ExecutionRetirementErrorV1> {
    let index = crate::proc::pid_index(pid);
    if index >= EXECUTION_SLOT_COUNT
        || execution_pair_resident_member_nonce_exact_v1(pid).is_some_and(|nonce| nonce != 0)
        || CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) != 0
        || CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    EXECUTION_RETIREMENT
        .reserve_creation_admission(pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)?;
    Ok(ProductionExecutionCreationAdmissionReservationV1 { pid, active: true })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProductionExecutionCreationAdmissionCohortPhaseV1 {
    ClaimedClosed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Move-only creation-admission owner for one common execution-generation
/// cohort. The admitting phase is installed pre-CAS but all introductions are
/// rejected until the exact current selector record becomes observable.
#[must_use = "cohort creation admission must be retained, rolled back, or retired"]
pub(crate) struct ProductionExecutionCreationAdmissionCohortCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    reservation: Option<ProductionExecutionCreationAdmissionReservationV1>,
    // Phase installed while hidden. Runnable publication can advance the
    // actual mirror later without taking this retained runtime owner.
    admitted_phase: u8,
    phase: ProductionExecutionCreationAdmissionCohortPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

fn creation_admission_frontier_is_current_exact_with(
    pid: u32,
    root: u64,
    root_generation: u64,
    cohort_is_current_exact: impl FnOnce(u32, u64, u64) -> bool,
) -> bool {
    if root == 0 {
        return root_generation == 0;
    }
    root_generation != 0 && cohort_is_current_exact(pid, root, root_generation)
}

fn creation_admission_cohort_is_current_exact(pid: u32) -> bool {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= EXECUTION_SLOT_COUNT {
        return false;
    }
    creation_admission_frontier_is_current_exact_with(
        pid,
        CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire),
        CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        |full_pid, root, root_generation| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(full_pid)
                .is_some_and(|admission| {
                    let identity = admission.identity();
                    identity.full_pid() == full_pid
                        && identity.root() == root
                        && identity.root_generation() == root_generation
                        && identity.cap_table_owner_generation() == u64::from(full_pid)
                })
        },
    )
}

fn clear_creation_admission_cohort_binding_infallible(pid: u32) {
    let index = crate::proc::pid_index(pid);
    if index >= EXECUTION_SLOT_COUNT {
        execution_creation_admission_fail_stop();
    }
    let root = CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire);
    let root_generation = CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire);
    if root == 0 {
        if root_generation != 0 {
            execution_creation_admission_fail_stop();
        }
        return;
    }
    if root_generation == 0
        || CREATION_ADMISSION_COHORT_ROOT[index]
            .compare_exchange(root, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        execution_creation_admission_fail_stop();
    }
    CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
}

#[cfg(kagiroi_linux_personality_active)]
/// Reversible transfer of this PID's payload and exact cohort tags. The writer
/// remains held after the owner-local post-CAS move until this wrapper drops.
#[cfg(target_arch = "aarch64")]
#[must_use = "resolve the old owner and retain the writer through new resident install"]
pub(crate) struct PreparedCreationAdmissionImageReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<ProductionExecutionCreationAdmissionCohortCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    writer: Option<
        super::creation_admission_phase::CreationAdmissionPhaseTransitionV1<
            'static,
            EXECUTION_SLOT_COUNT,
        >,
    >,
    materialized: bool,
    committed: bool,
    observation: super::execution_retirement_core::CreationAdmissionQuiescenceObservationV1,
}

#[cfg(kagiroi_linux_personality_active)]
fn creation_cas_observation(
    value: super::execution_retirement_core::CreationAdmissionCasObservationV1,
) -> abi::image_replacement_observer::CreationCasObservationV3 {
    abi::image_replacement_observer::CreationCasObservationV3 {
        expected: value.expected,
        desired: value.desired,
        observed: value.observed,
    }
}

#[cfg(kagiroi_linux_personality_active)]
fn creation_phase_rejection(
    rejected: super::execution_retirement_core::CreationAdmissionTransitionRejectionV1,
) -> CreationRejectionV3 {
    use super::execution_retirement_core::CreationAdmissionTransitionRejectionV1 as R;
    use CreationRejectionKindV3 as K;
    use abi::image_replacement_observer::CreationCoreErrorV3 as E;
    match rejected {
        R::InvalidPid | R::SlotOutOfRange => CreationRejectionV3 {
            core_error: Some(if rejected == R::InvalidPid {
                E::InvalidPid
            } else {
                E::SlotOutOfRange
            }),
            ..CreationRejectionV3::before_phase(K::PhaseInput)
        },
        R::InitialCompareExchange(cas) => CreationRejectionV3 {
            core_error: Some(E::AdmissionMismatch),
            acquisition: Some(creation_cas_observation(cas)),
            ..CreationRejectionV3::before_phase(K::PhaseCompareExchange)
        },
        R::IntroductionsActive {
            acquisition,
            active_count,
            restoration,
        }
        | R::RestoreCompareExchange {
            acquisition,
            active_count,
            restoration,
        } => {
            let restore_failed = matches!(rejected, R::RestoreCompareExchange { .. });
            CreationRejectionV3 {
                kind: if restore_failed {
                    K::RestoreCompareExchange
                } else {
                    K::ActiveIntroductions
                },
                core_error: Some(if restore_failed {
                    E::AdmissionMismatch
                } else {
                    E::IntroductionsActive
                }),
                acquisition: Some(creation_cas_observation(acquisition)),
                active_count: Some(active_count),
                restoration: Some(creation_cas_observation(restoration)),
            }
        }
    }
}

#[cfg(kagiroi_linux_personality_active)]
fn creation_rejection_after_phase(
    kind: CreationRejectionKindV3,
    observation: super::execution_retirement_core::CreationAdmissionQuiescenceObservationV1,
) -> CreationRejectionV3 {
    CreationRejectionV3 {
        acquisition: Some(creation_cas_observation(observation.acquisition)),
        active_count: Some(observation.active_count),
        ..CreationRejectionV3::before_phase(kind)
    }
}

#[cfg(kagiroi_linux_personality_active)]
impl PreparedCreationAdmissionImageReplacementV1 {
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    fn writer_retains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = crate::proc::pid_index(identity.full_pid());
        self.writer
            .as_ref()
            .is_some_and(|writer| writer.matches_image_replacement_close_exact(identity.full_pid()))
            && EXECUTION_RETIREMENT.creation_admission_snapshot(identity.full_pid())
                == Ok((
                    identity.full_pid(),
                    EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
                ))
            && CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) == root_tag
            && CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                == generation_tag
    }

    fn set_root_tuple_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = crate::proc::pid_index(identity.full_pid());
        CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].store(generation_tag, Ordering::Release);
        CREATION_ADMISSION_COHORT_ROOT[index].store(root_tag, Ordering::Release);
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| execution_creation_admission_fail_stop())
            .identity;
        if self.committed || self.materialized || !self.writer_retains_exact(old) {
            execution_creation_admission_fail_stop();
        }
        self.set_root_tuple_infallible(self.successor);
        self.materialized = true;
    }

    /// Only local ownership moves here: no atomics, allocation, admission or
    /// global revalidation follows the common selector CAS.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> ProductionExecutionCreationAdmissionCohortCustodyV1 {
        if self.committed || !self.materialized {
            execution_creation_admission_fail_stop();
        }
        let mut owner = self
            .old
            .take()
            .unwrap_or_else(|| execution_creation_admission_fail_stop());
        owner.identity = self.successor;
        owner.admitted_phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        owner.phase = ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(
        mut self,
    ) -> ProductionExecutionCreationAdmissionCohortCustodyV1 {
        self.rollback_owner_before_selector()
    }

    /// Return old custody while retaining this exact writer until the old
    /// resident and all rollback resources are installed. Drop releases it.
    pub(crate) fn rollback_owner_before_selector(
        &mut self,
    ) -> ProductionExecutionCreationAdmissionCohortCustodyV1 {
        if self.committed {
            execution_creation_admission_fail_stop();
        }
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| execution_creation_admission_fail_stop())
            .identity;
        let observed = if self.materialized {
            self.successor
        } else {
            old
        };
        if !self.writer_retains_exact(observed) {
            execution_creation_admission_fail_stop();
        }
        if self.materialized {
            self.set_root_tuple_infallible(old);
        }
        let owner = self
            .old
            .take()
            .unwrap_or_else(|| execution_creation_admission_fail_stop());
        self.committed = true;
        self.successor = old;
        self.materialized = false;
        owner
    }
}

#[cfg(kagiroi_linux_personality_active)]
impl Drop for PreparedCreationAdmissionImageReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            // Never discard a live old owner or reopen a partially moved PID.
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            execution_creation_admission_fail_stop();
        }
        if self.writer.is_some() && !self.writer_retains_exact(self.successor) {
            execution_creation_admission_fail_stop();
        }
        drop(self.writer.take());
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) enum CreationImagePrepareError {
    Phase(super::execution_retirement_core::CreationAdmissionTransitionRejectionV1),
    Rejected(CreationRejectionV3),
}

#[cfg(kagiroi_linux_personality_active)]
impl CreationImagePrepareError {
    pub(crate) fn active_introductions_restored(&self) -> bool {
        matches!(self, Self::Phase(rejected) if rejected.active_introductions_restored())
    }

    pub(crate) fn observation(self) -> CreationRejectionV3 {
        match self {
            Self::Phase(rejected) => creation_phase_rejection(rejected),
            Self::Rejected(detail) => detail,
        }
    }
}

impl ProductionExecutionCreationAdmissionCohortCustodyV1 {
    #[cfg(kagiroi_linux_personality_active)]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember,
            reservation: None,
            admitted_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(kagiroi_linux_personality_active)]
    /// The binding is comparison evidence; this actual old owner and its
    /// domain writer supply mutation custody. No scalar tuple grants it.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
    ) -> Result<PreparedCreationAdmissionImageReplacementV1, (Self, CreationImagePrepareError)>
    {
        let identities = (binding.is_shared()
            == (self.phase == ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::SelectorBefore,
                )),
            ));
        };
        let prepared = self.prepare_image_replacement_bound(old, successor)?;
        if binding.identities_exact() != Some((old, successor)) {
            let detail = creation_rejection_after_phase(
                CreationRejectionKindV3::SelectorAfter,
                prepared.observation,
            );
            return Err((
                prepared.rollback_before_selector(),
                CreationImagePrepareError::Rejected(detail),
            ));
        }
        Ok(prepared)
    }

    // The same production backend is tested without minting a selector binding.
    #[cfg(kagiroi_linux_personality_active)]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<PreparedCreationAdmissionImageReplacementV1, (Self, CreationImagePrepareError)>
    {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember,
        );

        if !self.armed {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::OwnerUnarmed,
                )),
            ));
        }
        if !matches!(
            self.phase,
            ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained
                | ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember
        ) {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::OwnerState,
                )),
            ));
        }
        if self.identity != old {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::OwnerIdentity,
                )),
            ));
        }
        if old.full_pid() != successor.full_pid()
            || old.root() == successor.root()
            || old.cap_table_owner_generation() != successor.cap_table_owner_generation()
        {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::SuccessorIdentity,
                )),
            ));
        }
        let index = crate::proc::pid_index(old.full_pid());
        if index >= EXECUTION_SLOT_COUNT {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::Slot,
                )),
            ));
        }
        if self.reservation.is_some() {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::PendingReservation,
                )),
            ));
        }
        if CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) != tags.at(old).0 {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::RootBinding,
                )),
            ));
        }
        if CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
            != tags.at(old).1
        {
            return Err((
                self,
                CreationImagePrepareError::Rejected(CreationRejectionV3::before_phase(
                    CreationRejectionKindV3::RootGenerationBinding,
                )),
            ));
        }
        // The retained phase is publication history, not the current mirror.
        // Acquire the actual COMMITTED phase and drain all introductions;
        // the non-Copy guard retains that exact phase until writer release.
        let (writer, observation) =
            match super::creation_admission_phase::close_committed_image_replacement_phase_v1(
                &EXECUTION_RETIREMENT,
                old.full_pid(),
            ) {
                Ok(writer) => writer,
                Err(rejected) => return Err((self, CreationImagePrepareError::Phase(rejected))),
            };
        let prepared = PreparedCreationAdmissionImageReplacementV1 {
            tags,
            old: Some(self),
            successor,
            writer: Some(writer),
            materialized: false,
            committed: false,
            observation,
        };
        if !prepared.writer_retains_exact(old) {
            let mut prepared = prepared;
            prepared.committed = true;
            let old = prepared.old.take().unwrap();
            drop(prepared.writer.take());
            return Err((
                old,
                CreationImagePrepareError::Rejected(creation_rejection_after_phase(
                    CreationRejectionKindV3::WriterRevalidation,
                    observation,
                )),
            ));
        }
        Ok(prepared)
    }

    #[allow(
        dead_code,
        reason = "Phase 5 retains exact creation-admission identity evidence; the Phase 6 lifecycle origin is not connected"
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    /// Read-only exact phase observation for a retained cohort owner.
    ///
    /// Pair materializers use this after publishing both raw admissions under
    /// their separate, still-closed pair gate.  It grants no transition or
    /// execution authority and deliberately does not require the common
    /// selector to be current while the owner is still hidden.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn retained_admitted_phase_exact(&self, expected_phase: u8) -> bool {
        self.armed
            && expected_phase != 0
            && expected_phase != EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1
            && !is_private_run_admission_phase_v1(expected_phase)
            && matches!(
                self.phase,
                ProductionExecutionCreationAdmissionCohortPhaseV1::HiddenResident
                    | ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained
            )
            && self.admitted_phase == expected_phase
            && EXECUTION_RETIREMENT
                .creation_admission_snapshot(self.identity.full_pid())
                .is_ok_and(|(pid, phase)| {
                    pid == self.identity.full_pid() && phase == expected_phase
                })
    }

    /// Performs the admitting-phase transition before the selector CAS.
    pub(crate) fn finish_hidden_staging_infallible(mut self, admitted_phase: u8) -> Self {
        if !self.armed
            || self.phase != ProductionExecutionCreationAdmissionCohortPhaseV1::ClaimedClosed
            || admitted_phase == 0
            || admitted_phase == EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1
            || is_private_run_admission_phase_v1(admitted_phase)
        {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        self.reservation
            .take()
            .unwrap_or_else(|| execution_creation_admission_fail_stop())
            .publish_infallible(admitted_phase);
        self.admitted_phase = admitted_phase;
        self.phase = ProductionExecutionCreationAdmissionCohortPhaseV1::HiddenResident;
        self
    }

    /// Post-selector-CAS ownership transition only.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if self.phase != ProductionExecutionCreationAdmissionCohortPhaseV1::HiddenResident
            || !creation_admission_cohort_is_current_exact(self.identity.full_pid())
            || !EXECUTION_RETIREMENT
                .creation_admission_snapshot(self.identity.full_pid())
                .is_ok_and(|(pid, phase)| {
                    pid == self.identity.full_pid() && phase == self.admitted_phase
                })
        {
            execution_creation_admission_fail_stop();
        }
        self.phase = ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained;
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = crate::proc::pid_index(self.identity.full_pid());
        if !self.armed
            || self.phase != ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained
            || !EXECUTION_RETIREMENT
                .creation_admission_snapshot(self.identity.full_pid())
                .is_ok_and(|(pid, phase)| pid == 0 && phase == 0)
            || CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) != 0
            || CREATION_ADMISSION_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            core::mem::forget(self);
            execution_creation_admission_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed
            || self.phase == ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember
        {
            return;
        }
        let pid = self.identity.full_pid();
        if self.phase == ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    pid,
                    self.identity.root(),
                )
                .is_some()
        {
            self.armed = false;
            execution_creation_admission_fail_stop();
        }
        match self.phase {
            ProductionExecutionCreationAdmissionCohortPhaseV1::ClaimedClosed => {
                drop(self.reservation.take());
            }
            ProductionExecutionCreationAdmissionCohortPhaseV1::HiddenResident => {
                if EXECUTION_RETIREMENT
                    .transition_creation_admission_if_quiescent(
                        pid,
                        self.admitted_phase,
                        EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
                    )
                    .is_err()
                    || EXECUTION_RETIREMENT
                        .clear_creation_admission(pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
                        .is_err()
                {
                    self.armed = false;
                    execution_creation_admission_fail_stop();
                }
            }
            ProductionExecutionCreationAdmissionCohortPhaseV1::VisibleRetained
            | ProductionExecutionCreationAdmissionCohortPhaseV1::SharedMember => unreachable!(),
        }
        clear_creation_admission_cohort_binding_infallible(pid);
        self.armed = false;
    }
}

impl Drop for ProductionExecutionCreationAdmissionCohortCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

pub(crate) fn bind_cohort_creation_admission_exact(
    reservation: ProductionExecutionCreationAdmissionReservationV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Result<
    ProductionExecutionCreationAdmissionCohortCustodyV1,
    ProductionExecutionCreationAdmissionReservationV1,
> {
    let index = crate::proc::pid_index(identity.full_pid());
    if reservation.pid != identity.full_pid()
        || !reservation.active
        || index >= EXECUTION_SLOT_COUNT
        || CREATION_ADMISSION_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                0,
                identity.root_generation(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return Err(reservation);
    }
    if CREATION_ADMISSION_COHORT_ROOT[index]
        .compare_exchange(0, identity.root(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if CREATION_ADMISSION_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            execution_creation_admission_fail_stop();
        }
        return Err(reservation);
    }
    Ok(ProductionExecutionCreationAdmissionCohortCustodyV1 {
        identity,
        reservation: Some(reservation),
        admitted_phase: 0,
        phase: ProductionExecutionCreationAdmissionCohortPhaseV1::ClaimedClosed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn transition_creation_phase(
    pid: u32,
    previous_phase: u8,
    next_phase: u8,
) -> Result<ProductionExecutionCreationPhaseTransitionV1, ExecutionRetirementErrorV1> {
    if is_private_run_admission_phase_v1(previous_phase)
        || is_private_run_admission_phase_v1(next_phase)
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    ProductionExecutionCreationPhaseTransitionV1::transition(
        &EXECUTION_RETIREMENT,
        pid,
        previous_phase,
        next_phase,
    )
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn close_committed_creation_phase(
    pid: u32,
    committed_phase: u8,
    closed_phase: u8,
) -> Result<ProductionExecutionCreationPhaseTransitionV1, ExecutionRetirementErrorV1> {
    if is_private_run_admission_phase_v1(committed_phase)
        || is_private_run_admission_phase_v1(closed_phase)
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    ProductionExecutionCreationPhaseTransitionV1::close(
        &EXECUTION_RETIREMENT,
        pid,
        committed_phase,
        closed_phase,
    )
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn begin_delivered_bootstrap_prepared_phase_v1(
    pid: u32,
) -> Result<ProductionExecutionCreationPhaseTransitionV1, ExecutionRetirementErrorV1> {
    if !creation_admission_cohort_is_current_exact(pid) {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    let transition = super::creation_admission_phase::begin_delivered_bootstrap_prepared_phase_v1(
        &EXECUTION_RETIREMENT,
        pid,
    )?;
    if !creation_admission_cohort_is_current_exact(pid) {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    Ok(transition)
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn close_delivered_bootstrap_prepared_phase_v1(
    pid: u32,
    destination: PreparedBootstrapCloseV1,
) -> Result<ProductionExecutionCreationPhaseTransitionV1, ExecutionRetirementErrorV1> {
    super::creation_admission_phase::close_delivered_bootstrap_prepared_phase_v1(
        &EXECUTION_RETIREMENT,
        pid,
        destination,
    )
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn delivered_bootstrap_prepared_phase_is_exact_v1(pid: u32) -> bool {
    creation_admission_cohort_is_current_exact(pid)
        && super::creation_admission_phase::delivered_bootstrap_prepared_phase_is_exact_v1(
            &EXECUTION_RETIREMENT,
            pid,
        )
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn reserve_creation_admission_retirement(
    pid: u32,
    previous_phase: u8,
) -> Result<ProductionExecutionCreationAdmissionRetirementV1, ExecutionRetirementErrorV1> {
    if is_private_run_admission_phase_v1(previous_phase) {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    EXECUTION_RETIREMENT.transition_creation_admission_if_quiescent(
        pid,
        previous_phase,
        EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
    )?;
    Ok(ProductionExecutionCreationAdmissionRetirementV1 {
        pid,
        previous_phase,
        active: true,
    })
}

/// Runtime kill/group-exit already owns an exact release address writer.
/// Only a dynamic EndpointBound can have mirror253 under that identity;
/// generic retirement keeps rejecting private253/254 and native Bootstrap.
#[cfg(target_arch = "aarch64")]
pub(crate) fn reserve_runtime_creation_admission_retirement(
    pid: u32,
    root: u64,
    proc_phase: u8,
    address: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
) -> Result<ProductionExecutionCreationAdmissionRetirementV1, ExecutionRetirementErrorV1> {
    if !address.is_release_writer_bound_exact(pid, root) {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    if EXECUTION_RETIREMENT.creation_admission_snapshot(pid)
        != Ok((pid, EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1))
    {
        return reserve_creation_admission_retirement(pid, proc_phase);
    }
    let index = crate::proc::pid_index(pid);
    if !abi::proc::is_dynamic_pid_v1(pid)
        || proc_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED
        || CREATION_ADMISSION_COHORT_ROOT.get(index).is_none_or(|v| v.load(Ordering::Acquire) != root)
        || CREATION_ADMISSION_COHORT_ROOT_GENERATION.get(index).is_none_or(|v| v.load(Ordering::Acquire) == 0)
        // This reads the coherent immutable current selector/admission
        // record, comparing its fullPID/root/root-generation. It acquires
        // no address pin while the caller retains the release writer.
        || !creation_admission_cohort_is_current_exact(pid)
    {
        return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
    }
    super::creation_admission_phase::close_endpoint_initial_queue_pending_phase_v1(
        &EXECUTION_RETIREMENT,
        pid,
    )?
    .commit();
    Ok(ProductionExecutionCreationAdmissionRetirementV1 {
        pid,
        previous_phase: EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1,
        active: true,
    })
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn creation_admission_matches_exact(pid: u32, expected_phase: u8) -> bool {
    creation_admission_cohort_is_current_exact(pid)
        && EXECUTION_RETIREMENT
            .creation_admission_snapshot(pid)
            .is_ok_and(|(observed_pid, observed_phase)| {
                observed_pid == pid && observed_phase == expected_phase
            })
}

/// The only EndpointBound execution-opening suffix. The caller still holds
/// actual queue/selection/PID and the Core publication claim, plus outer
/// ENV_ROOT/address custody. This takes a non-Copy post-publication borrow,
/// not a caller-supplied PID/phase or a copied admitted projection.
#[cfg(target_arch = "aarch64")]
pub(crate) fn open_endpoint_initial_queue_admission_infallible(
    completed: super::execution_lifecycle::InitialPublicationPublishedBorrowV1<'_>,
) {
    let identity = completed.projection();
    if !creation_admission_matches_exact(
        identity.target_pid,
        EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1,
    ) || super::creation_admission_phase::open_endpoint_initial_queue_phase_v1(
        &EXECUTION_RETIREMENT,
        identity.target_pid,
    )
    .is_err()
    {
        execution_creation_admission_fail_stop();
    }
}

/// Exact post-teardown observation used before a quarantined creation frees
/// its finite PID slot. A different PID generation in the same slot is not
/// considered clear.
#[cfg(target_arch = "aarch64")]
pub(crate) fn creation_admission_is_cleared_exact(pid: u32) -> bool {
    EXECUTION_RETIREMENT
        .creation_admission_snapshot(pid)
        .is_ok_and(|(observed_pid, observed_phase)| observed_pid == 0 && observed_phase == 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductionExecutionRetirementErrorV1 {
    Core(ExecutionRetirementErrorV1),
    Ack(ExecutionCoreAckErrorV2),
    InvalidCaller,
    ActiveIntroductionsPending,
    AdapterStateConflict,
    UnsupportedArchitecture,
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86_64 never returns the resources of an ended process"
    )
)]
pub struct ProductionExecutionSetRetirementReservationV1<const CAPACITY: usize> {
    inner: Option<ExecutionSetRetirementReservationV1<'static, EXECUTION_SLOT_COUNT, CAPACITY>>,
    caller_core: usize,
    caller_pid: u32,
    adapter_active: bool,
}

#[cfg(kagiroi_linux_personality_active)]
static LINUX_TERMINAL_COMPLETION_LIFECYCLE_GUARD: crate::sync::Mutex<()> =
    crate::sync::Mutex::new(());

#[cfg(kagiroi_linux_personality_active)]
/// Serializes LinuxCompat endpoint binding and transport replacement.
#[cfg(target_arch = "aarch64")]
pub(crate) struct ProductionLinuxTerminalCompletionLifecycleGuardV1 {
    _guard: crate::sync::MutexGuard<'static, ()>,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

#[cfg(kagiroi_linux_personality_active)]
/// Report contention without spinning if another caller holds the binding lock.
#[cfg(target_arch = "aarch64")]
pub(crate) fn try_lock_linux_terminal_completion_lifecycle()
-> Option<ProductionLinuxTerminalCompletionLifecycleGuardV1> {
    LINUX_TERMINAL_COMPLETION_LIFECYCLE_GUARD
        .try_lock()
        .map(|guard| ProductionLinuxTerminalCompletionLifecycleGuardV1 {
            _guard: guard,
            _not_send_sync: core::marker::PhantomData,
        })
}

impl<const CAPACITY: usize> ProductionExecutionSetRetirementReservationV1<CAPACITY> {
    pub const fn epoch(&self) -> u32 {
        match &self.inner {
            Some(inner) => inner.epoch(),
            None => 0,
        }
    }

    pub fn drain_status(
        &self,
    ) -> Result<ExecutionSetRetirementDrainV1, ExecutionRetirementErrorV1> {
        self.inner().drain_status(self.epoch())
    }

    #[cfg(target_arch = "aarch64")]
    pub fn remote_quiescence_status(
        &self,
    ) -> Result<ExecutionRemoteQuiescenceV2, ProductionExecutionRetirementErrorV1> {
        if current_core_id() != self.caller_core
            || crate::proc::current_pid_for_core(self.caller_core) != Some(self.caller_pid)
        {
            return Err(ProductionExecutionRetirementErrorV1::InvalidCaller);
        }
        EXECUTION_CORE_ACKS
            .status(self.epoch(), current_topology_identity(), self.caller_core)
            .map_err(ProductionExecutionRetirementErrorV1::Ack)
    }

    pub fn abort(&mut self) -> Result<(), ProductionExecutionRetirementErrorV1> {
        self.clear_adapter_state()?;
        let epoch = self.epoch();
        if let Err(error) = self.inner_mut().abort(epoch) {
            if let Some(inner) = self.inner.take() {
                core::mem::forget(inner);
            }
            return Err(ProductionExecutionRetirementErrorV1::Core(error));
        }
        Ok(())
    }

    fn clear_adapter_state(&mut self) -> Result<(), ProductionExecutionRetirementErrorV1> {
        if !self.adapter_active {
            return Ok(());
        }
        let epoch = self.epoch();
        EXECUTION_CORE_ACKS
            .clear(epoch)
            .map_err(ProductionExecutionRetirementErrorV1::Ack)?;
        PUBLISHED_EPOCH
            .compare_exchange(epoch, 0, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| ProductionExecutionRetirementErrorV1::AdapterStateConflict)?;
        self.adapter_active = false;
        Ok(())
    }

    fn inner(
        &self,
    ) -> &ExecutionSetRetirementReservationV1<'static, EXECUTION_SLOT_COUNT, CAPACITY> {
        self.inner
            .as_ref()
            .expect("execution retirement reservation invariant")
    }

    fn inner_mut(
        &mut self,
    ) -> &mut ExecutionSetRetirementReservationV1<'static, EXECUTION_SLOT_COUNT, CAPACITY> {
        self.inner
            .as_mut()
            .expect("execution retirement reservation invariant")
    }
}

impl<const CAPACITY: usize> Drop for ProductionExecutionSetRetirementReservationV1<CAPACITY> {
    fn drop(&mut self) {
        if self.clear_adapter_state().is_err() {
            if let Some(inner) = self.inner.take() {
                core::mem::forget(inner);
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn aarch_current_record_or_legacy_introduction_gate_exact_v1(
    current_record_gate: Option<bool>,
    cohort_bound: bool,
    member_nonce: Option<u64>,
) -> bool {
    match current_record_gate {
        Some(allows) => allows,
        None => !cohort_bound && matches!(member_nonce, Some(0)),
    }
}

/// Begins one operation that may publish `pid` into an execution path.
///
/// The returned guard must remain alive until the operation either abandons
/// the target or completes its final execution publication.
pub fn begin_introduction(
    pid: u32,
) -> Result<ProductionExecutionIntroductionGuardV1, ExecutionRetirementErrorV1> {
    if !creation_admission_cohort_is_current_exact(pid) {
        return Err(ExecutionRetirementErrorV1::CreationPhaseNotCommitted {
            observed_phase: EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        });
    }
    let introduction = EXECUTION_RETIREMENT
        .begin_introduction_for_creation_phase(pid, abi::proc::ENV_CREATION_PHASE_COMMITTED)?;
    if !creation_admission_cohort_is_current_exact(pid) {
        drop(introduction);
        return Err(ExecutionRetirementErrorV1::CreationPhaseNotCommitted {
            observed_phase: EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        });
    }
    if !current_generation_allows_introduction_exact(pid) {
        drop(introduction);
        return Err(ExecutionRetirementErrorV1::CreationPhaseNotCommitted {
            observed_phase: EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        });
    }
    Ok(introduction)
}

fn current_generation_allows_introduction_exact(pid: u32) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        let current_record = crate::proc::unpublished_generation::
            current_execution_generation_record_observation_for_pid_exact(pid);
        let current_record_gate = current_record.map(|record| {
            crate::proc::aarch_initial_generation_pair_execution_gate_allows_exact_v1(pid, record)
        });
        let index = crate::proc::pid_index(pid);
        let cohort_bound = CREATION_ADMISSION_COHORT_ROOT[index].load(Ordering::Acquire) != 0;
        aarch_current_record_or_legacy_introduction_gate_exact_v1(
            current_record_gate,
            cohort_bound,
            execution_pair_resident_member_nonce_exact_v1(pid),
        )
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = pid;
        true
    }
}

/// Resource mutation keeps the same retirement/current-generation custody but
/// cannot be used as execution publication custody. Pending creation remains
/// closed to every existing begin_introduction consumer.
pub(crate) fn begin_resource_mutation(
    pid: u32,
) -> Result<ProductionExecutionMutationGuardV1, ExecutionRetirementErrorV1> {
    if !creation_admission_cohort_is_current_exact(pid) {
        return Err(ExecutionRetirementErrorV1::CreationPhaseNotCommitted {
            observed_phase: EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        });
    }
    let mutation = EXECUTION_RETIREMENT.begin_mutation_for_creation_phases(
        pid,
        abi::proc::ENV_CREATION_PHASE_COMMITTED,
        EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1,
    )?;
    if !creation_admission_cohort_is_current_exact(pid)
        || !current_generation_allows_introduction_exact(pid)
    {
        drop(mutation);
        return Err(ExecutionRetirementErrorV1::CreationPhaseNotCommitted {
            observed_phase: EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1,
        });
    }
    Ok(mutation)
}

/// Validate that an introduction still names the already-current PID and its
/// installed hardware root. This API never publishes a current PID.
#[cfg(target_arch = "aarch64")]
pub fn validate_same_current_introduction_infallible(
    guard: &ProductionExecutionIntroductionGuardV1,
) {
    crate::proc::validate_same_current_introduction_infallible(guard);
}

/// Closes execution admission for an exact, canonical PID set.
///
/// The caller owns lifecycle policy and must retain the reservation through
/// active-operation drain, remote-core quiescence, caller parking, and the
/// composed resource terminal. Dropping it aborts only the admission fence.
#[cfg(target_arch = "aarch64")]
pub fn reserve<const CAPACITY: usize>(
    members: ExactPidSetV1<CAPACITY>,
    retiring_address: RetiringAddressIdentityV2,
) -> Result<
    ProductionExecutionSetRetirementReservationV1<CAPACITY>,
    ProductionExecutionRetirementErrorV1,
> {
    reserve_owned_set(members, retiring_address, None)
}

#[cfg(kagiroi_linux_personality_active)]
/// Park every executor of the selected clone child at a real safe point.
/// A remote owner receives neither a caller-park permit nor a reusable
/// execution-set grant. Its closure runs only after all introductions drain.
#[cfg(target_arch = "aarch64")]
pub(crate) fn with_quiescent_clone_peer<T>(
    peer: &crate::proc::ClonePeerRetirementV1,
    release: impl FnOnce() -> T,
) -> Result<T, ProductionExecutionRetirementErrorV1> {
    let address = peer
        .current_address()
        .ok_or(ProductionExecutionRetirementErrorV1::InvalidCaller)?;
    let set = ExactPidSetV1::<1>::from_sorted(&[peer.pid()])
        .map_err(|_| ProductionExecutionRetirementErrorV1::InvalidCaller)?;
    let mut guard = reserve_owned_set(set, address, Some(peer))?;
    while !matches!(
        guard
            .drain_status()
            .map_err(ProductionExecutionRetirementErrorV1::Core)?,
        ExecutionSetRetirementDrainV1::Ready
    ) || !matches!(
        guard.remote_quiescence_status()?,
        ExecutionRemoteQuiescenceV2::Ready
    ) {
        crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return();
    }
    if peer.current_address() != Some(address) {
        guard.abort()?;
        return Err(ProductionExecutionRetirementErrorV1::InvalidCaller);
    }
    let result = release();
    if guard.abort().is_err() {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    Ok(result)
}

#[cfg(target_arch = "aarch64")]
fn reserve_owned_set<const CAPACITY: usize>(
    members: ExactPidSetV1<CAPACITY>,
    retiring_address: RetiringAddressIdentityV2,
    peer: Option<&crate::proc::ClonePeerRetirementV1>,
) -> Result<
    ProductionExecutionSetRetirementReservationV1<CAPACITY>,
    ProductionExecutionRetirementErrorV1,
> {
    let caller_core = current_core_id();
    let caller_pid = crate::proc::current_pid_for_core(caller_core)
        .ok_or(ProductionExecutionRetirementErrorV1::InvalidCaller)?;
    let topology = current_topology_identity();
    let online = topology.online_core_mask;
    if caller_pid == 0
        || caller_core >= EXECUTION_CORE_COUNT
        || caller_core >= 64
        || online & (1u64 << caller_core) == 0
        || match peer {
            None => !members.contains(caller_pid),
            Some(peer) => {
                caller_pid == peer.pid()
                    || members.as_slice() != [peer.pid()]
                    || peer.current_address() != Some(retiring_address)
                    || crate::arch::aarch64::paging::ttbr_base(unsafe {
                        crate::arch::aarch64::paging::read_ttbr0()
                    }) == retiring_address.root_phys
            }
        }
        || crate::proc::current_pid_for_core(caller_core) != Some(caller_pid)
    {
        return Err(ProductionExecutionRetirementErrorV1::InvalidCaller);
    }
    let inner = EXECUTION_RETIREMENT
        .reserve(members)
        .map_err(ProductionExecutionRetirementErrorV1::Core)?;
    let epoch = inner.epoch();
    if let Err(error) = EXECUTION_CORE_ACKS.begin(epoch, topology, retiring_address, &members) {
        return Err(ProductionExecutionRetirementErrorV1::Ack(error));
    }
    if PUBLISHED_EPOCH
        .compare_exchange(0, epoch, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        let _ = EXECUTION_CORE_ACKS.clear(epoch);
        return Err(ProductionExecutionRetirementErrorV1::AdapterStateConflict);
    }
    // Every other online core must reach a quiescent safe point; the kick
    // only makes it take one now instead of at its next timer tick.
    crate::arch::aarch64::raise_execution_kick(online & !(1u64 << caller_core));
    Ok(ProductionExecutionSetRetirementReservationV1 {
        inner: Some(inner),
        caller_core,
        caller_pid,
        adapter_active: true,
    })
}

/// Whether any retirement epoch is published. One atomic load.
#[cfg(target_arch = "aarch64")]
pub fn retirement_epoch_published() -> bool {
    PUBLISHED_EPOCH.load(Ordering::SeqCst) != 0
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn retirement_epoch_active(epoch: u32) -> bool {
    EXECUTION_RETIREMENT.retains_epoch(epoch)
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn slot_available_for_registration(index: usize) -> bool {
    EXECUTION_RETIREMENT.slot_available_for_registration(index)
}

/// Whether `pid` is an exact member of the published retirement epoch: its
/// execution binding is revoked and no core may return it to EL0. One atomic
/// load when no epoch is published. Observation only, never authority.
#[cfg(target_arch = "aarch64")]
pub fn published_retirement_member_exact(pid: u32) -> bool {
    let epoch = PUBLISHED_EPOCH.load(Ordering::SeqCst);
    epoch != 0 && EXECUTION_CORE_ACKS.member_of_open_epoch(epoch, pid)
}

/// Records one EL0-return safe point for the current core.
///
/// A core still executing an exact fenced member is rejected. It must first
/// transition to a non-member executor (or the architecture-specific parked
/// state) before it can contribute to `RemoteCoresQuiesced`.
#[cfg(target_arch = "aarch64")]
pub fn record_current_core_quiescence()
-> Result<Option<ExecutionCoreAckOutcomeV2>, ExecutionCoreAckErrorV2> {
    let epoch = PUBLISHED_EPOCH.load(Ordering::SeqCst);
    if epoch == 0 {
        return Ok(None);
    }
    let core = current_core_id();
    EXECUTION_CORE_ACKS
        .record(current_core_observation(epoch, core)?)
        .map(Some)
}

#[cfg(target_arch = "aarch64")]
fn current_topology_identity() -> TopologyIdentityV2 {
    let snapshot = crate::sched::arch::online_cpu_topology_snapshot();
    TopologyIdentityV2::new(snapshot.bitmap, snapshot.generation)
}

#[cfg(target_arch = "aarch64")]
fn current_core_observation(
    epoch: u32,
    core: usize,
) -> Result<ExecutionCoreObservationV2, ExecutionCoreAckErrorV2> {
    let pid = crate::proc::current_pid_for_core(core).unwrap_or(0);
    let root_phys = crate::arch::aarch64::paging::ttbr_base(unsafe {
        crate::arch::aarch64::paging::read_ttbr0()
    });
    if pid == 0 {
        let safe_root = crate::arch::aarch64::paging::parked_ttbr0_root_phys()
            .ok_or(ExecutionCoreAckErrorV2::InvalidObservation)?;
        if root_phys != safe_root {
            return Err(ExecutionCoreAckErrorV2::InvalidObservation);
        }
        return Ok(ExecutionCoreObservationV2 {
            epoch,
            core,
            pid: 0,
            root_phys,
            root_generation: 1,
            safe_point_state: ExecutionSafePointStateV2::RemoteCoreParked,
        });
    }
    let (expected_root, root_generation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
            .ok_or(ExecutionCoreAckErrorV2::InvalidObservation)?;
    if expected_root != root_phys || crate::proc::current_pid_for_core(core) != Some(pid) {
        return Err(ExecutionCoreAckErrorV2::InvalidObservation);
    }
    Ok(ExecutionCoreObservationV2 {
        epoch,
        core,
        pid,
        root_phys,
        root_generation,
        safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
    })
}

#[cfg(target_arch = "aarch64")]
fn current_core_id() -> usize {
    crate::arch::aarch64::cpu::current_core_id()
}

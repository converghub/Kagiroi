//! Architecture-neutral custody for one unpublished process generation.
//!
//! This module owns mechanism order and exact identity only. Architecture
//! adapters provide the concrete move-only resource owners and perform the
//! actual mapping, allocator, RES, CapTable, and BootInfo operations.

use crate::cap::sha256_accel::Sha256;
use crate::sync::Mutex;
#[cfg(test)]
use core::sync::atomic::AtomicU8;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::RwLock;

/// Return every unbound child claim while its move-only dependency owners
/// remain alive. Failure returns those owners untouched to the caller's
/// existing fail-stop; it is never permission to drop a parent first.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn rollback_claims_before_dependency_drop_v1<D>(
    dependencies: D,
    rollback_children: impl FnOnce() -> bool,
) -> Result<(), D> {
    if !rollback_children() {
        return Err(dependencies);
    }
    drop(dependencies);
    Ok(())
}

const PAGE_SIZE_V1: u64 = 4096;
const UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1: u8 = 5;
pub(crate) const MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnpublishedGenerationIdentityV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    cap_table_owner_generation: u64,
}

impl UnpublishedGenerationIdentityV1 {
    pub(crate) fn try_new(
        full_pid: u32,
        root: u64,
        root_generation: u64,
        cap_table_owner_generation: u64,
    ) -> Option<Self> {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || root == 0
            || root % PAGE_SIZE_V1 != 0
            || root_generation == 0
            || cap_table_owner_generation != u64::from(full_pid)
        {
            return None;
        }
        Some(Self {
            full_pid,
            root,
            root_generation,
            cap_table_owner_generation,
        })
    }

    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }

    pub(crate) const fn root(self) -> u64 {
        self.root
    }

    pub(crate) const fn root_generation(self) -> u64 {
        self.root_generation
    }

    pub(crate) const fn cap_table_owner_generation(self) -> u64 {
        self.cap_table_owner_generation
    }
}

static EXECUTION_GENERATION_COMMIT_EPOCH_V1: AtomicU64 = AtomicU64::new(1);
static EXECUTION_GENERATION_RUNNABLE_EPOCH_V1: AtomicU64 = AtomicU64::new(1);

fn allocate_nonwrapping_epoch(counter: &AtomicU64) -> Option<u64> {
    let mut observed = counter.load(Ordering::Acquire);
    loop {
        if observed == 0 || observed == u64::MAX {
            return None;
        }
        let next = observed.checked_add(1)?;
        match counter.compare_exchange_weak(observed, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(observed),
            Err(current) => observed = current,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionGenerationAdmissionBindingV1 {
    identity: UnpublishedGenerationIdentityV1,
    bootinfo_seal_digest: [u8; 32],
    endpoint_set_digest: [u8; 32],
    runnable_epoch: u64,
    admission_digest: [u8; 32],
}

impl ExecutionGenerationAdmissionBindingV1 {
    pub(crate) const fn identity(self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) const fn bootinfo_seal_digest(self) -> [u8; 32] {
        self.bootinfo_seal_digest
    }

    pub(crate) const fn endpoint_set_digest(self) -> [u8; 32] {
        self.endpoint_set_digest
    }

    pub(crate) const fn runnable_epoch(self) -> u64 {
        self.runnable_epoch
    }

    pub(crate) const fn admission_digest(self) -> [u8; 32] {
        self.admission_digest
    }

    fn integrity_is_exact(self) -> bool {
        if UnpublishedGenerationIdentityV1::try_new(
            self.identity.full_pid(),
            self.identity.root(),
            self.identity.root_generation(),
            self.identity.cap_table_owner_generation(),
        ) != Some(self.identity)
            || self.bootinfo_seal_digest == [0; 32]
            || self.endpoint_set_digest == [0; 32]
            || self.runnable_epoch == 0
            || self.admission_digest == [0; 32]
        {
            return false;
        }
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.execution-generation-admission.v1");
        hasher.update(self.identity.full_pid().to_le_bytes());
        hasher.update(self.identity.root().to_le_bytes());
        hasher.update(self.identity.root_generation().to_le_bytes());
        hasher.update(self.identity.cap_table_owner_generation().to_le_bytes());
        hasher.update(self.bootinfo_seal_digest);
        hasher.update(self.endpoint_set_digest);
        hasher.update(self.runnable_epoch.to_le_bytes());
        let expected_digest: [u8; 32] = hasher.finalize().into();
        self.admission_digest == expected_digest
    }
}

/// Read-only query implemented by a concrete, retained BootInfo seal owner.
///
/// The common generation mechanism never accepts a caller-supplied seal
/// digest. It derives the admission binding while the concrete owner remains
/// inside the unpublished resource bundle.
pub(crate) trait ExecutionGenerationBootInfoSealCustodyV1 {
    fn bootinfo_seal_digest_exact(
        &self,
        identity: UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]>;
}

mod participant_resource_custody_seal {
    pub(super) trait Sealed {}

    impl<AddressSpaceOwner, ProcMemOwner, AllocatorResOwner, CapTableOwner, BootInfoOwner> Sealed
        for super::UnpublishedGenerationResourceOwnersV1<
            AddressSpaceOwner,
            ProcMemOwner,
            AllocatorResOwner,
            CapTableOwner,
            BootInfoOwner,
        >
    {
    }

    #[cfg(all(target_arch = "x86_64", not(test)))]
    impl<'slot> Sealed for crate::proc::arch::X86InitialGenerationResourceOwnersV1<'slot> {}

    #[cfg(all(target_arch = "x86_64", not(test)))]
    impl Sealed for crate::proc::arch::X86InitialGenerationPairResourceOwnersV1 {}

    #[cfg(all(target_arch = "aarch64", not(test)))]
    #[cfg(kagiroi_linux_personality_active)]
    impl Sealed for crate::proc::arch::AarchInitialGenerationResourceOwnersV1 {}

    #[cfg(all(kagiroi_linux_personality_active, not(test)))]
    impl Sealed for crate::proc::arch::AarchImageReplacementResourcesV1 {}
    #[cfg(all(kagiroi_linux_personality_active, not(test)))]
    impl Sealed for crate::proc::arch::AarchSharedImageResourcesV1 {}

    #[cfg(all(target_arch = "aarch64", not(test)))]
    impl Sealed for crate::proc::arch::AarchInitialGenerationPairResourceOwnersV1 {}
}

/// Ownership-only post-CAS transition for one concrete retained owner.
///
/// Implementations are restricted to fields inside `self` plus read-only
/// revalidation. A global table, atomic, mapping, capability, event, or
/// admission mutation here would create a second visibility frontier.
pub(crate) trait ExecutionGenerationVisibleRetainedOwnerV1<const N: usize> {
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    );
}

/// Sealed common hook for the exact five resource slots. Architectures expose
/// only the named `UnpublishedGenerationResourceOwnersV1` bundle, so the
/// common CAS suffix cannot be extended with an opaque participant callback.
#[allow(private_bounds)]
pub(crate) trait ExecutionGenerationParticipantResourceCustodyV1<const N: usize>:
    participant_resource_custody_seal::Sealed + ExecutionGenerationBootInfoSealCustodyV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    );
}

/// Read-only query implemented by one move-only cohort auxiliary owner.
///
/// Implementations must keep the endpoint extent allocator owner, mapping
/// journals, RES claims, and any fixed endpoint set in the value itself. The
/// common cohort retains that value through CAS, runtime handoff, or poison.
pub(crate) trait ExecutionGenerationCohortAuxiliaryCustodyV1<const N: usize> {
    fn participant_identities_exact(&self) -> Option<[UnpublishedGenerationIdentityV1; N]>;

    fn endpoint_set_digest_exact(&self) -> Option<[u8; 32]>;

    /// Compare the exact seal digests re-derived from all retained participant
    /// resource owners. Endpoint-bearing auxiliaries must retain and compare
    /// their own write-to-seal bindings; no-endpoint cohorts explicitly accept
    /// any complete non-zero set.
    fn participant_bootinfo_seal_digests_match_exact(&self, actual: [[u8; 32]; N]) -> bool;

    /// Final auxiliary hidden-materialization hook owned by the common
    /// commit suffix. It runs after every architecture resource callback and
    /// immediately before the one selector CAS, so an auxiliary cannot defer
    /// a globally observable publication until resident installation.
    fn materialize_hidden_before_selector_cas_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !execution_generation_cohort_auxiliary_identity_matches_exact_v1(self, commit_identity) {
            unpublished_generation_owner_fail_stop();
        }
    }

    /// Post-CAS ownership transition only. Implementations may update fields
    /// inside this move-only owner and its retained subowners, but must not
    /// write any globally observable table, phase, capability, mapping, or
    /// event state. All such state must already be hidden-resident pre-CAS.
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        _commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        unpublished_generation_owner_fail_stop();
    }
}

fn execution_generation_cohort_auxiliary_identity_matches_exact_v1<
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<N> + ?Sized,
    const N: usize,
>(
    auxiliary: &Auxiliary,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
) -> bool {
    let Some(participants) = auxiliary.participant_identities_exact() else {
        return false;
    };
    let Some(auxiliary_digest) = auxiliary.endpoint_set_digest_exact() else {
        return false;
    };
    N != 0
        && N <= MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
        && commit_identity.commit_epoch() != 0
        && commit_identity.participant_count() == u8::try_from(N).unwrap_or(u8::MAX)
        && commit_identity.participant_digest() != [0; 32]
        && auxiliary_digest != [0; 32]
        && commit_identity.auxiliary_digest() == auxiliary_digest
        && participants.iter().enumerate().all(|(index, identity)| {
            UnpublishedGenerationIdentityV1::try_new(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
            ) == Some(*identity)
                && participants[..index].iter().all(|previous| {
                    previous.full_pid() != identity.full_pid()
                        && previous.root() != identity.root()
                        && (previous.full_pid() & abi::proc::PID_SLOT_MASK_V1)
                            != (identity.full_pid() & abi::proc::PID_SLOT_MASK_V1)
                })
        })
}

#[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
/// Explicit move-only custody for a cohort that has no shared endpoint set.
/// This is intentionally not `()` and its digest is domain separated.
#[must_use = "explicit no-endpoint custody must enter one cohort"]
pub(crate) struct NoEndpointSetCohortCustodyV1<const N: usize> {
    participants: [UnpublishedGenerationIdentityV1; N],
    endpoint_set_digest: [u8; 32],
}

#[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
impl<const N: usize> NoEndpointSetCohortCustodyV1<N> {
    pub(crate) fn prepare_exact(
        participants: [UnpublishedGenerationIdentityV1; N],
    ) -> Option<Self> {
        if N == 0 || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1 {
            return None;
        }
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.execution-generation-endpoint-set.none.v1");
        hasher.update([u8::try_from(N).ok()?]);
        for identity in participants {
            hasher.update(identity.full_pid().to_le_bytes());
            hasher.update(identity.root().to_le_bytes());
            hasher.update(identity.root_generation().to_le_bytes());
        }
        Some(Self {
            participants,
            endpoint_set_digest: hasher.finalize().into(),
        })
    }
}

#[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
impl<const N: usize> ExecutionGenerationCohortAuxiliaryCustodyV1<N>
    for NoEndpointSetCohortCustodyV1<N>
{
    fn participant_identities_exact(&self) -> Option<[UnpublishedGenerationIdentityV1; N]> {
        Some(self.participants)
    }

    fn endpoint_set_digest_exact(&self) -> Option<[u8; 32]> {
        (self.endpoint_set_digest != [0; 32]).then_some(self.endpoint_set_digest)
    }

    fn participant_bootinfo_seal_digests_match_exact(&self, actual: [[u8; 32]; N]) -> bool {
        actual.iter().all(|digest| *digest != [0; 32])
    }

    fn materialize_hidden_before_selector_cas_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !execution_generation_cohort_auxiliary_identity_matches_exact_v1(self, commit_identity) {
            unpublished_generation_owner_fail_stop();
        }
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !execution_generation_cohort_auxiliary_identity_matches_exact_v1(self, commit_identity) {
            unpublished_generation_owner_fail_stop();
        }
    }
}

fn prepare_execution_generation_admission_binding_exact(
    identity: UnpublishedGenerationIdentityV1,
    bootinfo_seal_digest: [u8; 32],
    endpoint_set_digest: [u8; 32],
) -> Option<ExecutionGenerationAdmissionBindingV1> {
    if bootinfo_seal_digest == [0; 32] || endpoint_set_digest == [0; 32] {
        return None;
    }
    let runnable_epoch = allocate_nonwrapping_epoch(&EXECUTION_GENERATION_RUNNABLE_EPOCH_V1)?;
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.execution-generation-admission.v1");
    hasher.update(identity.full_pid().to_le_bytes());
    hasher.update(identity.root().to_le_bytes());
    hasher.update(identity.root_generation().to_le_bytes());
    hasher.update(identity.cap_table_owner_generation().to_le_bytes());
    hasher.update(bootinfo_seal_digest);
    hasher.update(endpoint_set_digest);
    hasher.update(runnable_epoch.to_le_bytes());
    Some(ExecutionGenerationAdmissionBindingV1 {
        identity,
        bootinfo_seal_digest,
        endpoint_set_digest,
        runnable_epoch,
        admission_digest: hasher.finalize().into(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnpublishedGenerationStateV1 {
    Reserved,
    ResourcesStaged,
    CommitReady,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnpublishedGenerationErrorV1 {
    WrongIdentity,
    ReorderedTransition,
    MissingResourceCustody,
}

#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86_64 Phase 5 production adapter consumes this pre-CAS inspection result; the AArch64 Phase 6 lifecycle origin is not connected"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreCasResourceInspectionErrorV1<InspectorError> {
    Generation(UnpublishedGenerationErrorV1),
    Inspector(InspectorError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GenerationCohortValidationErrorV1 {
    UnsupportedParticipantCount,
    CommitRecordBusy,
    SelectorIdentityInvalid,
    SelectorStateChanged,
    AdmissionEvidenceInvalid,
    WrongCommitIdentity,
    WrongIdentity,
    DuplicateParticipant,
    ReorderedTransition,
    MissingResourceCustody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionGenerationCohortCommitIdentityV1<const N: usize> {
    commit_epoch: u64,
    participant_count: u8,
    participant_digest: [u8; 32],
    auxiliary_digest: [u8; 32],
}

impl<const N: usize> ExecutionGenerationCohortCommitIdentityV1<N> {
    fn try_new(
        commit_epoch: u64,
        admissions: &[ExecutionGenerationAdmissionBindingV1; N],
        auxiliary_digest: [u8; 32],
    ) -> Option<Self> {
        if commit_epoch == 0
            || N == 0
            || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
            || auxiliary_digest == [0; 32]
        {
            return None;
        }
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.execution-generation-cohort-commit.v1");
        hasher.update(commit_epoch.to_le_bytes());
        hasher.update([u8::try_from(N).ok()?]);
        hasher.update(auxiliary_digest);
        for admission in admissions {
            hasher.update(admission.identity().full_pid().to_le_bytes());
            hasher.update(admission.identity().root().to_le_bytes());
            hasher.update(admission.identity().root_generation().to_le_bytes());
            hasher.update(
                admission
                    .identity()
                    .cap_table_owner_generation()
                    .to_le_bytes(),
            );
            hasher.update(admission.bootinfo_seal_digest());
            hasher.update(admission.endpoint_set_digest());
            hasher.update(admission.runnable_epoch().to_le_bytes());
            hasher.update(admission.admission_digest());
        }
        Some(Self {
            commit_epoch,
            participant_count: u8::try_from(N).ok()?,
            participant_digest: hasher.finalize().into(),
            auxiliary_digest,
        })
    }

    pub(crate) const fn commit_epoch(self) -> u64 {
        self.commit_epoch
    }

    pub(crate) const fn participant_count(self) -> u8 {
        self.participant_count
    }

    pub(crate) const fn participant_digest(self) -> [u8; 32] {
        self.participant_digest
    }

    pub(crate) const fn auxiliary_digest(self) -> [u8; 32] {
        self.auxiliary_digest
    }
}

const GENERIC_COHORT_COMMIT_RECORD_FREE_V1: u64 = 0;
const GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1: u32 = abi::proc::PID_INDEX_BITS_V1 + 1;
const GENERIC_COHORT_COMMIT_RECORD_SLOT_MASK_V1: u64 =
    (1u64 << GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1) - 1;
const GENERIC_COHORT_COMMIT_RETAINED_HEADER_BYTES_V1: usize = b"kagiroi.generic-cohort-record.v2"
    .len()
    + core::mem::size_of::<u16>()
    + core::mem::size_of::<u64>()
    + core::mem::size_of::<u64>()
    + core::mem::size_of::<u8>()
    + 32;
const GENERIC_COHORT_COMMIT_RETAINED_ADMISSION_BYTES_V1: usize = core::mem::size_of::<u32>()
    + core::mem::size_of::<u64>()
    + core::mem::size_of::<u64>()
    + core::mem::size_of::<u64>()
    + 32;
const GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1: usize =
    GENERIC_COHORT_COMMIT_RETAINED_HEADER_BYTES_V1
        + GENERIC_COHORT_COMMIT_RETAINED_ADMISSION_BYTES_V1
            * MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1;
const _: () = assert!(GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1 <= u16::MAX as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionGenerationSelectorCellIdentityV1 {
    cell: u16,
    owner_generation: u64,
}

impl ExecutionGenerationSelectorCellIdentityV1 {
    fn try_new(cell: u16, owner_generation: u64) -> Option<Self> {
        if usize::from(cell) >= abi::proc::PID_SLOT_COUNT_V1 || owner_generation == 0 {
            return None;
        }
        Some(Self {
            cell,
            owner_generation,
        })
    }

    pub(crate) const fn cell(self) -> u16 {
        self.cell
    }

    pub(crate) const fn owner_generation(self) -> u64 {
        self.owner_generation
    }
}

/// Digest-bound, reconstructible receipt for one generic cohort CAS.
///
/// This value contains no runtime authority.  It is a read-only projection of
/// the retained generic commit record, so losing the first materialized copy
/// cannot change the commit verdict or require minting replacement custody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GenericCohortCommitReceiptV1<const N: usize> {
    schema_version: u16,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    selector_generation: u64,
    record_word: u64,
    predecessor_record_word: u64,
    predecessor_commit_epoch: u64,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    admissions: [ExecutionGenerationAdmissionBindingV1; N],
    before_digest: [u8; 32],
    after_digest: [u8; 32],
    terminal_capacity: u8,
    record_digest: [u8; 32],
    receipt_digest: [u8; 32],
}

impl<const N: usize> GenericCohortCommitReceiptV1<N> {
    pub(crate) const fn selector_identity(&self) -> ExecutionGenerationSelectorCellIdentityV1 {
        self.selector_identity
    }

    pub(crate) const fn record_word(&self) -> u64 {
        self.record_word
    }

    pub(crate) const fn commit_identity(&self) -> ExecutionGenerationCohortCommitIdentityV1<N> {
        self.commit_identity
    }

    pub(crate) const fn admissions(&self) -> [ExecutionGenerationAdmissionBindingV1; N] {
        self.admissions
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains the record digest projection; Phase 6 production reporting is not connected"
        )
    )]
    pub(crate) const fn record_digest(&self) -> [u8; 32] {
        self.record_digest
    }

    fn computed_digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.generic_cohort_commit.receipt.v1");
        hasher.update(self.schema_version.to_le_bytes());
        hasher.update(self.selector_identity.cell().to_le_bytes());
        hasher.update(self.selector_identity.owner_generation().to_le_bytes());
        hasher.update(self.selector_generation.to_le_bytes());
        hasher.update(self.record_word.to_le_bytes());
        hasher.update(self.predecessor_record_word.to_le_bytes());
        hasher.update(self.predecessor_commit_epoch.to_le_bytes());
        hasher.update(self.commit_identity.commit_epoch().to_le_bytes());
        hasher.update([self.commit_identity.participant_count()]);
        hasher.update(self.commit_identity.participant_digest());
        hasher.update(self.commit_identity.auxiliary_digest());
        hasher.update(self.before_digest);
        hasher.update(self.after_digest);
        hasher.update([self.terminal_capacity]);
        hasher.update(self.record_digest);
        for admission in self.admissions {
            let identity = admission.identity();
            hasher.update(identity.full_pid().to_le_bytes());
            hasher.update(identity.root().to_le_bytes());
            hasher.update(identity.root_generation().to_le_bytes());
            hasher.update(identity.cap_table_owner_generation().to_le_bytes());
            hasher.update(admission.bootinfo_seal_digest());
            hasher.update(admission.endpoint_set_digest());
            hasher.update(admission.runnable_epoch().to_le_bytes());
            hasher.update(admission.admission_digest());
        }
        hasher.finalize().into()
    }

    pub(crate) fn integrity_is_exact(&self) -> bool {
        self.schema_version == 1
            && N != 0
            && N <= MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
            && decode_generic_cohort_record_slot(self.record_word).is_some()
            && decode_generic_cohort_record_epoch(self.record_word)
                == Some(self.selector_generation)
            && usize::from(self.selector_identity.cell()) < abi::proc::PID_SLOT_COUNT_V1
            && self.selector_identity.owner_generation() != 0
            && generic_cohort_predecessor_is_structurally_exact(
                self.record_word,
                self.selector_generation,
                self.predecessor_record_word,
                self.predecessor_commit_epoch,
            )
            && self.commit_identity.participant_count() == u8::try_from(N).unwrap_or(u8::MAX)
            && self.before_digest != [0; 32]
            && self.after_digest != [0; 32]
            && self.terminal_capacity == 1
            && self.record_digest != [0; 32]
            && self
                .admissions
                .iter()
                .all(|admission| admission.integrity_is_exact())
            && ExecutionGenerationCohortCommitIdentityV1::try_new(
                self.commit_identity.commit_epoch(),
                &self.admissions,
                self.commit_identity.auxiliary_digest(),
            ) == Some(self.commit_identity)
            && self.receipt_digest == self.computed_digest()
    }

    #[cfg(test)]
    pub(crate) const fn predecessor_commit_epoch(&self) -> u64 {
        self.predecessor_commit_epoch
    }

    #[cfg(test)]
    pub(crate) const fn schema(&self) -> &'static str {
        "kagiroi.generic_cohort_commit.receipt.v1"
    }

    #[cfg(test)]
    pub(crate) const fn predecessor_record_word(&self) -> u64 {
        self.predecessor_record_word
    }

    #[cfg(test)]
    pub(crate) const fn receipt_digest(&self) -> [u8; 32] {
        self.receipt_digest
    }
}

static GENERIC_COHORT_SELECTOR_OWNER_GENERATION_ALLOCATOR_V1: AtomicU64 = AtomicU64::new(1);

/// Move-only authority for one policy-selected selector cell. Its owner
/// generation is kernel-issued and never accepted as a caller scalar.
#[must_use = "selector owner must remain retained while its selector records exist"]
pub(crate) struct ExecutionGenerationSelectorOwnerV1 {
    identity: ExecutionGenerationSelectorCellIdentityV1,
    active: bool,
}

impl ExecutionGenerationSelectorOwnerV1 {
    pub(crate) const fn identity(&self) -> ExecutionGenerationSelectorCellIdentityV1 {
        self.identity
    }
}

fn retained_bytes_push(
    retained: &mut [u8; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1],
    cursor: &mut usize,
    bytes: &[u8],
) -> bool {
    let Some(end) = cursor.checked_add(bytes.len()) else {
        return false;
    };
    if end > retained.len() {
        return false;
    }
    retained[*cursor..end].copy_from_slice(bytes);
    *cursor = end;
    true
}

fn encode_admission_retained_bytes<const N: usize>(
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    admissions: &[ExecutionGenerationAdmissionBindingV1; N],
) -> Option<([u8; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1], u16, [u8; 32])> {
    let mut retained = [0; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1];
    let mut cursor = 0;
    if !retained_bytes_push(
        &mut retained,
        &mut cursor,
        b"kagiroi.generic-cohort-record.v2",
    ) || !retained_bytes_push(
        &mut retained,
        &mut cursor,
        &selector_identity.cell().to_le_bytes(),
    ) || !retained_bytes_push(
        &mut retained,
        &mut cursor,
        &selector_identity.owner_generation().to_le_bytes(),
    ) || !retained_bytes_push(
        &mut retained,
        &mut cursor,
        &commit_identity.commit_epoch().to_le_bytes(),
    ) || !retained_bytes_push(
        &mut retained,
        &mut cursor,
        &[commit_identity.participant_count()],
    ) || !retained_bytes_push(
        &mut retained,
        &mut cursor,
        &commit_identity.auxiliary_digest(),
    ) {
        return None;
    }
    for admission in admissions {
        let identity = admission.identity();
        if !retained_bytes_push(
            &mut retained,
            &mut cursor,
            &identity.full_pid().to_le_bytes(),
        ) || !retained_bytes_push(&mut retained, &mut cursor, &identity.root().to_le_bytes())
            || !retained_bytes_push(
                &mut retained,
                &mut cursor,
                &identity.root_generation().to_le_bytes(),
            )
            || !retained_bytes_push(
                &mut retained,
                &mut cursor,
                &identity.cap_table_owner_generation().to_le_bytes(),
            )
            || !retained_bytes_push(&mut retained, &mut cursor, &admission.admission_digest())
        {
            return None;
        }
    }
    if cursor
        != GENERIC_COHORT_COMMIT_RETAINED_HEADER_BYTES_V1
            + GENERIC_COHORT_COMMIT_RETAINED_ADMISSION_BYTES_V1 * N
    {
        return None;
    }
    let retained_len = u16::try_from(cursor).ok()?;
    let digest = Sha256::digest(&retained[..cursor]).into();
    Some((retained, retained_len, digest))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GenericCohortCommitRecordV1 {
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    selector_generation: u64,
    record_word: u64,
    expected_current_word: u64,
    expected_current_epoch: u64,
    commit_epoch: u64,
    participant_count: u8,
    admission_set_digest: [u8; 32],
    auxiliary_digest: [u8; 32],
    admissions: [Option<ExecutionGenerationAdmissionBindingV1>;
        MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1],
    before_retained_len: u16,
    before_retained_bytes: [u8; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1],
    before_digest: [u8; 32],
    after_retained_len: u16,
    after_retained_bytes: [u8; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1],
    after_digest: [u8; 32],
    terminal_capacity: u8,
    record_digest: [u8; 32],
}

const COHORT_INTEGRITY_CACHE_RECORDS_V1: usize = 8;

struct GenericCohortIntegrityCacheEntriesV1 {
    records: [Option<GenericCohortCommitRecordV1>; COHORT_INTEGRITY_CACHE_RECORDS_V1],
    next: usize,
}

/// Memoize only the pure immutable predicate, keyed by every record field.
/// Current selector, reservation, owner and PID membership remain fresh checks
/// at the caller. Any future ambient predicate input must also enter this key.
struct GenericCohortIntegrityCacheV1 {
    accepted: RwLock<GenericCohortIntegrityCacheEntriesV1>,
}

impl GenericCohortIntegrityCacheV1 {
    const fn new() -> Self {
        Self {
            accepted: RwLock::new(GenericCohortIntegrityCacheEntriesV1 {
                records: [None; COHORT_INTEGRITY_CACHE_RECORDS_V1],
                next: 0,
            }),
        }
    }

    fn verifies(&self, record: &GenericCohortCommitRecordV1) -> bool {
        if self.accepted.try_read().is_some_and(|cached| {
            cached
                .records
                .iter()
                .any(|entry| entry.as_ref() == Some(record))
        }) {
            return true;
        }
        // The read guard is already dropped. Nested IRQ readers never wait
        // for this cache, and full hashing never runs under a cache guard.
        if !record.immutable_integrity_is_exact() {
            return false;
        }
        if let Some(mut cached) = self.accepted.try_write() {
            // Another reader may have filled this entry while we verified it.
            if !cached
                .records
                .iter()
                .any(|entry| entry.as_ref() == Some(record))
            {
                let next = cached.next;
                cached.records[next] = Some(*record);
                cached.next = (next + 1) % COHORT_INTEGRITY_CACHE_RECORDS_V1;
            }
        }
        true
    }
}

const _: () = assert!(core::mem::size_of::<GenericCohortIntegrityCacheV1>() <= 16 * 1024);
static CURRENT_ADMISSION_INTEGRITY_CACHE_V1: GenericCohortIntegrityCacheV1 =
    GenericCohortIntegrityCacheV1::new();

impl GenericCohortCommitRecordV1 {
    fn from_exact<const N: usize>(
        selector: &PreparedExecutionGenerationSelectorV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        admissions: [ExecutionGenerationAdmissionBindingV1; N],
    ) -> Option<Self> {
        let (after_retained_bytes, after_retained_len, after_digest) =
            encode_admission_retained_bytes(
                selector.selector_identity,
                commit_identity,
                &admissions,
            )?;
        let mut retained_admissions = [None; MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1];
        let mut index = 0;
        while index < N {
            retained_admissions[index] = Some(admissions[index]);
            index += 1;
        }
        let mut record = Self {
            selector_identity: selector.selector_identity,
            selector_generation: selector.selector_generation,
            record_word: selector.record_word,
            expected_current_word: selector.expected_current_word,
            expected_current_epoch: selector.expected_current_epoch,
            commit_epoch: commit_identity.commit_epoch(),
            participant_count: commit_identity.participant_count(),
            admission_set_digest: commit_identity.participant_digest(),
            auxiliary_digest: commit_identity.auxiliary_digest(),
            admissions: retained_admissions,
            before_retained_len: selector.before_retained_len,
            before_retained_bytes: selector.before_retained_bytes,
            before_digest: selector.before_digest,
            after_retained_len,
            after_retained_bytes,
            after_digest,
            terminal_capacity: 1,
            record_digest: [0; 32],
        };
        record.record_digest = record.computed_record_digest();
        record.immutable_integrity_is_exact().then_some(record)
    }

    fn computed_record_digest(self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.generic_cohort_commit.record.v1");
        hasher.update(self.selector_identity.cell().to_le_bytes());
        hasher.update(self.selector_identity.owner_generation().to_le_bytes());
        hasher.update(self.selector_generation.to_le_bytes());
        hasher.update(self.record_word.to_le_bytes());
        hasher.update(self.expected_current_word.to_le_bytes());
        hasher.update(self.expected_current_epoch.to_le_bytes());
        hasher.update(self.commit_epoch.to_le_bytes());
        hasher.update([self.participant_count]);
        hasher.update(self.admission_set_digest);
        hasher.update(self.auxiliary_digest);
        for admission in self.admissions {
            match admission {
                Some(admission) => {
                    hasher.update([1]);
                    let identity = admission.identity();
                    hasher.update(identity.full_pid().to_le_bytes());
                    hasher.update(identity.root().to_le_bytes());
                    hasher.update(identity.root_generation().to_le_bytes());
                    hasher.update(identity.cap_table_owner_generation().to_le_bytes());
                    hasher.update(admission.bootinfo_seal_digest());
                    hasher.update(admission.endpoint_set_digest());
                    hasher.update(admission.runnable_epoch().to_le_bytes());
                    hasher.update(admission.admission_digest());
                }
                None => hasher.update([0]),
            }
        }
        hasher.update(self.before_retained_len.to_le_bytes());
        hasher.update(self.before_retained_bytes);
        hasher.update(self.before_digest);
        hasher.update(self.after_retained_len.to_le_bytes());
        hasher.update(self.after_retained_bytes);
        hasher.update(self.after_digest);
        hasher.update([self.terminal_capacity]);
        hasher.finalize().into()
    }

    fn retained_digests_are_exact(self) -> bool {
        if self.before_retained_len == 0
            || usize::from(self.before_retained_len) > self.before_retained_bytes.len()
            || self.after_retained_len == 0
            || usize::from(self.after_retained_len) > self.after_retained_bytes.len()
        {
            return false;
        }
        let before_digest: [u8; 32] =
            Sha256::digest(&self.before_retained_bytes[..usize::from(self.before_retained_len)])
                .into();
        let after_digest: [u8; 32] =
            Sha256::digest(&self.after_retained_bytes[..usize::from(self.after_retained_len)])
                .into();
        self.before_digest == before_digest && self.after_digest == after_digest
    }

    fn immutable_integrity_is_exact(self) -> bool {
        let participant_count = usize::from(self.participant_count);
        if self.selector_generation == 0
            || decode_generic_cohort_record_epoch(self.record_word)
                != Some(self.selector_generation)
            || usize::from(self.selector_identity.cell()) >= abi::proc::PID_SLOT_COUNT_V1
            || self.selector_identity.owner_generation() == 0
            || self.commit_epoch == 0
            || participant_count == 0
            || participant_count > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
            || self.admission_set_digest == [0; 32]
            || self.auxiliary_digest == [0; 32]
            || self.terminal_capacity != 1
            || self.record_digest == [0; 32]
            || self.record_digest != self.computed_record_digest()
            || !generic_cohort_predecessor_is_structurally_exact(
                self.record_word,
                self.selector_generation,
                self.expected_current_word,
                self.expected_current_epoch,
            )
            || !self.retained_digests_are_exact()
            || self.admissions[..participant_count]
                .iter()
                .any(|admission| admission.is_none_or(|admission| !admission.integrity_is_exact()))
            || self.admissions[participant_count..]
                .iter()
                .any(Option::is_some)
        {
            return false;
        }
        let mut index = 0;
        while index < participant_count {
            let Some(identity) = self.admissions[index].map(|admission| admission.identity())
            else {
                return false;
            };
            let mut peer = index + 1;
            while peer < participant_count {
                let Some(other) = self.admissions[peer].map(|admission| admission.identity())
                else {
                    return false;
                };
                if identity.full_pid() == other.full_pid()
                    || identity.root() == other.root()
                    || identity.full_pid() & abi::proc::PID_SLOT_MASK_V1
                        == other.full_pid() & abi::proc::PID_SLOT_MASK_V1
                {
                    return false;
                }
                peer += 1;
            }
            index += 1;
        }
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.execution-generation-cohort-commit.v1");
        hasher.update(self.commit_epoch.to_le_bytes());
        hasher.update([self.participant_count]);
        hasher.update(self.auxiliary_digest);
        for admission in self.admissions[..participant_count].iter().flatten() {
            let identity = admission.identity();
            hasher.update(identity.full_pid().to_le_bytes());
            hasher.update(identity.root().to_le_bytes());
            hasher.update(identity.root_generation().to_le_bytes());
            hasher.update(identity.cap_table_owner_generation().to_le_bytes());
            hasher.update(admission.bootinfo_seal_digest());
            hasher.update(admission.endpoint_set_digest());
            hasher.update(admission.runnable_epoch().to_le_bytes());
            hasher.update(admission.admission_digest());
        }
        let expected_admission_set_digest: [u8; 32] = hasher.finalize().into();
        self.admission_set_digest == expected_admission_set_digest
    }

    fn matches_exact<const N: usize>(
        self,
        selector_identity: ExecutionGenerationSelectorCellIdentityV1,
        record_word: u64,
        expected_current_word: u64,
        expected_current_epoch: u64,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        admissions: &[ExecutionGenerationAdmissionBindingV1; N],
    ) -> bool {
        self.selector_identity == selector_identity
            && self.selector_generation
                == (record_word >> GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1)
            && self.record_word == record_word
            && self.expected_current_word == expected_current_word
            && self.expected_current_epoch == expected_current_epoch
            && self.commit_epoch == commit_identity.commit_epoch()
            && self.participant_count == commit_identity.participant_count()
            && self.admission_set_digest == commit_identity.participant_digest()
            && self.auxiliary_digest == commit_identity.auxiliary_digest()
            && self.terminal_capacity == 1
            && self.immutable_integrity_is_exact()
            && self.admissions[..N]
                .iter()
                .copied()
                .eq(admissions.iter().copied().map(Some))
            && self.admissions[N..].iter().all(Option::is_none)
    }

    fn conflicts_with(self, identity: UnpublishedGenerationIdentityV1) -> bool {
        self.admissions.iter().flatten().any(|admission| {
            let participant = admission.identity();
            participant.full_pid() == identity.full_pid() || participant.root() == identity.root()
        })
    }

    fn commit_receipt_exact<const N: usize>(self) -> Option<GenericCohortCommitReceiptV1<N>> {
        if !self.immutable_integrity_is_exact()
            || self.participant_count != u8::try_from(N).ok()?
            || N == 0
            || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
        {
            return None;
        }
        let first = self.admissions[0]?;
        let mut admissions = [first; N];
        let mut index = 0;
        while index < N {
            admissions[index] = self.admissions[index]?;
            index += 1;
        }
        let commit_identity = ExecutionGenerationCohortCommitIdentityV1 {
            commit_epoch: self.commit_epoch,
            participant_count: self.participant_count,
            participant_digest: self.admission_set_digest,
            auxiliary_digest: self.auxiliary_digest,
        };
        let mut receipt = GenericCohortCommitReceiptV1 {
            schema_version: 1,
            selector_identity: self.selector_identity,
            selector_generation: self.selector_generation,
            record_word: self.record_word,
            predecessor_record_word: self.expected_current_word,
            predecessor_commit_epoch: self.expected_current_epoch,
            commit_identity,
            admissions,
            before_digest: self.before_digest,
            after_digest: self.after_digest,
            terminal_capacity: self.terminal_capacity,
            record_digest: self.record_digest,
            receipt_digest: [0; 32],
        };
        receipt.receipt_digest = receipt.computed_digest();
        receipt.integrity_is_exact().then_some(receipt)
    }
}

/// Copy-only authoritative observation of one immutable generic cohort
/// record.  This projects no selector or runtime mutation authority; it lets
/// architecture admission gates bind a prepared record to the exact current
/// record without reinterpreting participant policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ExecutionGenerationCohortRecordObservationV1 {
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    commit_epoch: u64,
    participant_count: u8,
    participant_digest: [u8; 32],
    auxiliary_digest: [u8; 32],
    identities:
        [Option<UnpublishedGenerationIdentityV1>; MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1],
    record_digest: [u8; 32],
}

#[cfg(any(test, target_arch = "aarch64"))]
impl ExecutionGenerationCohortRecordObservationV1 {
    /// Atomically reobserve a previously validated immutable record without
    /// taking its RwLock. This grants no selector freeze or mutation authority.
    pub(crate) fn selector_is_current_atomic(&self) -> bool {
        let cell = usize::from(self.selector_identity.cell());
        let Some(slot) = decode_generic_cohort_record_slot(self.record_word) else {
            return false;
        };
        if cell >= abi::proc::PID_SLOT_COUNT_V1 || self.selector_identity.owner_generation() == 0 {
            return false;
        }
        let owner = &GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell];
        let current = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell];
        owner.load(Ordering::Acquire) == self.selector_identity.owner_generation()
            && current.load(Ordering::Acquire) == self.record_word
            && GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[slot]
                .reservation_word
                .load(Ordering::Acquire)
                == self.record_word
            && owner.load(Ordering::Acquire) == self.selector_identity.owner_generation()
            && current.load(Ordering::Acquire) == self.record_word
    }

    fn from_verified_record(record: &GenericCohortCommitRecordV1) -> Self {
        let identities = record
            .admissions
            .map(|admission| admission.map(|item| item.identity()));
        Self {
            selector_identity: record.selector_identity,
            record_word: record.record_word,
            commit_epoch: record.commit_epoch,
            participant_count: record.participant_count,
            participant_digest: record.admission_set_digest,
            auxiliary_digest: record.auxiliary_digest,
            identities,
            record_digest: record.record_digest,
        }
    }

    pub(crate) const fn selector_identity(self) -> ExecutionGenerationSelectorCellIdentityV1 {
        self.selector_identity
    }

    pub(crate) const fn record_word(self) -> u64 {
        self.record_word
    }

    pub(crate) const fn commit_epoch(self) -> u64 {
        self.commit_epoch
    }

    pub(crate) const fn participant_count(self) -> u8 {
        self.participant_count
    }

    pub(crate) const fn participant_digest(self) -> [u8; 32] {
        self.participant_digest
    }

    pub(crate) const fn auxiliary_digest(self) -> [u8; 32] {
        self.auxiliary_digest
    }

    pub(crate) const fn identities(
        self,
    ) -> [Option<UnpublishedGenerationIdentityV1>; MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1]
    {
        self.identities
    }

    pub(crate) const fn record_digest(self) -> [u8; 32] {
        self.record_digest
    }

    pub(crate) fn identity_for_pid_exact(
        self,
        full_pid: u32,
    ) -> Option<UnpublishedGenerationIdentityV1> {
        let participant_count = usize::from(self.participant_count);
        if participant_count == 0
            || participant_count > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
        {
            return None;
        }
        let mut found = None;
        for identity in self.identities[..participant_count]
            .iter()
            .copied()
            .flatten()
        {
            if identity.full_pid() == full_pid && found.replace(identity).is_some() {
                return None;
            }
        }
        found
    }

    pub(crate) fn ordered_pair_identities_exact(
        self,
    ) -> Option<[UnpublishedGenerationIdentityV1; 2]> {
        if self.participant_count != 2 || self.identities[2..].iter().any(Option::is_some) {
            return None;
        }
        Some([self.identities[0]?, self.identities[1]?])
    }
}

/// Writes begun and completed to the state that a current-cohort lookup
/// reads: selector words, owner generations, the occupied index, reservation
/// words, record payloads and member rows. While the two counts are equal no
/// write is in progress, and the state is the one left by that many writes.
static GENERIC_COHORT_LOOKUP_WRITES_BEGUN_V1: AtomicU64 = AtomicU64::new(0);
static GENERIC_COHORT_LOOKUP_WRITES_DONE_V1: AtomicU64 = AtomicU64::new(0);

/// Brackets one write to that state. The count of completed writes moves
/// only after the write took effect.
struct CohortLookupWriteV1;

impl CohortLookupWriteV1 {
    fn begin() -> Self {
        GENERIC_COHORT_LOOKUP_WRITES_BEGUN_V1.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for CohortLookupWriteV1 {
    fn drop(&mut self) {
        GENERIC_COHORT_LOOKUP_WRITES_DONE_V1.fetch_add(1, Ordering::AcqRel);
    }
}

/// The number of completed writes, when none is in progress.
fn quiescent_cohort_lookup_writes() -> Option<u64> {
    let done = GENERIC_COHORT_LOOKUP_WRITES_DONE_V1.load(Ordering::Acquire);
    (GENERIC_COHORT_LOOKUP_WRITES_BEGUN_V1.load(Ordering::Acquire) == done).then_some(done)
}

/// One atomic word of the lookup state. Every write goes through a method
/// here, so none can change the state without being counted.
struct CohortLookupWordV1(AtomicU64);

impl CohortLookupWordV1 {
    const fn new(value: u64) -> Self {
        Self(AtomicU64::new(value))
    }

    fn load(&self, order: Ordering) -> u64 {
        self.0.load(order)
    }

    fn store(&self, value: u64, order: Ordering) {
        let _write = CohortLookupWriteV1::begin();
        self.0.store(value, order);
    }

    fn compare_exchange(
        &self,
        current: u64,
        new: u64,
        success: Ordering,
        failure: Ordering,
    ) -> Result<u64, u64> {
        let _write = CohortLookupWriteV1::begin();
        self.0.compare_exchange(current, new, success, failure)
    }

    fn fetch_or(&self, value: u64, order: Ordering) -> u64 {
        let _write = CohortLookupWriteV1::begin();
        self.0.fetch_or(value, order)
    }

    fn fetch_and(&self, value: u64, order: Ordering) -> u64 {
        let _write = CohortLookupWriteV1::begin();
        self.0.fetch_and(value, order)
    }

    #[cfg(test)]
    fn swap(&self, value: u64, order: Ordering) -> u64 {
        let _write = CohortLookupWriteV1::begin();
        self.0.swap(value, order)
    }
}

// The exact record stays authoritative. Its optional preverified copy lives
// and retires with this slot. Allocation failure only affects verification cost.
struct StoredCohortRecordV1 {
    value: GenericCohortCommitRecordV1,
    verified: Option<alloc::boxed::Box<GenericCohortCommitRecordV1>>,
}

struct GenericCohortCommitRecordSlotV1 {
    reservation_word: CohortLookupWordV1,
    record: CohortRecordCellV1,
}

/// The stored payload and the number of write guards issued for it. Only a
/// write guard can change the payload, so a comparison with the preverified
/// copy stays true for as long as that number stands.
struct CohortRecordCellV1 {
    payload: RwLock<Option<StoredCohortRecordV1>>,
    write_guards: AtomicU64,
    compared_at_write_guards: AtomicU64,
}

impl CohortRecordCellV1 {
    const fn new() -> Self {
        Self {
            payload: RwLock::new(None),
            write_guards: AtomicU64::new(0),
            compared_at_write_guards: AtomicU64::new(u64::MAX),
        }
    }

    fn read(&self) -> spin::RwLockReadGuard<'_, Option<StoredCohortRecordV1>> {
        self.payload.read()
    }

    fn write(&self) -> CohortRecordWriteGuardV1<'_> {
        let guard = self.payload.write();
        // Counted while the guard excludes every reader: no reader can pair
        // the earlier payload with the new count.
        self.write_guards.fetch_add(1, Ordering::AcqRel);
        CohortRecordWriteGuardV1 {
            guard,
            _write: CohortLookupWriteV1::begin(),
        }
    }

    #[cfg(test)]
    fn try_write(&self) -> Option<CohortRecordWriteGuardV1<'_>> {
        let guard = self.payload.try_write()?;
        self.write_guards.fetch_add(1, Ordering::AcqRel);
        Some(CohortRecordWriteGuardV1 {
            guard,
            _write: CohortLookupWriteV1::begin(),
        })
    }
}

/// The payload write guard. Fields drop in order: the lock is released first
/// and the write is counted as completed after it.
struct CohortRecordWriteGuardV1<'a> {
    guard: spin::RwLockWriteGuard<'a, Option<StoredCohortRecordV1>>,
    _write: CohortLookupWriteV1,
}

impl core::ops::Deref for CohortRecordWriteGuardV1<'_> {
    type Target = Option<StoredCohortRecordV1>;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl core::ops::DerefMut for CohortRecordWriteGuardV1<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

const GENERIC_COHORT_RECEIPT_STATE_FREE_V1: u8 = 0;
const GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1: u8 = 1;
const GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1: u8 = 2;

// These two bits are the authoritative receipt lifecycle, not a cached
// copy of another state. Routing and admission still use the selector and
// immutable record. Different slots share no logical transition.
const RECEIPTS_PER_WORD: usize = u64::BITS as usize / 2;
const LOW_RECEIPT_BITS: u64 = u64::MAX / 3;
static RECEIPT_STATES: [AtomicU64; abi::proc::PID_SLOT_COUNT_V1.div_ceil(RECEIPTS_PER_WORD)] =
    [const { AtomicU64::new(0) }; abi::proc::PID_SLOT_COUNT_V1.div_ceil(RECEIPTS_PER_WORD)];

fn receipt_materialization_state(slot: usize) -> u8 {
    let shift = 2 * (slot % RECEIPTS_PER_WORD);
    ((RECEIPT_STATES[slot / RECEIPTS_PER_WORD].load(Ordering::Acquire) >> shift) & 3) as u8
}

/// Writers for a slot are serialized by the cohort commit gate. XOR changes
/// only that slot, even if unrelated states in the same word change.
fn set_receipt_materialization_state(slot: usize, state: u8) {
    let word = &RECEIPT_STATES[slot / RECEIPTS_PER_WORD];
    let shift = 2 * (slot % RECEIPTS_PER_WORD);
    let old = (word.load(Ordering::Relaxed) >> shift) & 3;
    word.fetch_xor((old ^ u64::from(state)) << shift, Ordering::Release);
}

fn published_receipt_states(word: u64) -> impl Iterator<Item = usize> {
    // PUBLISHED is binary 10. Mask only the low bit of each matching pair.
    let mut remaining = (word >> 1) & !word & LOW_RECEIPT_BITS;
    core::iter::from_fn(move || {
        if remaining == 0 {
            return None;
        }
        let index = remaining.trailing_zeros() as usize / 2;
        remaining &= remaining - 1;
        Some(index)
    })
}

fn published_receipt_slots() -> impl Iterator<Item = usize> {
    RECEIPT_STATES
        .iter()
        .enumerate()
        .flat_map(|(index, states)| {
            published_receipt_states(states.load(Ordering::Acquire))
                .map(move |at| index * RECEIPTS_PER_WORD + at)
        })
}

impl GenericCohortCommitRecordSlotV1 {
    const fn new() -> Self {
        Self {
            reservation_word: CohortLookupWordV1::new(GENERIC_COHORT_COMMIT_RECORD_FREE_V1),
            record: CohortRecordCellV1::new(),
        }
    }
}

static GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1: [GenericCohortCommitRecordSlotV1;
    abi::proc::PID_SLOT_COUNT_V1] =
    [const { GenericCohortCommitRecordSlotV1::new() }; abi::proc::PID_SLOT_COUNT_V1];
/// Full PIDs named by the payload stored in each record slot; zero is empty.
/// Written with the payload under the same noncurrent fence, so the row is
/// immutable while any selector resolves to the slot. A lookup uses it only
/// to skip a record that does not name its PID. A record that may name it is
/// still read and verified in full, so this index grants nothing.
static GENERIC_COHORT_RECORD_MEMBER_PIDS_V1: [[AtomicU32;
    MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1];
    abi::proc::PID_SLOT_COUNT_V1] =
    [const { [const { AtomicU32::new(0) }; MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1] };
        abi::proc::PID_SLOT_COUNT_V1];

/// The caller holds the noncurrent fence of `record_slot`.
fn publish_cohort_record_member_pids(record_slot: usize, record: &GenericCohortCommitRecordV1) {
    let _write = CohortLookupWriteV1::begin();
    for (member, admission) in GENERIC_COHORT_RECORD_MEMBER_PIDS_V1[record_slot]
        .iter()
        .zip(record.admissions.iter())
    {
        member.store(
            admission.map_or(0, |admission| admission.identity().full_pid()),
            Ordering::Release,
        );
    }
}

/// True only when the record that `current_word` names was current for the
/// whole observation and does not name `full_pid`. Record words are never
/// reused, so an unchanged selector word means its slot stayed current and
/// the member row stayed immutable in between.
fn current_cohort_record_excludes_pid(
    selector: &CohortLookupWordV1,
    current_word: u64,
    full_pid: u32,
) -> bool {
    let Some(record_slot) = decode_generic_cohort_record_slot(current_word) else {
        return false;
    };
    full_pid != 0
        && GENERIC_COHORT_RECORD_MEMBER_PIDS_V1[record_slot]
            .iter()
            .all(|member| member.load(Ordering::Acquire) != full_pid)
        && selector.load(Ordering::Acquire) == current_word
}
static GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1: [CohortLookupWordV1;
    abi::proc::PID_SLOT_COUNT_V1] =
    [const { CohortLookupWordV1::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
static GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1: [CohortLookupWordV1;
    abi::proc::PID_SLOT_COUNT_V1] =
    [const { CohortLookupWordV1::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
static GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1: [AtomicU64; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU64::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
const GENERIC_COHORT_SELECTOR_OCCUPIED_WORD_COUNT_V1: usize =
    abi::proc::PID_SLOT_COUNT_V1.div_ceil(u64::BITS as usize);
/// Candidate index only: a bit conveys no admission, current record, or owner
/// generation. The move-only selector owner retains it through every prepared,
/// current and noncurrent record. Writers hold GENERIC_COHORT_COMMIT_GATE_V1.
static GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1: [CohortLookupWordV1;
    GENERIC_COHORT_SELECTOR_OCCUPIED_WORD_COUNT_V1] =
    [const { CohortLookupWordV1::new(0) }; GENERIC_COHORT_SELECTOR_OCCUPIED_WORD_COUNT_V1];

// The summary indexes nonempty words. Writers hold the same commit gate as
// the leaf writers. A bit only locates candidates for exact revalidation.
static GENERIC_COHORT_SELECTOR_OCCUPIED_GROUPS_V1: CohortLookupWordV1 = CohortLookupWordV1::new(0);
const _: () = assert!(GENERIC_COHORT_SELECTOR_OCCUPIED_WORD_COUNT_V1 <= u64::BITS as usize);

struct OccupiedSelectorCandidatesV1<'a> {
    words: &'a [CohortLookupWordV1],
    groups: u64,
    base: usize,
    pending: u64,
}

impl<'a> OccupiedSelectorCandidatesV1<'a> {
    fn new(words: &'a [CohortLookupWordV1], groups: &CohortLookupWordV1) -> Self {
        Self {
            words,
            groups: groups.load(Ordering::Acquire),
            base: 0,
            pending: 0,
        }
    }
}

fn occupied_selector_candidates() -> OccupiedSelectorCandidatesV1<'static> {
    OccupiedSelectorCandidatesV1::new(
        &GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1,
        &GENERIC_COHORT_SELECTOR_OCCUPIED_GROUPS_V1,
    )
}

impl Iterator for OccupiedSelectorCandidatesV1<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        loop {
            if self.pending != 0 {
                let bit = self.pending.trailing_zeros() as usize;
                self.pending &= self.pending - 1;
                return Some(self.base + bit);
            }
            if self.groups == 0 {
                return None;
            }
            let word = self.groups.trailing_zeros() as usize;
            self.groups &= self.groups - 1;
            self.base = word * u64::BITS as usize;
            self.pending = self.words[word].load(Ordering::Acquire);
        }
    }
}

static GENERIC_COHORT_COMMIT_GATE_V1: Mutex<()> = Mutex::new(());
static GENERIC_COHORT_COMMIT_RECORD_GENERATION_V1: AtomicU64 = AtomicU64::new(1);

/// Copy the immutable record under a shared guard, then release that guard
/// before integrity hashing or any other read-only revalidation. Published
/// slots are never written while their record word is selector-current, so an
/// IRQ-side admission reader may safely nest this shared acquisition.
#[inline]
fn copy_generic_cohort_commit_record_v1(
    slot: &GenericCohortCommitRecordSlotV1,
) -> Option<GenericCohortCommitRecordV1> {
    project_stored_cohort_record(slot, None, false, |value| *value)
}

/// Read only the fields requested by a pure projection under the shared
/// guard. Snapshot the full record only for an uncached integrity check.
#[inline]
fn project_stored_cohort_record<T>(
    slot: &GenericCohortCommitRecordSlotV1,
    word: Option<u64>,
    check_integrity: bool,
    project: impl Fn(&GenericCohortCommitRecordV1) -> T,
) -> Option<T> {
    let uncached = {
        let guard = slot.record.read();
        let stored = guard.as_ref()?;
        if word.is_some_and(|expected| expected != stored.value.record_word) {
            return None;
        }
        if !check_integrity {
            return Some(project(&stored.value));
        }
        // The read guard holds the count still. The comparison is repeated
        // only after a write guard was issued for this payload.
        let write_guards = slot.record.write_guards.load(Ordering::Acquire);
        if slot.record.compared_at_write_guards.load(Ordering::Acquire) == write_guards {
            return Some(project(&stored.value));
        }
        if stored.verified.as_deref() == Some(&stored.value) {
            slot.record
                .compared_at_write_guards
                .store(write_guards, Ordering::Release);
            return Some(project(&stored.value));
        }
        stored.value
    };
    CURRENT_ADMISSION_INTEGRITY_CACHE_V1
        .verifies(&uncached)
        .then(|| project(&uncached))
}

/// A record payload may be replaced only while no selector resolves to the
/// same physical slot. Callers hold the generic commit gate plus the exact
/// reservation-bound move-only prepared or retirement authority, so this
/// fence is stable through the immediately following write.
#[inline]
fn generic_cohort_commit_record_slot_is_noncurrent_exact_v1(
    record_slot: usize,
    record_word: u64,
) -> bool {
    record_word != GENERIC_COHORT_COMMIT_RECORD_FREE_V1
        && decode_generic_cohort_record_slot(record_word) == Some(record_slot)
        && GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot]
            .reservation_word
            .load(Ordering::Acquire)
            == record_word
        && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1
            .iter()
            .all(|selector| {
                decode_generic_cohort_record_slot(selector.load(Ordering::Acquire))
                    != Some(record_slot)
            })
}

#[cfg(test)]
static GENERIC_COHORT_N2_SELECTOR_CAS_LOSS_ONCE_V1: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
struct GenericCohortN2SelectorCasLossArmV1;

#[cfg(test)]
impl GenericCohortN2SelectorCasLossArmV1 {
    fn consumed(&self) -> bool {
        GENERIC_COHORT_N2_SELECTOR_CAS_LOSS_ONCE_V1.load(Ordering::Acquire) == 0
    }
}

#[cfg(test)]
impl Drop for GenericCohortN2SelectorCasLossArmV1 {
    fn drop(&mut self) {
        GENERIC_COHORT_N2_SELECTOR_CAS_LOSS_ONCE_V1.store(0, Ordering::Release);
    }
}

#[cfg(test)]
fn arm_generic_cohort_n2_selector_cas_loss_once_for_test() -> GenericCohortN2SelectorCasLossArmV1 {
    assert_eq!(
        GENERIC_COHORT_N2_SELECTOR_CAS_LOSS_ONCE_V1.compare_exchange(
            0,
            1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ),
        Ok(0),
        "N=2 selector CAS-loss hook must be armed once"
    );
    GenericCohortN2SelectorCasLossArmV1
}

#[cfg(test)]
struct GenericCohortSelectorWordRestoreV1<'a> {
    selector: &'a CohortLookupWordV1,
    expected: u64,
}

#[cfg(test)]
impl Drop for GenericCohortSelectorWordRestoreV1<'_> {
    fn drop(&mut self) {
        self.selector.store(self.expected, Ordering::Release);
    }
}

#[cfg(test)]
fn inject_generic_cohort_n2_selector_cas_loss_once_for_test<const N: usize>(
    selector: &CohortLookupWordV1,
    expected: u64,
) -> Option<GenericCohortSelectorWordRestoreV1<'_>> {
    if N != 2
        || GENERIC_COHORT_N2_SELECTOR_CAS_LOSS_ONCE_V1
            .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return None;
    }
    selector.store(!expected, Ordering::Release);
    Some(GenericCohortSelectorWordRestoreV1 { selector, expected })
}

fn decode_generic_cohort_record_slot(record_word: u64) -> Option<usize> {
    let encoded = record_word & GENERIC_COHORT_COMMIT_RECORD_SLOT_MASK_V1;
    if encoded == 0 {
        return None;
    }
    usize::try_from(encoded - 1)
        .ok()
        .filter(|slot| *slot < abi::proc::PID_SLOT_COUNT_V1)
}

fn decode_generic_cohort_record_epoch(record_word: u64) -> Option<u64> {
    let epoch = record_word >> GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1;
    (epoch != 0).then_some(epoch)
}

fn generic_cohort_predecessor_is_structurally_exact(
    record_word: u64,
    selector_generation: u64,
    predecessor_record_word: u64,
    predecessor_commit_epoch: u64,
) -> bool {
    if predecessor_record_word == GENERIC_COHORT_COMMIT_RECORD_FREE_V1 {
        return predecessor_commit_epoch == 0;
    }
    let Some(record_slot) = decode_generic_cohort_record_slot(record_word) else {
        return false;
    };
    let Some(predecessor_slot) = decode_generic_cohort_record_slot(predecessor_record_word) else {
        return false;
    };
    let Some(predecessor_generation) = decode_generic_cohort_record_epoch(predecessor_record_word)
    else {
        return false;
    };
    predecessor_commit_epoch != 0
        && predecessor_record_word != record_word
        && predecessor_slot != record_slot
        && predecessor_generation < selector_generation
}

fn record_for_word(record_word: u64) -> Option<GenericCohortCommitRecordV1> {
    read_cohort_record(record_word, false, |value| *value)
}

fn read_cohort_record<T>(
    record_word: u64,
    check_integrity: bool,
    project: impl Fn(&GenericCohortCommitRecordV1) -> T,
) -> Option<T> {
    let slot = decode_generic_cohort_record_slot(record_word)?;
    let record_slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[slot];
    if record_slot.reservation_word.load(Ordering::Acquire) != record_word {
        return None;
    }
    let result =
        project_stored_cohort_record(record_slot, Some(record_word), check_integrity, project)?;
    (record_slot.reservation_word.load(Ordering::Acquire) == record_word).then_some(result)
}

/// Reconstruct the exact typed receipt from the retained authoritative record.
///
/// The writer-gated bounded scan rejects prepared records and ambiguity rather
/// than selecting a first match.  Receipt lifetime follows only the exact
/// retained record: selector replacement, close, or poison cannot revoke it,
/// while exact record retirement does.
pub(crate) fn recover_generic_cohort_commit_receipt_exact<const N: usize>(
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
) -> Option<GenericCohortCommitReceiptV1<N>> {
    if !generic_cohort_receipt_request_is_bounded::<N>(selector_identity) {
        return None;
    }
    let gate = acquire_generic_cohort_commit_gate_custody();
    recover_generic_cohort_commit_receipt_under_gate_exact(
        &gate,
        selector_identity,
        commit_identity,
    )
}

fn generic_cohort_receipt_request_is_bounded<const N: usize>(
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
) -> bool {
    N != 0
        && N <= MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
        && usize::from(selector_identity.cell())
            < GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1.len()
        && selector_identity.owner_generation() != 0
}

/// The same exact receipt recovery under the cohort gate a selector-closing
/// exit already retains; it never re-takes the gate.
pub(crate) fn recover_generic_cohort_commit_receipt_under_gate_exact<const N: usize>(
    _gate: &GenericCohortCommitGateCustodyV1,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
) -> Option<GenericCohortCommitReceiptV1<N>> {
    let selector_cell = usize::from(selector_identity.cell());
    if !generic_cohort_receipt_request_is_bounded::<N>(selector_identity) {
        return None;
    }
    if GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[selector_cell].load(Ordering::Acquire)
        != selector_identity.owner_generation()
    {
        return None;
    }
    let mut recovered = None;
    for slot_index in published_receipt_slots() {
        let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[slot_index];
        let record_word = slot.reservation_word.load(Ordering::Acquire);
        if record_word == GENERIC_COHORT_COMMIT_RECORD_FREE_V1 {
            return None;
        }
        let Some(record) = copy_generic_cohort_commit_record_v1(slot) else {
            return None;
        };
        if record.selector_identity != selector_identity {
            continue;
        }
        if record.commit_epoch != commit_identity.commit_epoch()
            || record.participant_count != commit_identity.participant_count()
            || record.admission_set_digest != commit_identity.participant_digest()
            || record.auxiliary_digest != commit_identity.auxiliary_digest()
        {
            continue;
        }
        if record.record_word != record_word
            || decode_generic_cohort_record_slot(record_word) != Some(slot_index)
            || receipt_materialization_state(slot_index)
                != GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1
        {
            return None;
        }
        let receipt = record.commit_receipt_exact::<N>()?;
        if receipt.commit_identity() != commit_identity
            || !receipt.integrity_is_exact()
            || recovered.replace(receipt).is_some()
        {
            return None;
        }
    }
    recovered
}

pub(crate) fn reserve_execution_generation_selector_owner_exact(
    cell: u16,
) -> Result<ExecutionGenerationSelectorOwnerV1, GenerationCohortValidationErrorV1> {
    let cell_index = usize::from(cell);
    if cell_index >= abi::proc::PID_SLOT_COUNT_V1 {
        return Err(GenerationCohortValidationErrorV1::SelectorIdentityInvalid);
    }
    let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
    if GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell_index].load(Ordering::Acquire) != 0
        || GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell_index].load(Ordering::Acquire) != 0
        || GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[cell_index].load(Ordering::Acquire) != 0
        || GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1
            .iter()
            .filter_map(copy_generic_cohort_commit_record_v1)
            .any(|record| usize::from(record.selector_identity.cell()) == cell_index)
    {
        return Err(GenerationCohortValidationErrorV1::CommitRecordBusy);
    }
    let owner_generation =
        allocate_nonwrapping_epoch(&GENERIC_COHORT_SELECTOR_OWNER_GENERATION_ALLOCATOR_V1)
            .ok_or(GenerationCohortValidationErrorV1::CommitRecordBusy)?;
    let identity = ExecutionGenerationSelectorCellIdentityV1::try_new(cell, owner_generation)
        .ok_or(GenerationCohortValidationErrorV1::SelectorIdentityInvalid)?;
    GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell_index]
        .compare_exchange(0, owner_generation, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| GenerationCohortValidationErrorV1::CommitRecordBusy)?;
    // No prepare/publication can use this owner before it is returned. The
    // existing gate serializes every bit writer, including same-word owners.
    let occupied = &GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1[cell_index / u64::BITS as usize];
    let mask = 1u64 << (cell_index % u64::BITS as usize);
    let before = occupied.load(Ordering::Relaxed);
    if before & mask != 0 {
        unpublished_generation_owner_fail_stop();
    }
    occupied.store(before | mask, Ordering::Release);
    if before == 0 {
        GENERIC_COHORT_SELECTOR_OCCUPIED_GROUPS_V1
            .fetch_or(1 << (cell_index / u64::BITS as usize), Ordering::Release);
    }
    Ok(ExecutionGenerationSelectorOwnerV1 {
        identity,
        active: true,
    })
}

impl Drop for ExecutionGenerationSelectorOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        let cell = usize::from(self.identity.cell());
        if GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].load(Ordering::Acquire) != 0
            || GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[cell].load(Ordering::Acquire) != 0
            || GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1
                .iter()
                .filter_map(copy_generic_cohort_commit_record_v1)
                .any(|record| record.selector_identity == self.identity)
            || GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell]
                .compare_exchange(
                    self.identity.owner_generation(),
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        // Current, prepared and retained records were checked before the exact
        // owner CAS. Keep the gate until clearing its bit so a successor cannot
        // reserve this cell between that CAS and the index update.
        let occupied = &GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1[cell / u64::BITS as usize];
        let mask = 1u64 << (cell % u64::BITS as usize);
        let before = occupied.load(Ordering::Relaxed);
        if before & mask == 0 {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        occupied.store(before & !mask, Ordering::Release);
        if before == mask {
            GENERIC_COHORT_SELECTOR_OCCUPIED_GROUPS_V1
                .fetch_and(!(1 << (cell / u64::BITS as usize)), Ordering::Release);
        }
        self.active = false;
    }
}

/// Policy-free, caller-prepared selector custody. The caller identifies a
/// selector cell and its owner generation; the kernel allocates the
/// nonwrapping selector generation, snapshots the old word/epoch, retains the
/// old payload, and preallocates exactly one terminal record slot.
#[must_use = "prepared selector must bind one cohort or roll back"]
pub(crate) struct PreparedExecutionGenerationSelectorV1 {
    record_slot: usize,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    selector_generation: u64,
    record_word: u64,
    expected_current_word: u64,
    expected_current_epoch: u64,
    before_retained_len: u16,
    before_retained_bytes: [u8; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1],
    before_digest: [u8; 32],
    active: bool,
}

pub(crate) fn prepare_execution_generation_selector_exact(
    selector_owner: &ExecutionGenerationSelectorOwnerV1,
) -> Result<PreparedExecutionGenerationSelectorV1, GenerationCohortValidationErrorV1> {
    if !selector_owner.active {
        return Err(GenerationCohortValidationErrorV1::SelectorIdentityInvalid);
    }
    let selector_identity = selector_owner.identity;
    let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
    let selector_cell = usize::from(selector_identity.cell());
    let selector_owner_generation = &GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[selector_cell];
    let observed_owner = selector_owner_generation.load(Ordering::Acquire);
    if observed_owner != selector_identity.owner_generation() {
        return Err(GenerationCohortValidationErrorV1::SelectorIdentityInvalid);
    }
    let prepared_count =
        GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell].load(Ordering::Acquire);
    let next_prepared_count = prepared_count
        .checked_add(1)
        .ok_or(GenerationCohortValidationErrorV1::CommitRecordBusy)?;
    GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
        .store(next_prepared_count, Ordering::Release);

    let record_slot = (0..GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1.len())
        .find(|&index| {
            let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[index];
            slot.reservation_word.load(Ordering::Acquire) == GENERIC_COHORT_COMMIT_RECORD_FREE_V1
                && receipt_materialization_state(index) == GENERIC_COHORT_RECEIPT_STATE_FREE_V1
                && copy_generic_cohort_commit_record_v1(slot).is_none()
        })
        .ok_or_else(|| {
            GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
                .fetch_sub(1, Ordering::AcqRel);
            GenerationCohortValidationErrorV1::CommitRecordBusy
        })?;
    let selector_generation = allocate_nonwrapping_epoch(
        &GENERIC_COHORT_COMMIT_RECORD_GENERATION_V1,
    )
    .ok_or_else(|| {
        GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell].fetch_sub(1, Ordering::AcqRel);
        GenerationCohortValidationErrorV1::CommitRecordBusy
    })?;
    if selector_generation > (u64::MAX >> GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1) {
        GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell].fetch_sub(1, Ordering::AcqRel);
        return Err(GenerationCohortValidationErrorV1::CommitRecordBusy);
    }
    let record_word = (selector_generation << GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1)
        | u64::try_from(record_slot + 1).map_err(|_| {
            GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
                .fetch_sub(1, Ordering::AcqRel);
            GenerationCohortValidationErrorV1::CommitRecordBusy
        })?;
    let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot];
    slot.reservation_word
        .compare_exchange(
            GENERIC_COHORT_COMMIT_RECORD_FREE_V1,
            record_word,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .map_err(|_| {
            GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
                .fetch_sub(1, Ordering::AcqRel);
            GenerationCohortValidationErrorV1::CommitRecordBusy
        })?;
    set_receipt_materialization_state(record_slot, GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1);

    let expected_current_word =
        GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[selector_cell].load(Ordering::Acquire);
    let (expected_current_epoch, before_retained_bytes, before_retained_len, before_digest) =
        if expected_current_word == 0 {
            let mut bytes = [0; GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1];
            let marker = b"kagiroi.generic-cohort-record.empty.v1";
            bytes[..marker.len()].copy_from_slice(marker);
            (
                0,
                bytes,
                u16::try_from(marker.len()).unwrap_or(0),
                Sha256::digest(marker).into(),
            )
        } else {
            let Some(previous) = record_for_word(expected_current_word) else {
                set_receipt_materialization_state(
                    record_slot,
                    GENERIC_COHORT_RECEIPT_STATE_FREE_V1,
                );
                slot.reservation_word
                    .store(GENERIC_COHORT_COMMIT_RECORD_FREE_V1, Ordering::Release);
                GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
                    .fetch_sub(1, Ordering::AcqRel);
                return Err(GenerationCohortValidationErrorV1::SelectorStateChanged);
            };
            if previous.selector_identity != selector_identity
                || decode_generic_cohort_record_epoch(expected_current_word)
                    != Some(previous.selector_generation)
            {
                set_receipt_materialization_state(
                    record_slot,
                    GENERIC_COHORT_RECEIPT_STATE_FREE_V1,
                );
                slot.reservation_word
                    .store(GENERIC_COHORT_COMMIT_RECORD_FREE_V1, Ordering::Release);
                GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[selector_cell]
                    .fetch_sub(1, Ordering::AcqRel);
                return Err(GenerationCohortValidationErrorV1::SelectorIdentityInvalid);
            }
            (
                previous.commit_epoch,
                previous.after_retained_bytes,
                previous.after_retained_len,
                previous.after_digest,
            )
        };
    Ok(PreparedExecutionGenerationSelectorV1 {
        record_slot,
        selector_identity,
        selector_generation,
        record_word,
        expected_current_word,
        expected_current_epoch,
        before_retained_len,
        before_retained_bytes,
        before_digest,
        active: true,
    })
}

impl PreparedExecutionGenerationSelectorV1 {
    fn remains_unbound_exact(&self) -> bool {
        self.active
            && GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1
                [usize::from(self.selector_identity.cell())]
            .load(Ordering::Acquire)
                == self.selector_identity.owner_generation()
            && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())]
                .load(Ordering::Acquire)
                == self.expected_current_word
            && GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot]
                .reservation_word
                .load(Ordering::Acquire)
                == self.record_word
            && receipt_materialization_state(self.record_slot)
                == GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1
            && copy_generic_cohort_commit_record_v1(
                &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot],
            )
            .is_none()
    }

    fn bind_exact<const N: usize>(
        self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        admissions: [ExecutionGenerationAdmissionBindingV1; N],
    ) -> Result<PreparedOpaqueCohortCommitRecordV1<N>, Self> {
        self.bind_exact_with_image_predecessor(commit_identity, admissions, None)
    }

    fn bind_exact_with_image_predecessor<const N: usize>(
        mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        admissions: [ExecutionGenerationAdmissionBindingV1; N],
        predecessor: Option<&ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>>,
    ) -> Result<PreparedOpaqueCohortCommitRecordV1<N>, Self> {
        let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        if !self.remains_unbound_exact()
            || predecessor.is_some_and(|old| !old.matches_image_successor_exact(&self, &admissions))
        {
            return Err(self);
        }
        if GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1
            .iter()
            .filter_map(copy_generic_cohort_commit_record_v1)
            .any(|record| {
                // The only exception is this retained, move-only predecessor
                // authority on the same selector. Ordinary registration and
                // every other retained record retain the exact conflict rule.
                predecessor.is_none_or(|old| record.record_word != old.record_word)
                    && admissions
                        .iter()
                        .any(|admission| record.conflicts_with(admission.identity()))
            })
        {
            return Err(self);
        }
        let Some(record) =
            GenericCohortCommitRecordV1::from_exact(&self, commit_identity, admissions)
        else {
            return Err(self);
        };
        let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot];
        if !generic_cohort_commit_record_slot_is_noncurrent_exact_v1(
            self.record_slot,
            self.record_word,
        ) {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        // from_exact validated every field of this immutable publication.
        // Allocate before acquiring the slot write guard.
        let verified = alloc::boxed::Box::try_new(record).ok();
        publish_cohort_record_member_pids(self.record_slot, &record);
        *slot.record.write() = Some(StoredCohortRecordV1 {
            value: record,
            verified,
        });
        let retirement_authorities =
            core::array::from_fn(|ordinal| ExecutionGenerationRuntimeRetirementAuthorityV1 {
                record_slot: self.record_slot,
                selector_identity: self.selector_identity,
                record_word: self.record_word,
                commit_epoch: commit_identity.commit_epoch(),
                admission_set_digest: commit_identity.participant_digest(),
                identity: admissions[ordinal].identity(),
                endpoint_set_digest: admissions[ordinal].endpoint_set_digest(),
                ordinal: u8::try_from(ordinal)
                    .unwrap_or_else(|_| unpublished_generation_owner_fail_stop()),
                participant_count: u8::try_from(N)
                    .unwrap_or_else(|_| unpublished_generation_owner_fail_stop()),
                active: true,
            });
        let retirement_authority_set = ExecutionGenerationRuntimeRetirementAuthoritySetV1 {
            selector_identity: self.selector_identity,
            record_word: self.record_word,
            commit_identity,
            authorities: Some(retirement_authorities),
            active: true,
        };
        if GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[usize::from(self.selector_identity.cell())]
            .fetch_sub(1, Ordering::AcqRel)
            == 0
        {
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
        Ok(PreparedOpaqueCohortCommitRecordV1 {
            record_slot: self.record_slot,
            selector_identity: self.selector_identity,
            record_word: self.record_word,
            expected_current_word: self.expected_current_word,
            expected_current_epoch: self.expected_current_epoch,
            commit_identity,
            admissions,
            retirement_authority_set: Some(retirement_authority_set),
            active: true,
        })
    }

    fn rollback_unbound_exact_infallible(&mut self) {
        if !self.active {
            return;
        }
        let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot];
        if slot.reservation_word.load(Ordering::Acquire) != self.record_word
            || receipt_materialization_state(self.record_slot)
                != GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1
            || copy_generic_cohort_commit_record_v1(slot).is_some()
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        set_receipt_materialization_state(self.record_slot, GENERIC_COHORT_RECEIPT_STATE_FREE_V1);
        slot.reservation_word
            .store(GENERIC_COHORT_COMMIT_RECORD_FREE_V1, Ordering::Release);
        if GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[usize::from(self.selector_identity.cell())]
            .fetch_sub(1, Ordering::AcqRel)
            == 0
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
    }
}

impl Drop for PreparedExecutionGenerationSelectorV1 {
    fn drop(&mut self) {
        self.rollback_unbound_exact_infallible();
    }
}

#[must_use = "prepared generic cohort record must publish, poison-retain, or roll back"]
struct PreparedOpaqueCohortCommitRecordV1<const N: usize> {
    record_slot: usize,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    expected_current_word: u64,
    expected_current_epoch: u64,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    admissions: [ExecutionGenerationAdmissionBindingV1; N],
    retirement_authority_set: Option<ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>>,
    active: bool,
}

impl<const N: usize> PreparedOpaqueCohortCommitRecordV1<N> {
    #[cfg(any(test, target_arch = "aarch64"))]
    fn authority_observation_exact(&self) -> Option<ExecutionGenerationCohortRecordObservationV1> {
        if !self.retained_exact()
            || decode_generic_cohort_record_slot(self.record_word) != Some(self.record_slot)
        {
            return None;
        }
        read_cohort_record(
            self.record_word,
            true,
            ExecutionGenerationCohortRecordObservationV1::from_verified_record,
        )
    }

    fn retained_exact(&self) -> bool {
        self.active
            && GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1
                [usize::from(self.selector_identity.cell())]
            .load(Ordering::Acquire)
                == self.selector_identity.owner_generation()
            && GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot]
                .reservation_word
                .load(Ordering::Acquire)
                == self.record_word
            && receipt_materialization_state(self.record_slot)
                == GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1
            && copy_generic_cohort_commit_record_v1(
                &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot],
            )
            .is_some_and(|record| {
                record.matches_exact(
                    self.selector_identity,
                    self.record_word,
                    self.expected_current_word,
                    self.expected_current_epoch,
                    self.commit_identity,
                    &self.admissions,
                )
            })
    }

    fn remains_exact(&self) -> bool {
        let selector_cell = usize::from(self.selector_identity.cell());
        let candidate = record_for_word(self.record_word);
        let previous_is_exact = if self.expected_current_word == 0 {
            self.expected_current_epoch == 0
                && candidate.is_some_and(|candidate| {
                    let retained_len = usize::from(candidate.before_retained_len);
                    if retained_len == 0 || retained_len > candidate.before_retained_bytes.len() {
                        return false;
                    }
                    let digest: [u8; 32] =
                        Sha256::digest(&candidate.before_retained_bytes[..retained_len]).into();
                    candidate.before_digest == digest
                })
        } else {
            record_for_word(self.expected_current_word)
                .zip(candidate)
                .is_some_and(|(previous, candidate)| {
                    previous.selector_identity == self.selector_identity
                        && previous.commit_epoch == self.expected_current_epoch
                        && previous.after_retained_len == candidate.before_retained_len
                        && previous.after_digest == candidate.before_digest
                        && previous.after_retained_bytes == candidate.before_retained_bytes
                })
        };
        self.retained_exact()
            && previous_is_exact
            && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[selector_cell].load(Ordering::Acquire)
                == self.expected_current_word
    }

    fn publish_one_selector_cas(mut self) -> Result<PublishedOpaqueCohortCommitRecordV1<N>, Self> {
        if !self.remains_exact() {
            return Err(self);
        }
        #[cfg(test)]
        let selector_cas_loss_restore = inject_generic_cohort_n2_selector_cas_loss_once_for_test::<N>(
            &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())],
            self.expected_current_word,
        );
        if GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())]
            .compare_exchange(
                self.expected_current_word,
                self.record_word,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            #[cfg(test)]
            drop(selector_cas_loss_restore);
            return Err(self);
        }
        #[cfg(test)]
        drop(selector_cas_loss_restore);
        set_receipt_materialization_state(
            self.record_slot,
            GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1,
        );
        let retirement_authority_set = self
            .retirement_authority_set
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        self.active = false;
        Ok(PublishedOpaqueCohortCommitRecordV1 {
            record_slot: self.record_slot,
            selector_identity: self.selector_identity,
            record_word: self.record_word,
            commit_identity: self.commit_identity,
            admissions: self.admissions,
            retirement_authority_set: Some(retirement_authority_set),
            active: true,
        })
    }

    fn rollback_exact_infallible(&mut self) {
        if !self.active {
            return;
        }
        let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot];
        if slot.reservation_word.load(Ordering::Acquire) != self.record_word
            || receipt_materialization_state(self.record_slot)
                != GENERIC_COHORT_RECEIPT_STATE_PREPARED_V1
            || !generic_cohort_commit_record_slot_is_noncurrent_exact_v1(
                self.record_slot,
                self.record_word,
            )
            || copy_generic_cohort_commit_record_v1(slot).is_none_or(|record| {
                !record.matches_exact(
                    self.selector_identity,
                    self.record_word,
                    self.expected_current_word,
                    self.expected_current_epoch,
                    self.commit_identity,
                    &self.admissions,
                )
            })
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        let authority_set = self
            .retirement_authority_set
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        authority_set.cancel_before_publication_infallible(
            self.selector_identity,
            self.record_word,
            self.commit_identity,
        );
        let retired = slot.record.write().take();
        drop(retired);
        set_receipt_materialization_state(self.record_slot, GENERIC_COHORT_RECEIPT_STATE_FREE_V1);
        slot.reservation_word
            .store(GENERIC_COHORT_COMMIT_RECORD_FREE_V1, Ordering::Release);
        self.active = false;
    }
}

impl<const N: usize> Drop for PreparedOpaqueCohortCommitRecordV1<N> {
    fn drop(&mut self) {
        self.rollback_exact_infallible();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PublishedExecutionGenerationCommitAuthorityV1<const N: usize> {
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    admission_set_digest: [u8; 32],
    active: bool,
}

impl<const N: usize> PublishedExecutionGenerationCommitAuthorityV1<N> {
    fn consume_runtime_handoff_exact(
        mut self,
        expected_commit: ExecutionGenerationCohortCommitIdentityV1<N>,
        expected_record_word: u64,
    ) {
        if !self.active
            || self.commit_identity != expected_commit
            || self.record_word != expected_record_word
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
    }
}

impl<const N: usize> Drop for PublishedExecutionGenerationCommitAuthorityV1<N> {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

#[must_use = "published commit record must enter runtime custody or poison-retain"]
struct PublishedOpaqueCohortCommitRecordV1<const N: usize> {
    record_slot: usize,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    admissions: [ExecutionGenerationAdmissionBindingV1; N],
    retirement_authority_set: Option<ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>>,
    active: bool,
}

impl<const N: usize> PublishedOpaqueCohortCommitRecordV1<N> {
    fn retained_exact(&self) -> bool {
        self.active
            && GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot]
                .reservation_word
                .load(Ordering::Acquire)
                == self.record_word
            && receipt_materialization_state(self.record_slot)
                == GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1
            && copy_generic_cohort_commit_record_v1(
                &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot],
            )
            .is_some_and(|record| {
                record.record_word == self.record_word
                    && record.selector_identity == self.selector_identity
                    && record.commit_epoch == self.commit_identity.commit_epoch()
                    && record.admission_set_digest == self.commit_identity.participant_digest()
                    && record.auxiliary_digest == self.commit_identity.auxiliary_digest()
                    && record.immutable_integrity_is_exact()
                    && record.admissions[..N].iter().copied().eq(self
                        .admissions
                        .iter()
                        .copied()
                        .map(Some))
            })
    }

    fn remains_current_exact(&self) -> bool {
        self.retained_exact()
            && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())]
                .load(Ordering::Acquire)
                == self.record_word
    }

    /// Project the immutable receipt while the caller still owns the generic
    /// cohort writer gate. This avoids reacquiring that gate after
    /// architecture-local retained guards have crossed the selector CAS.
    fn commit_receipt_under_writer_gate_exact(&self) -> Option<GenericCohortCommitReceiptV1<N>> {
        if !self.active
            || GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())]
                .load(Ordering::Acquire)
                != self.record_word
            || GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot]
                .reservation_word
                .load(Ordering::Acquire)
                != self.record_word
            || receipt_materialization_state(self.record_slot)
                != GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1
        {
            return None;
        }
        let record = copy_generic_cohort_commit_record_v1(
            &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[self.record_slot],
        )?;
        let receipt = record.commit_receipt_exact::<N>()?;
        (receipt.selector_identity() == self.selector_identity
            && receipt.record_word() == self.record_word
            && receipt.commit_identity() == self.commit_identity
            && receipt.admissions() == self.admissions
            && receipt.integrity_is_exact())
        .then_some(receipt)
    }

    /// Consume the only published-record owner while moving its two runtime
    /// authorities out together. No shared reference can mint a second handoff.
    fn enter_runtime_custody_under_writer_gate_infallible(
        mut self,
    ) -> (
        PublishedExecutionGenerationCommitAuthorityV1<N>,
        ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
    ) {
        if !self.remains_current_exact() {
            core::mem::forget(self);
            unpublished_generation_owner_fail_stop();
        }
        let retirement_authority_set = self
            .retirement_authority_set
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        if !retirement_authority_set.matches_exact(
            self.record_slot,
            self.selector_identity,
            self.record_word,
            self.commit_identity,
            &self.admissions,
        ) {
            core::mem::forget(retirement_authority_set);
            core::mem::forget(self);
            unpublished_generation_owner_fail_stop();
        }
        let handoff_authority = PublishedExecutionGenerationCommitAuthorityV1 {
            commit_identity: self.commit_identity,
            selector_identity: self.selector_identity,
            record_word: self.record_word,
            admission_set_digest: self.commit_identity.participant_digest(),
            active: true,
        };
        self.active = false;
        (handoff_authority, retirement_authority_set)
    }
}

impl<const N: usize> Drop for PublishedOpaqueCohortCommitRecordV1<N> {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// Move-only authority for retiring one exact runtime generation.
///
/// The common mechanism creates the complete authority array while the cohort
/// is still hidden, keeps it unreachable inside the prepared cohort, and only
/// moves it to runtime after the selector CAS. A record-table scan can never
/// mint this authority.
#[must_use = "runtime retirement authority must remain with its exact generation"]
pub(crate) struct ExecutionGenerationRuntimeRetirementAuthorityV1 {
    record_slot: usize,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    commit_epoch: u64,
    admission_set_digest: [u8; 32],
    identity: UnpublishedGenerationIdentityV1,
    endpoint_set_digest: [u8; 32],
    ordinal: u8,
    participant_count: u8,
    active: bool,
}

impl ExecutionGenerationRuntimeRetirementAuthorityV1 {
    pub(crate) const fn identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }

    fn matches_exact(
        &self,
        record_slot: usize,
        selector_identity: ExecutionGenerationSelectorCellIdentityV1,
        record_word: u64,
        commit_epoch: u64,
        admission_set_digest: [u8; 32],
        identity: UnpublishedGenerationIdentityV1,
        endpoint_set_digest: [u8; 32],
        ordinal: usize,
        participant_count: usize,
    ) -> bool {
        self.active
            && self.record_slot == record_slot
            && self.selector_identity == selector_identity
            && self.record_word == record_word
            && self.commit_epoch == commit_epoch
            && self.admission_set_digest == admission_set_digest
            && self.identity == identity
            && self.endpoint_set_digest == endpoint_set_digest
            && usize::from(self.ordinal) == ordinal
            && usize::from(self.participant_count) == participant_count
    }

    fn cancel_before_publication_infallible<const N: usize>(
        mut self,
        selector_identity: ExecutionGenerationSelectorCellIdentityV1,
        record_word: u64,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !self.active
            || self.selector_identity != selector_identity
            || self.record_word != record_word
            || self.commit_epoch != commit_identity.commit_epoch()
            || self.admission_set_digest != commit_identity.participant_digest()
            || self.participant_count != commit_identity.participant_count()
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn into_retirement_permit_infallible(mut self) -> ExecutionGenerationRetirementPermitV1 {
        if !self.active {
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
        ExecutionGenerationRetirementPermitV1 {
            record_slot: self.record_slot,
            selector_identity: self.selector_identity,
            record_word: self.record_word,
            identity: self.identity,
            endpoint_set_digest: self.endpoint_set_digest,
            ordinal: self.ordinal,
            participant_count: self.participant_count,
            active: true,
        }
    }
}

impl Drop for ExecutionGenerationRuntimeRetirementAuthorityV1 {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// Non-decomposable runtime retirement authority for one complete N-member
/// cohort. Individual participant authorities never cross this wrapper.
#[must_use = "the complete retirement authority set must remain with its runtime cohort"]
pub(crate) struct ExecutionGenerationRuntimeRetirementAuthoritySetV1<const N: usize> {
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    authorities: Option<[ExecutionGenerationRuntimeRetirementAuthorityV1; N]>,
    active: bool,
}

impl<const N: usize> ExecutionGenerationRuntimeRetirementAuthoritySetV1<N> {
    pub(crate) fn identities(&self) -> [UnpublishedGenerationIdentityV1; N] {
        self.authorities
            .as_ref()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
            .each_ref()
            .map(ExecutionGenerationRuntimeRetirementAuthorityV1::identity)
    }

    fn matches_exact(
        &self,
        record_slot: usize,
        selector_identity: ExecutionGenerationSelectorCellIdentityV1,
        record_word: u64,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        admissions: &[ExecutionGenerationAdmissionBindingV1; N],
    ) -> bool {
        self.active
            && self.selector_identity == selector_identity
            && self.record_word == record_word
            && self.commit_identity == commit_identity
            && self.authorities.as_ref().is_some_and(|authorities| {
                authorities.iter().enumerate().all(|(ordinal, authority)| {
                    authority.matches_exact(
                        record_slot,
                        selector_identity,
                        record_word,
                        commit_identity.commit_epoch(),
                        commit_identity.participant_digest(),
                        admissions[ordinal].identity(),
                        admissions[ordinal].endpoint_set_digest(),
                        ordinal,
                        N,
                    )
                })
            })
    }

    fn cancel_before_publication_infallible(
        mut self,
        selector_identity: ExecutionGenerationSelectorCellIdentityV1,
        record_word: u64,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !self.active
            || self.selector_identity != selector_identity
            || self.record_word != record_word
            || self.commit_identity != commit_identity
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        let authorities = self
            .authorities
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        for authority in authorities {
            authority.cancel_before_publication_infallible(
                selector_identity,
                record_word,
                commit_identity,
            );
        }
        self.active = false;
    }

    #[cfg(test)]
    pub(crate) const fn commit_identity(&self) -> ExecutionGenerationCohortCommitIdentityV1<N> {
        self.commit_identity
    }
}

impl ExecutionGenerationRuntimeRetirementAuthoritySetV1<1> {
    /// Called under the same commit gate as the prepared record bind. The
    /// copied identities are comparisons; only this retained authority can
    /// exempt its exact predecessor record from ordinary duplicate rejection.
    fn matches_image_successor_exact<const N: usize>(
        &self,
        selector: &PreparedExecutionGenerationSelectorV1,
        successor: &[ExecutionGenerationAdmissionBindingV1; N],
    ) -> bool {
        if N != 1
            || !self.active
            || self.selector_identity != selector.selector_identity
            || self.record_word != selector.expected_current_word
            || self.commit_identity.commit_epoch() != selector.expected_current_epoch
        {
            return false;
        }
        let Some(record_slot) = decode_generic_cohort_record_slot(self.record_word) else {
            return false;
        };
        let Some(record) = record_for_word(self.record_word) else {
            return false;
        };
        let Some(old_admission) = record.admissions[0] else {
            return false;
        };
        let old = old_admission.identity();
        let new = successor[0].identity();
        record.participant_count == 1
            && record.immutable_integrity_is_exact()
            && self.matches_exact(
                record_slot,
                self.selector_identity,
                self.record_word,
                self.commit_identity,
                &[old_admission],
            )
            && old.full_pid() == new.full_pid()
            && old.cap_table_owner_generation() == new.cap_table_owner_generation()
            && old.root() != new.root()
            && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(self.selector_identity.cell())]
                .load(Ordering::Acquire)
                == self.record_word
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// No admission, allocation, or global lookup follows the selector CAS.
    /// The caller is the prepared replacement that retained this authority
    /// and whose exact expected word was the predecessor's current word.
    #[cfg(any(test, target_arch = "aarch64"))]
    fn into_replaced_image_infallible(
        mut self,
        successor: ExecutionGenerationAdmissionBindingV1,
    ) -> RetiredExecutionImageV1 {
        let old = self.identities()[0];
        let new = successor.identity();
        if !self.active
            || old.full_pid() != new.full_pid()
            || old.root() == new.root()
            || old.cap_table_owner_generation() != new.cap_table_owner_generation()
        {
            core::mem::forget(self);
            unpublished_generation_owner_fail_stop();
        }
        let authorities = self
            .authorities
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let permits = authorities.map(
            ExecutionGenerationRuntimeRetirementAuthorityV1::into_retirement_permit_infallible,
        );
        self.active = false;
        RetiredExecutionImageV1 {
            permits: ExecutionGenerationRetirementPermitSetV1 {
                selector_identity: self.selector_identity,
                record_word: self.record_word,
                commit_identity: self.commit_identity,
                permits: Some(permits),
                active: true,
            },
            successor,
        }
    }
}

/// Exact old-image custody derived only from an actual successful selector
/// replacement. It does not authorize PID/capability/namespace/wait teardown.
/// A successor admission for the same full PID is expected, not erased.
#[must_use = "the old image must remain owned until its exact memory and gate teardown finish"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RetiredExecutionImageV1 {
    permits: ExecutionGenerationRetirementPermitSetV1<1>,
    successor: ExecutionGenerationAdmissionBindingV1,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl RetiredExecutionImageV1 {
    pub(crate) fn old_identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.permits.permits_exact()[0].identity()
    }

    pub(crate) const fn successor(&self) -> ExecutionGenerationAdmissionBindingV1 {
        self.successor
    }

    pub(crate) fn validates_old_tuple(&self, old: UnpublishedGenerationIdentityV1) -> bool {
        self.permits.active
            && self.old_identity() == old
            && old.full_pid() == self.successor.identity().full_pid()
            && old.root() != self.successor.identity().root()
            && published_execution_generation_admission_for_pid_exact(old.full_pid())
                == Some(self.successor)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn finish_after_old_image_teardown_infallible(self) {
        self.permits.retire_all_after_runtime_teardown_infallible();
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The old runtime authority is retained throughout reversible preparation.
/// This wrapper neither closes the old selector nor grants architecture
/// mutation authority. It must be paired with exact architecture writers.
#[must_use = "replacement preparation must commit or return its old runtime authority"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct PreparedImageReplacementSelectorV1<Resources, Auxiliary> {
    prepared: PreparedExecutionGenerationCohortV1<Resources, Auxiliary, 1>,
    predecessor: ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) struct CommittedImageReplacementSelectorV1<Resources, Auxiliary> {
    pub(crate) cohort: PublishedExecutionGenerationCohortV1<Resources, Auxiliary, 1>,
    pub(crate) retired: RetiredExecutionImageV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Expected per-PID cohort tags on either side of an image transfer. Shared
/// members have real VM identities but no previous tags in their own slots.
#[cfg(any(test, target_arch = "aarch64"))]
#[derive(Clone, Copy)]
pub(crate) struct ImageDomainTagsV1(Option<UnpublishedGenerationIdentityV1>);

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ImageDomainTagsV1 {
    pub(crate) fn before(old: UnpublishedGenerationIdentityV1, uncohorted: bool) -> Self {
        Self(uncohorted.then_some(old))
    }
    pub(crate) fn at(self, id: UnpublishedGenerationIdentityV1) -> (u64, u64) {
        if self.0 == Some(id) {
            (0, 0)
        } else {
            (id.root(), id.root_generation())
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Comparison evidence for per-PID runtime domains only. Memory and paging
/// retirement continue to require the owned predecessor's retirement set.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) enum ImageRuntimeBindingV1<'a> {
    Published(&'a ImageReplacementPredecessorBindingV1<'a>),
    Shared(&'a SharedMemberImageBindingV1<'a>),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) struct SharedMemberImageBindingV1<'hold> {
    old: UnpublishedGenerationIdentityV1,
    new: UnpublishedGenerationIdentityV1,
    address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    _exclusion: core::marker::PhantomData<&'hold ()>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl SharedMemberImageBindingV1<'_> {
    pub(crate) fn previous(&self) -> UnpublishedGenerationIdentityV1 {
        self.old
    }
    pub(crate) fn address(
        &self,
    ) -> crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1 {
        self.address
    }
}

#[cfg(all(kagiroi_linux_personality_active, not(test)))]
impl<'hold> SharedMemberImageBindingV1<'hold> {
    pub(super) fn from_reservation(
        reservation: &'hold crate::proc::SharedImageReservationV1,
        new: UnpublishedGenerationIdentityV1,
    ) -> core::task::Poll<Option<Self>> {
        reservation.poll_member_identity().map(|observed| {
            let (old, address) = observed?;
            (old.full_pid() == new.full_pid()
                && old.root() != new.root()
                && old.cap_table_owner_generation() == new.cap_table_owner_generation())
            .then_some(Self {
                old,
                new,
                address,
                _exclusion: core::marker::PhantomData,
            })
        })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ImageRuntimeBindingV1<'_> {
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self, Self::Shared(_))
    }
    pub(crate) fn identities_exact(
        &self,
    ) -> Option<(
        UnpublishedGenerationIdentityV1,
        UnpublishedGenerationIdentityV1,
    )> {
        match self {
            Self::Published(old) => old.identities_exact(),
            Self::Shared(member) => Some((member.old, member.new)),
        }
    }
}

#[cfg(all(kagiroi_linux_personality_active, not(test)))]
impl
    PreparedExecutionGenerationCohortV1<
        crate::proc::arch::AarchSharedImageResourcesV1,
        NoEndpointSetCohortCustodyV1<1>,
        1,
    >
{
    pub(super) fn with_shared_member_resources<T>(
        &mut self,
        operation: impl FnOnce(&mut crate::proc::arch::AarchSharedImageResourcesV1) -> T,
    ) -> Option<T> {
        if !self.remains_commit_ready_exact() {
            return None;
        }
        Some(operation(&mut self.resources.as_mut()?[0]))
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A borrowed comparison witness from the actual retained predecessor and
/// prepared successor. It neither closes readers nor grants a domain writer.
/// A domain transfer must additionally consume its real old custody and hold
/// that domain's exclusion through hidden materialization, CAS and rollback.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ImageReplacementPredecessorBindingV1<'owner> {
    predecessor: &'owner ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    successor: UnpublishedGenerationIdentityV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ImageReplacementPredecessorBindingV1<'_> {
    pub(crate) fn identities_exact(
        &self,
    ) -> Option<(
        UnpublishedGenerationIdentityV1,
        UnpublishedGenerationIdentityV1,
    )> {
        let old = self.predecessor.identities()[0];
        let new = self.successor;
        let record_slot = decode_generic_cohort_record_slot(self.predecessor.record_word)?;
        let record = record_for_word(self.predecessor.record_word)?;
        let admission = record.admissions[0]?;
        (record.participant_count == 1
            && admission.identity() == old
            && old.full_pid() == new.full_pid()
            && old.root() != new.root()
            && old.cap_table_owner_generation() == new.cap_table_owner_generation()
            && self.predecessor.matches_exact(
                record_slot,
                self.predecessor.selector_identity,
                self.predecessor.record_word,
                self.predecessor.commit_identity,
                &[admission],
            )
            && GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1
                [usize::from(self.predecessor.selector_identity.cell())]
            .load(Ordering::Acquire)
                == self.predecessor.record_word)
            .then_some((old, new))
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<1>,
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<1>,
> PreparedImageReplacementSelectorV1<Resources, Auxiliary>
{
    pub(crate) const fn commit_identity(&self) -> ExecutionGenerationCohortCommitIdentityV1<1> {
        self.prepared.commit_identity()
    }

    /// Only this owner can lend the predecessor comparison witness to its
    /// actual architecture resource/auxiliary owners. The borrowed witness
    /// cannot outlive the retained authority or be built from wire metadata.
    pub(crate) fn prepare_architecture_with<T>(
        &mut self,
        prepare: impl FnOnce(
            &mut [Resources; 1],
            &mut Auxiliary,
            &ImageReplacementPredecessorBindingV1<'_>,
        ) -> T,
    ) -> Result<T, GenerationCohortValidationErrorV1> {
        if !self.prepared.remains_commit_ready_exact() {
            return Err(GenerationCohortValidationErrorV1::SelectorStateChanged);
        }
        let binding = ImageReplacementPredecessorBindingV1 {
            predecessor: &self.predecessor,
            successor: self.prepared.expected[0],
        };
        if binding.identities_exact().is_none() {
            return Err(GenerationCohortValidationErrorV1::SelectorStateChanged);
        }
        Ok(prepare(
            self.prepared
                .resources
                .as_mut()
                .ok_or(GenerationCohortValidationErrorV1::MissingResourceCustody)?,
            self.prepared
                .auxiliary
                .as_mut()
                .ok_or(GenerationCohortValidationErrorV1::MissingResourceCustody)?,
            &binding,
        ))
    }

    pub(crate) fn replace_selector_with_materializer(
        self,
        expected: ExecutionGenerationCohortCommitIdentityV1<1>,
        materialize: impl FnOnce(
            &mut [Resources; 1],
            &mut Auxiliary,
            ExecutionGenerationCohortCommitIdentityV1<1>,
        ),
    ) -> Result<
        CommittedImageReplacementSelectorV1<Resources, Auxiliary>,
        (GenerationCohortValidationErrorV1, Self),
    > {
        let Self {
            prepared,
            predecessor,
        } = self;
        let successor = prepared
            .selector_record
            .as_ref()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
            .admissions[0];
        match prepared.commit_with_materializer(expected, materialize) {
            Ok(cohort) => Ok(CommittedImageReplacementSelectorV1 {
                cohort,
                retired: predecessor.into_replaced_image_infallible(successor),
            }),
            Err((error, prepared)) => Err((
                error,
                Self {
                    prepared,
                    predecessor,
                },
            )),
        }
    }

    pub(crate) fn rollback_replacement_before_cas(
        self,
        expected: ExecutionGenerationCohortCommitIdentityV1<1>,
        rollback: impl FnOnce(
            [Resources; 1],
            Auxiliary,
            [UnpublishedGenerationIdentityV1; 1],
        ) -> [GenerationRollbackReceiptV1; 1],
    ) -> Result<
        (
            FullyRolledBackExecutionGenerationCohortV1<1>,
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
        ),
        (GenerationCohortValidationErrorV1, Self),
    > {
        let Self {
            prepared,
            predecessor,
        } = self;
        match prepared.rollback_all_before_cas(expected, rollback) {
            Ok(receipt) => Ok((receipt, predecessor)),
            Err((error, prepared)) => Err((
                error,
                Self {
                    prepared,
                    predecessor,
                },
            )),
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Same-full-PID replacement is a separate entry, requiring the actual old
/// authority plus the actual staged resource owner. Scalar old/new tuples or
/// a second ordinary selector owner cannot enter this exception.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn prepare_image_replacement_selector_exact<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<1>,
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<1>,
>(
    participant: UnpublishedProcessGenerationV1<Resources>,
    expected: UnpublishedGenerationIdentityV1,
    auxiliary: Auxiliary,
    selector: PreparedExecutionGenerationSelectorV1,
    predecessor: ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
) -> Result<
    PreparedImageReplacementSelectorV1<Resources, Auxiliary>,
    (
        GenerationCohortValidationErrorV1,
        UnpublishedProcessGenerationV1<Resources>,
        Auxiliary,
        PreparedExecutionGenerationSelectorV1,
        ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ),
> {
    match prepare_generation_cohort_commit_with_image_predecessor(
        [participant],
        [expected],
        auxiliary,
        selector,
        Some(&predecessor),
    ) {
        Ok(prepared) => Ok(PreparedImageReplacementSelectorV1 {
            prepared,
            predecessor,
        }),
        Err((error, [participant], auxiliary, selector)) => {
            Err((error, participant, auxiliary, selector, predecessor))
        }
    }
}

impl<const N: usize> Drop for ExecutionGenerationRuntimeRetirementAuthoritySetV1<N> {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "generation retirement permit must be consumed after exact runtime teardown"]
pub(crate) struct ExecutionGenerationRetirementPermitV1 {
    record_slot: usize,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    identity: UnpublishedGenerationIdentityV1,
    endpoint_set_digest: [u8; 32],
    ordinal: u8,
    participant_count: u8,
    active: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl ExecutionGenerationRetirementPermitV1 {
    pub(crate) const fn identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn consume_after_group_teardown_infallible(mut self) {
        if !self.active {
            unpublished_generation_owner_fail_stop();
        }
        self.active = false;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl Drop for ExecutionGenerationRetirementPermitV1 {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) trait ExecutionGenerationRetirementIdentityPinV1 {
    fn revalidate_execution_generation_identity(&self) -> bool;
    fn execution_generation_full_pid(&self) -> u32;
    fn execution_generation_root(&self) -> u64;
    fn execution_generation_root_generation(&self) -> u64;
}

/// Non-decomposable teardown authority for a quiesced N-member cohort.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "the complete permit set must remain live until all participant teardown is terminal"]
pub(crate) struct ExecutionGenerationRetirementPermitSetV1<const N: usize> {
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    permits: Option<[ExecutionGenerationRetirementPermitV1; N]>,
    active: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> ExecutionGenerationRetirementPermitSetV1<N> {
    /// Borrowed participant evidence for ordered subsystem teardown. No
    /// individual permit can be moved out of the set.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn permits_exact(&self) -> &[ExecutionGenerationRetirementPermitV1; N] {
        self.permits
            .as_ref()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retire_all_after_runtime_teardown_infallible(mut self) {
        let _gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        let record_slot = decode_generic_cohort_record_slot(self.record_word)
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot];
        if slot.reservation_word.load(Ordering::Acquire) != self.record_word
            || receipt_materialization_state(record_slot)
                != GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1
            || GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1
                [usize::from(self.selector_identity.cell())]
            .load(Ordering::Acquire)
                != self.selector_identity.owner_generation()
        {
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        let record = copy_generic_cohort_commit_record_v1(slot)
            .filter(|record| {
                record.record_word == self.record_word
                    && record.selector_identity == self.selector_identity
                    && record.commit_epoch == self.commit_identity.commit_epoch()
                    && record.admission_set_digest == self.commit_identity.participant_digest()
                    && record.auxiliary_digest == self.commit_identity.auxiliary_digest()
                    && record.participant_count == u8::try_from(N).unwrap_or(u8::MAX)
                    && record.immutable_integrity_is_exact()
            })
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let permits = self
            .permits
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let current_word = GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1
            [usize::from(self.selector_identity.cell())]
        .load(Ordering::Acquire);
        if current_word == self.record_word
            || (current_word != 0
                && record_for_word(current_word).is_none_or(|current| {
                    current.selector_identity != self.selector_identity
                        || !current.immutable_integrity_is_exact()
                }))
            || permits.iter().enumerate().any(|(ordinal, permit)| {
                permit.record_slot != record_slot
                    || permit.selector_identity != self.selector_identity
                    || permit.record_word != self.record_word
                    || permit.ordinal != u8::try_from(ordinal).unwrap_or(u8::MAX)
                    || permit.participant_count != u8::try_from(N).unwrap_or(u8::MAX)
                    || record.admissions[ordinal].is_none_or(|admission| {
                        admission.identity() != permit.identity
                            || admission.endpoint_set_digest() != permit.endpoint_set_digest
                    })
            })
        {
            core::mem::forget(permits);
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        if !generic_cohort_commit_record_slot_is_noncurrent_exact_v1(record_slot, self.record_word)
        {
            core::mem::forget(permits);
            self.active = false;
            unpublished_generation_owner_fail_stop();
        }
        for permit in permits {
            permit.consume_after_group_teardown_infallible();
        }
        let retired = slot.record.write().take();
        drop(retired);
        set_receipt_materialization_state(record_slot, GENERIC_COHORT_RECEIPT_STATE_FREE_V1);
        slot.reservation_word
            .store(GENERIC_COHORT_COMMIT_RECORD_FREE_V1, Ordering::Release);
        self.active = false;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> Drop for ExecutionGenerationRetirementPermitSetV1<N> {
    fn drop(&mut self) {
        if self.active {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// The cohort commit gate a selector-closing exit retains from before its
/// context/capability terminal arms through the selector closure, so the
/// closure never waits for this gate behind CAP_TABLES or USER_CONTEXTS while
/// a publication holds the gate and takes them. It grants no selector access
/// by itself; only the permit take below consumes it.
#[must_use = "the retained cohort gate must cover the selector closure"]
pub(crate) struct GenericCohortCommitGateCustodyV1 {
    _gate: crate::sync::MutexGuard<'static, ()>,
}

pub(crate) fn acquire_generic_cohort_commit_gate_custody() -> GenericCohortCommitGateCustodyV1 {
    GenericCohortCommitGateCustodyV1 {
        _gate: GENERIC_COHORT_COMMIT_GATE_V1.lock(),
    }
}

/// Same exact selector closure as the gate-acquiring entry, under the gate the
/// caller already holds. Every pin is still revalidated immediately before the
/// selector CAS.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn take_execution_generation_retirement_permit_set_under_gate_exact<
    Pin: ExecutionGenerationRetirementIdentityPinV1,
    const N: usize,
>(
    _gate: &GenericCohortCommitGateCustodyV1,
    pins: [&Pin; N],
    mut authority_set: ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
) -> Result<
    ExecutionGenerationRetirementPermitSetV1<N>,
    ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
> {
    if N == 0 || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1 || !authority_set.active {
        return Err(authority_set);
    }
    let Some(record_slot) = decode_generic_cohort_record_slot(authority_set.record_word) else {
        return Err(authority_set);
    };
    let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot];
    if GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1
        [usize::from(authority_set.selector_identity.cell())]
    .load(Ordering::Acquire)
        != authority_set.selector_identity.owner_generation()
        || slot.reservation_word.load(Ordering::Acquire) != authority_set.record_word
        || receipt_materialization_state(record_slot) != GENERIC_COHORT_RECEIPT_STATE_PUBLISHED_V1
    {
        return Err(authority_set);
    }
    let Some(record) = copy_generic_cohort_commit_record_v1(slot).filter(|record| {
        record.record_word == authority_set.record_word
            && record.selector_identity == authority_set.selector_identity
            && record.commit_epoch == authority_set.commit_identity.commit_epoch()
            && record.admission_set_digest == authority_set.commit_identity.participant_digest()
            && record.auxiliary_digest == authority_set.commit_identity.auxiliary_digest()
            && record.participant_count == u8::try_from(N).unwrap_or(u8::MAX)
            && record.immutable_integrity_is_exact()
    }) else {
        return Err(authority_set);
    };
    let admissions: [ExecutionGenerationAdmissionBindingV1; N] = core::array::from_fn(|ordinal| {
        record.admissions[ordinal].unwrap_or_else(|| unpublished_generation_owner_fail_stop())
    });
    if !authority_set.matches_exact(
        record_slot,
        authority_set.selector_identity,
        authority_set.record_word,
        authority_set.commit_identity,
        &admissions,
    ) || pins.iter().zip(admissions).any(|(pin, admission)| {
        let identity = admission.identity();
        !pin.revalidate_execution_generation_identity()
            || pin.execution_generation_full_pid() != identity.full_pid()
            || pin.execution_generation_root() != identity.root()
            || pin.execution_generation_root_generation() != identity.root_generation()
    }) {
        return Err(authority_set);
    }
    let selector = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1
        [usize::from(authority_set.selector_identity.cell())];
    let observed_current = selector.load(Ordering::Acquire);
    if observed_current == authority_set.record_word {
        if selector
            .compare_exchange(
                authority_set.record_word,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(authority_set);
        }
    } else if observed_current != 0
        && record_for_word(observed_current).is_none_or(|current| {
            current.selector_identity != authority_set.selector_identity
                || !current.immutable_integrity_is_exact()
        })
    {
        return Err(authority_set);
    }
    if selector.load(Ordering::Acquire) == authority_set.record_word {
        return Err(authority_set);
    }
    let authorities = authority_set
        .authorities
        .take()
        .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
    let permits = authorities
        .map(ExecutionGenerationRuntimeRetirementAuthorityV1::into_retirement_permit_infallible);
    authority_set.active = false;
    Ok(ExecutionGenerationRetirementPermitSetV1 {
        selector_identity: authority_set.selector_identity,
        record_word: authority_set.record_word,
        commit_identity: authority_set.commit_identity,
        permits: Some(permits),
        active: true,
    })
}

/// Both route selection and execution admission consult the same selector
/// cell current word, resolve its immutable record, then re-read the same
/// current word. A retained old record cannot become positive route authority.
#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86_64 Phase 5 mapping and routing consume this selector query; the AArch64 Phase 6 lifecycle origin is not connected"
    )
)]
pub(crate) fn execution_generation_commit_is_published_exact(full_pid: u32, root: u64) -> bool {
    published_execution_generation_admission_for_pid_root(full_pid, root).is_some()
}

pub(crate) fn published_execution_generation_admission_for_pid_root(
    full_pid: u32,
    root: u64,
) -> Option<ExecutionGenerationAdmissionBindingV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) || root == 0 {
        return None;
    }
    current_execution_generation_admission_for_pid_coherent(full_pid)
        .filter(|admission| admission.identity().root() == root)
}

fn current_execution_generation_admission_for_pid_coherent(
    full_pid: u32,
) -> Option<ExecutionGenerationAdmissionBindingV1> {
    // A selector occupies its group before it can publish and keeps it until
    // retirement. A zero snapshot would end the indexed scan immediately.
    if GENERIC_COHORT_SELECTOR_OCCUPIED_GROUPS_V1.load(Ordering::Acquire) == 0 {
        return None;
    }
    let writes = quiescent_cohort_lookup_writes();
    let memo = cohort_lookup_memo();
    if let Some(writes) = writes
        && let Some(remembered) = memo.remembered(full_pid, writes)
    {
        return remembered;
    }
    let found = project_current_cohort_for_pid(full_pid, |_, admission| *admission);
    // Remembered only when no write began or completed around the lookup:
    // the result is then the one any lookup returns under this count.
    if let Some(writes) = writes
        && quiescent_cohort_lookup_writes() == Some(writes)
    {
        memo.remember(full_pid, writes, found);
    }
    found
}

#[derive(Clone, Copy)]
struct CohortLookupMemoEntryV1 {
    writes: u64,
    full_pid: u32,
    admission: Option<ExecutionGenerationAdmissionBindingV1>,
}

const COHORT_LOOKUP_MEMO_ENTRIES_V1: usize = 16;
const COHORT_LOOKUP_MEMO_CPUS_V1: usize = 8;

/// Lookup results of one CPU, each with the write count it was produced
/// under. `busy` admits one user at a time: an interrupt over a lookup on the
/// same CPU, or another thread of a host test, performs the full lookup.
struct CohortLookupMemoV1 {
    busy: AtomicBool,
    entries:
        core::cell::UnsafeCell<[Option<CohortLookupMemoEntryV1>; COHORT_LOOKUP_MEMO_ENTRIES_V1]>,
}

// SAFETY: `entries` is accessed only between winning `busy` and clearing it.
unsafe impl Sync for CohortLookupMemoV1 {}

impl CohortLookupMemoV1 {
    const fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            entries: core::cell::UnsafeCell::new([None; COHORT_LOOKUP_MEMO_ENTRIES_V1]),
        }
    }

    fn with_entry<T>(
        &self,
        full_pid: u32,
        access: impl FnOnce(&mut Option<CohortLookupMemoEntryV1>) -> T,
    ) -> Option<T> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        // SAFETY: `busy` was won above and is cleared after this access.
        let entry = unsafe {
            &mut (*self.entries.get())[full_pid as usize % COHORT_LOOKUP_MEMO_ENTRIES_V1]
        };
        let result = access(entry);
        self.busy.store(false, Ordering::Release);
        Some(result)
    }

    fn remembered(
        &self,
        full_pid: u32,
        writes: u64,
    ) -> Option<Option<ExecutionGenerationAdmissionBindingV1>> {
        self.with_entry(full_pid, |entry| {
            entry
                .filter(|entry| entry.writes == writes && entry.full_pid == full_pid)
                .map(|entry| entry.admission)
        })
        .flatten()
    }

    fn remember(
        &self,
        full_pid: u32,
        writes: u64,
        admission: Option<ExecutionGenerationAdmissionBindingV1>,
    ) {
        let _ = self.with_entry(full_pid, |entry| {
            *entry = Some(CohortLookupMemoEntryV1 {
                writes,
                full_pid,
                admission,
            });
        });
    }
}

static GENERIC_COHORT_LOOKUP_MEMOS_V1: [CohortLookupMemoV1; COHORT_LOOKUP_MEMO_CPUS_V1] =
    [const { CohortLookupMemoV1::new() }; COHORT_LOOKUP_MEMO_CPUS_V1];

fn cohort_lookup_memo() -> &'static CohortLookupMemoV1 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let cpu = crate::arch::aarch64::cpu::current_core_id();
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let cpu = 0;
    &GENERIC_COHORT_LOOKUP_MEMOS_V1[cpu % COHORT_LOOKUP_MEMO_CPUS_V1]
}

fn project_current_cohort_for_pid<T>(
    full_pid: u32,
    project: impl Fn(&GenericCohortCommitRecordV1, &ExecutionGenerationAdmissionBindingV1) -> T,
) -> Option<T> {
    let slots = occupied_selector_candidates().map(|cell| {
        (
            cell,
            GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].load(Ordering::Acquire),
        )
    });
    project_cohort_candidates(full_pid, slots, project)
}

fn project_cohort_candidates<T>(
    full_pid: u32,
    slots: impl Iterator<Item = (usize, u64)>,
    project: impl Fn(&GenericCohortCommitRecordV1, &ExecutionGenerationAdmissionBindingV1) -> T,
) -> Option<T> {
    let mut found = None;
    for (selector_cell, current_word) in slots {
        let selector = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[selector_cell];
        if current_word == 0 {
            continue;
        }
        if current_cohort_record_excludes_pid(selector, current_word, full_pid) {
            continue;
        }
        let observed = read_cohort_record(current_word, true, |record| {
            let selected = record
                .admissions
                .iter()
                .flatten()
                .find(|admission| admission.identity().full_pid() == full_pid)
                .map(|admission| project(record, admission));
            (record.selector_identity, selected)
        });
        let generation =
            GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[selector_cell].load(Ordering::Acquire);
        let confirmed = selector.load(Ordering::Acquire);
        if confirmed != current_word {
            // The old record may have disappeared between the candidate
            // load and the slot read. Only discard the candidate if its
            // replacement is empty or stably excludes this exact PID.
            if confirmed == 0 || current_cohort_record_excludes_pid(selector, confirmed, full_pid) {
                continue;
            }
            return None;
        }
        let (owner, selected) = observed?;
        if usize::from(owner.cell()) != selector_cell || generation != owner.owner_generation() {
            return None;
        }
        if let Some(selected) = selected {
            if found.is_some() {
                return None;
            }
            found = Some((selector, current_word, selected));
        }
    }
    let (selector, word, selected) = found?;
    (selector.load(Ordering::Acquire) == word).then_some(selected)
}

/// Copyable observation only, never mutation or publication authority.
/// Exactly one current selector record must contain the full PID. Retained
/// non-current records are excluded by the same current-word re-read.
pub(crate) fn published_execution_generation_admission_for_pid_exact(
    full_pid: u32,
) -> Option<ExecutionGenerationAdmissionBindingV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
        return None;
    }
    current_execution_generation_admission_for_pid_coherent(full_pid)
}

/// Returns the one immutable current record containing `full_pid`.
///
/// The record is copied only between two observations of the same selector
/// word.  Prepared/non-current records and ambiguous duplicate membership are
/// rejected; the result remains read-only and grants no selector authority.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn current_execution_generation_record_observation_for_pid_exact(
    full_pid: u32,
) -> Option<ExecutionGenerationCohortRecordObservationV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
        return None;
    }
    project_current_cohort_for_pid(full_pid, |record, _| {
        ExecutionGenerationCohortRecordObservationV1::from_verified_record(record)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GenerationRollbackReceiptV1 {
    identity: UnpublishedGenerationIdentityV1,
    returned_owner_slots: u8,
    reservation_released: bool,
}

impl GenerationRollbackReceiptV1 {
    /// Architecture adapters mint this receipt only after exact rollback has
    /// returned every concrete owner and released the generation reservation.
    pub(crate) const fn new(
        identity: UnpublishedGenerationIdentityV1,
        returned_owner_slots: u8,
        reservation_released: bool,
    ) -> Self {
        Self {
            identity,
            returned_owner_slots,
            reservation_released,
        }
    }
}

/// Five named, fixed-capacity owner slots. Every concrete owner type remains
/// intact: no heap collection, trait object, raw handle, or PID-only marker
/// replaces its custody.
#[must_use = "all exact generation resource owners must be staged, returned, or retained"]
pub(crate) struct UnpublishedGenerationResourceOwnersV1<
    AddressSpaceOwner,
    ProcMemOwner,
    AllocatorResOwner,
    CapTableOwner,
    BootInfoOwner,
> {
    identity: UnpublishedGenerationIdentityV1,
    address_space: AddressSpaceOwner,
    proc_mem: ProcMemOwner,
    allocator_res: AllocatorResOwner,
    cap_table: CapTableOwner,
    bootinfo: BootInfoOwner,
}

impl<AddressSpaceOwner, ProcMemOwner, AllocatorResOwner, CapTableOwner, BootInfoOwner>
    UnpublishedGenerationResourceOwnersV1<
        AddressSpaceOwner,
        ProcMemOwner,
        AllocatorResOwner,
        CapTableOwner,
        BootInfoOwner,
    >
{
    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter constructs the named five-owner bundle; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn new(
        identity: UnpublishedGenerationIdentityV1,
        address_space: AddressSpaceOwner,
        proc_mem: ProcMemOwner,
        allocator_res: AllocatorResOwner,
        cap_table: CapTableOwner,
        bootinfo: BootInfoOwner,
    ) -> Self {
        Self {
            identity,
            address_space,
            proc_mem,
            allocator_res,
            cap_table,
            bootinfo,
        }
    }

    #[cfg(any(test, target_arch = "x86_64"))]
    pub(crate) const fn identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter validates the address-space owner directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn address_space(&self) -> &AddressSpaceOwner {
        &self.address_space
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter validates the ProcMem owner directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn proc_mem(&self) -> &ProcMemOwner {
        &self.proc_mem
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter validates allocator RES custody directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn allocator_res(&self) -> &AllocatorResOwner {
        &self.allocator_res
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter validates CapTable custody directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn cap_table(&self) -> &CapTableOwner {
        &self.cap_table
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter validates BootInfo custody directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn bootinfo(&self) -> &BootInfoOwner {
        &self.bootinfo
    }

    #[cfg(test)]
    pub(crate) fn with_parts_mut<Result>(
        &mut self,
        apply: impl FnOnce(
            &mut AddressSpaceOwner,
            &mut ProcMemOwner,
            &mut AllocatorResOwner,
            &mut CapTableOwner,
            &mut BootInfoOwner,
        ) -> Result,
    ) -> Result {
        apply(
            &mut self.address_space,
            &mut self.proc_mem,
            &mut self.allocator_res,
            &mut self.cap_table,
            &mut self.bootinfo,
        )
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter consumes the five-owner bundle; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) fn into_parts(
        self,
    ) -> (
        AddressSpaceOwner,
        ProcMemOwner,
        AllocatorResOwner,
        CapTableOwner,
        BootInfoOwner,
    ) {
        (
            self.address_space,
            self.proc_mem,
            self.allocator_res,
            self.cap_table,
            self.bootinfo,
        )
    }
}

impl<
    AddressSpaceOwner,
    ProcMemOwner,
    AllocatorResOwner,
    CapTableOwner,
    BootInfoOwner: ExecutionGenerationBootInfoSealCustodyV1,
> ExecutionGenerationBootInfoSealCustodyV1
    for UnpublishedGenerationResourceOwnersV1<
        AddressSpaceOwner,
        ProcMemOwner,
        AllocatorResOwner,
        CapTableOwner,
        BootInfoOwner,
    >
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if self.identity != identity {
            return None;
        }
        self.bootinfo.bootinfo_seal_digest_exact(identity)
    }
}

impl<
    AddressSpaceOwner: ExecutionGenerationVisibleRetainedOwnerV1<N>,
    ProcMemOwner: ExecutionGenerationVisibleRetainedOwnerV1<N>,
    AllocatorResOwner: ExecutionGenerationVisibleRetainedOwnerV1<N>,
    CapTableOwner: ExecutionGenerationVisibleRetainedOwnerV1<N>,
    BootInfoOwner: ExecutionGenerationBootInfoSealCustodyV1 + ExecutionGenerationVisibleRetainedOwnerV1<N>,
    const N: usize,
> ExecutionGenerationParticipantResourceCustodyV1<N>
    for UnpublishedGenerationResourceOwnersV1<
        AddressSpaceOwner,
        ProcMemOwner,
        AllocatorResOwner,
        CapTableOwner,
        BootInfoOwner,
    >
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if self.identity != identity {
            unpublished_generation_owner_fail_stop();
        }
        self.address_space
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
        self.proc_mem
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
        self.allocator_res
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
        self.cap_table
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
        self.bootinfo
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
    }
}

/// Sole owner for one exact generation from reservation through the selector
/// CAS frontier. `Resources = ()` exists only in `Reserved`; successful
/// staging changes it to the concrete fixed owner bundle type.
#[must_use = "unpublished generation custody must publish, roll back, or enter retained poison"]
pub(crate) struct UnpublishedProcessGenerationV1<Resources> {
    identity: UnpublishedGenerationIdentityV1,
    state: UnpublishedGenerationStateV1,
    resources: Option<Resources>,
    armed: bool,
}

impl UnpublishedProcessGenerationV1<()> {
    pub(crate) fn reserve(identity: UnpublishedGenerationIdentityV1) -> Self {
        Self {
            identity,
            state: UnpublishedGenerationStateV1::Reserved,
            resources: None,
            armed: true,
        }
    }

    /// Stage one architecture-named, sealed participant aggregate.
    ///
    /// The exact retained BootInfo owner is the architecture-independent
    /// identity witness here: a named aggregate cannot enter the cohort
    /// unless that owner revalidates the same full PID/root generation.  The
    /// concrete aggregate remains intact on rejection so architecture
    /// rollback never has to reconstruct split custody.
    pub(crate) fn stage_exact_resources<const N: usize, Resources>(
        mut self,
        expected: UnpublishedGenerationIdentityV1,
        resources: Resources,
    ) -> Result<
        UnpublishedProcessGenerationV1<Resources>,
        (UnpublishedGenerationErrorV1, Self, Resources),
    >
    where
        Resources: ExecutionGenerationParticipantResourceCustodyV1<N>,
    {
        if expected != self.identity
            || resources
                .bootinfo_seal_digest_exact(self.identity)
                .is_none()
        {
            return Err((UnpublishedGenerationErrorV1::WrongIdentity, self, resources));
        }
        if self.state != UnpublishedGenerationStateV1::Reserved || self.resources.is_some() {
            return Err((
                UnpublishedGenerationErrorV1::ReorderedTransition,
                self,
                resources,
            ));
        }

        self.armed = false;
        Ok(UnpublishedProcessGenerationV1 {
            identity: self.identity,
            state: UnpublishedGenerationStateV1::ResourcesStaged,
            resources: Some(resources),
            armed: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn stage_resources<A, P, R, C, B>(
        mut self,
        expected: UnpublishedGenerationIdentityV1,
        resources: UnpublishedGenerationResourceOwnersV1<A, P, R, C, B>,
    ) -> Result<
        UnpublishedProcessGenerationV1<UnpublishedGenerationResourceOwnersV1<A, P, R, C, B>>,
        (
            UnpublishedGenerationErrorV1,
            Self,
            UnpublishedGenerationResourceOwnersV1<A, P, R, C, B>,
        ),
    > {
        if expected != self.identity || resources.identity() != self.identity {
            return Err((UnpublishedGenerationErrorV1::WrongIdentity, self, resources));
        }
        if self.state != UnpublishedGenerationStateV1::Reserved || self.resources.is_some() {
            return Err((
                UnpublishedGenerationErrorV1::ReorderedTransition,
                self,
                resources,
            ));
        }

        self.armed = false;
        Ok(UnpublishedProcessGenerationV1 {
            identity: self.identity,
            state: UnpublishedGenerationStateV1::ResourcesStaged,
            resources: Some(resources),
            armed: true,
        })
    }
}

impl<Resources> UnpublishedProcessGenerationV1<Resources> {
    #[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
    pub(crate) const fn identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }

    /// Inspect the complete concrete owner bundle while it is still
    /// pre-selector-CAS and non-runnable.
    ///
    /// The inspector receives only an immutable borrow. Ordinary rejection
    /// therefore cannot return a mutated resource owner under the unchanged
    /// `ResourcesStaged` typestate. Effectful pair construction must use its
    /// own move-only exact-N owner and terminal rollback/poison outcomes.
    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter consumes this immutable pre-CAS inspection; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) fn inspect_resources_before_cas<InspectorError>(
        &self,
        expected: UnpublishedGenerationIdentityV1,
        inspect: impl FnOnce(&Resources) -> Result<(), InspectorError>,
    ) -> Result<(), PreCasResourceInspectionErrorV1<InspectorError>> {
        if expected != self.identity {
            return Err(PreCasResourceInspectionErrorV1::Generation(
                UnpublishedGenerationErrorV1::WrongIdentity,
            ));
        }
        if self.state != UnpublishedGenerationStateV1::ResourcesStaged {
            return Err(PreCasResourceInspectionErrorV1::Generation(
                UnpublishedGenerationErrorV1::ReorderedTransition,
            ));
        }
        let Some(resources) = self.resources.as_ref() else {
            return Err(PreCasResourceInspectionErrorV1::Generation(
                UnpublishedGenerationErrorV1::MissingResourceCustody,
            ));
        };
        inspect(resources).map_err(PreCasResourceInspectionErrorV1::Inspector)
    }

    pub(crate) fn prepare_rollback_before_cas(
        mut self,
        expected: UnpublishedGenerationIdentityV1,
    ) -> Result<RollbackPreparedGenerationV1<Resources>, (UnpublishedGenerationErrorV1, Self)> {
        if expected != self.identity {
            return Err((UnpublishedGenerationErrorV1::WrongIdentity, self));
        }
        if !matches!(
            self.state,
            UnpublishedGenerationStateV1::Reserved
                | UnpublishedGenerationStateV1::ResourcesStaged
                | UnpublishedGenerationStateV1::CommitReady
        ) {
            return Err((UnpublishedGenerationErrorV1::ReorderedTransition, self));
        }
        if self.state != UnpublishedGenerationStateV1::Reserved && self.resources.is_none() {
            return Err((UnpublishedGenerationErrorV1::MissingResourceCustody, self));
        }
        let expected_owner_slots = if self.state == UnpublishedGenerationStateV1::Reserved {
            0
        } else {
            UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1
        };
        let prepared = RollbackPreparedGenerationV1 {
            identity: self.identity,
            resources: self.resources.take(),
            expected_owner_slots,
            armed: true,
        };
        self.armed = false;
        Ok(prepared)
    }

    fn validate_cohort_member(
        &self,
        expected: UnpublishedGenerationIdentityV1,
    ) -> Result<(), GenerationCohortValidationErrorV1> {
        if self.identity != expected {
            return Err(GenerationCohortValidationErrorV1::WrongIdentity);
        }
        if self.state != UnpublishedGenerationStateV1::ResourcesStaged {
            return Err(GenerationCohortValidationErrorV1::ReorderedTransition);
        }
        if self.resources.is_none() {
            return Err(GenerationCohortValidationErrorV1::MissingResourceCustody);
        }
        Ok(())
    }
}

impl<Resources> Drop for UnpublishedProcessGenerationV1<Resources> {
    fn drop(&mut self) {
        if self.armed {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// Move-only CommitReady custody for a bounded execution-generation cohort.
///
/// The complete resource array and auxiliary owner stay private after
/// preparation. One infallible materializer stages all N resources while
/// hidden, then one selector CAS publishes the complete cohort.
#[must_use = "a prepared cohort must commit once, roll back as a whole, or remain retained"]
pub(crate) struct PreparedExecutionGenerationCohortV1<Resources, Auxiliary, const N: usize> {
    resources: Option<[Resources; N]>,
    auxiliary: Option<Auxiliary>,
    expected: [UnpublishedGenerationIdentityV1; N],
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    selector_record: Option<PreparedOpaqueCohortCommitRecordV1<N>>,
    armed: bool,
}

impl<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<N>,
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<N>,
    const N: usize,
> PreparedExecutionGenerationCohortV1<Resources, Auxiliary, N>
{
    pub(crate) const fn commit_identity(&self) -> ExecutionGenerationCohortCommitIdentityV1<N> {
        self.commit_identity
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn record_authority_observation_exact(
        &self,
    ) -> Option<ExecutionGenerationCohortRecordObservationV1> {
        if N == 0
            || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1
            || !self.armed
            || self.resources.is_none()
            || self.auxiliary.is_none()
        {
            return None;
        }
        let observation = self
            .selector_record
            .as_ref()?
            .authority_observation_exact()?;
        (observation.commit_epoch() == self.commit_identity.commit_epoch()
            && observation.participant_count() == self.commit_identity.participant_count()
            && observation.participant_digest() == self.commit_identity.participant_digest()
            && observation.auxiliary_digest() == self.commit_identity.auxiliary_digest()
            && observation.identities()[..N].iter().copied().eq(self
                .expected
                .iter()
                .copied()
                .map(Some)))
        .then_some(observation)
    }

    fn remains_commit_ready_exact(&self) -> bool {
        self.armed
            && self
                .selector_record
                .as_ref()
                .is_some_and(PreparedOpaqueCohortCommitRecordV1::remains_exact)
            && self.resources.is_some()
            && self.auxiliary.is_some()
    }

    fn remains_rollbackable_exact(&self) -> bool {
        self.armed
            && self
                .selector_record
                .as_ref()
                .is_some_and(PreparedOpaqueCohortCommitRecordV1::retained_exact)
            && self.resources.is_some()
            && self.auxiliary.is_some()
    }

    /// Materialize every architecture-local entry while it is still hidden by
    /// the common selector, then make the single selector CAS the final
    /// visibility frontier. No architecture materializer runs after that CAS;
    /// while the writer gate is still held, common performs only the bounded
    /// auxiliary ownership-state transition and Rust owner moves.
    pub(crate) fn commit_with_materializer(
        mut self,
        expected_commit: ExecutionGenerationCohortCommitIdentityV1<N>,
        materialize: impl FnOnce(
            &mut [Resources; N],
            &mut Auxiliary,
            ExecutionGenerationCohortCommitIdentityV1<N>,
        ),
    ) -> Result<
        PublishedExecutionGenerationCohortV1<Resources, Auxiliary, N>,
        (GenerationCohortValidationErrorV1, Self),
    > {
        if expected_commit != self.commit_identity {
            return Err((GenerationCohortValidationErrorV1::WrongCommitIdentity, self));
        }
        if !self.armed
            || self.selector_record.is_none()
            || self.resources.is_none()
            || self.auxiliary.is_none()
        {
            return Err((GenerationCohortValidationErrorV1::ReorderedTransition, self));
        }
        if !self.remains_commit_ready_exact() {
            return Err((
                GenerationCohortValidationErrorV1::SelectorStateChanged,
                self,
            ));
        }
        let writer_gate = GENERIC_COHORT_COMMIT_GATE_V1.lock();
        if !self.remains_commit_ready_exact() {
            drop(writer_gate);
            return Err((
                GenerationCohortValidationErrorV1::SelectorStateChanged,
                self,
            ));
        }
        let commit_identity = self.commit_identity;
        materialize(
            self.resources
                .as_mut()
                .unwrap_or_else(|| unpublished_generation_owner_fail_stop()),
            self.auxiliary
                .as_mut()
                .unwrap_or_else(|| unpublished_generation_owner_fail_stop()),
            commit_identity,
        );
        self.auxiliary
            .as_mut()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
            .materialize_hidden_before_selector_cas_infallible(commit_identity);
        let prepared_record = self
            .selector_record
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let record = match prepared_record.publish_one_selector_cas() {
            Ok(record) => record,
            Err(prepared_record) => {
                self.selector_record = Some(prepared_record);
                drop(writer_gate);
                return Err((
                    GenerationCohortValidationErrorV1::SelectorStateChanged,
                    self,
                ));
            }
        };
        let published = self.finish_published(record);
        drop(writer_gate);
        Ok(published)
    }

    fn finish_published(
        mut self,
        commit_record: PublishedOpaqueCohortCommitRecordV1<N>,
    ) -> PublishedExecutionGenerationCohortV1<Resources, Auxiliary, N> {
        if !commit_record.remains_current_exact()
            || self.resources.is_none()
            || self.auxiliary.is_none()
        {
            core::mem::forget(commit_record);
            core::mem::forget(self);
            unpublished_generation_owner_fail_stop();
        }
        for (resource, identity) in self
            .resources
            .as_mut()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
            .iter_mut()
            .zip(self.expected)
        {
            resource.enter_visible_retained_ownership_infallible(identity, self.commit_identity);
        }
        self.auxiliary
            .as_mut()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
            .enter_visible_retained_ownership_infallible(self.commit_identity);
        let record_word = commit_record.record_word;
        let selector_identity = commit_record.selector_identity;
        let commit_receipt_projection = commit_record
            .commit_receipt_under_writer_gate_exact()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let (authority, retirement_authority_set) =
            commit_record.enter_runtime_custody_under_writer_gate_infallible();
        authority.consume_runtime_handoff_exact(self.commit_identity, record_word);
        let resources = self.resources.take();
        let auxiliary = self.auxiliary.take();
        self.armed = false;
        PublishedExecutionGenerationCohortV1 {
            expected: self.expected,
            commit_identity: self.commit_identity,
            selector_identity,
            record_word,
            commit_receipt_projection,
            resources,
            auxiliary,
            retirement_authority_set: Some(retirement_authority_set),
            armed: true,
        }
    }

    /// Roll back every participant through one cohort owner before the
    /// selector frontier. The callback is invoked for every concrete resource
    /// bundle and must mint an exact five-slot rollback receipt.
    pub(crate) fn rollback_all_before_cas(
        mut self,
        expected_commit: ExecutionGenerationCohortCommitIdentityV1<N>,
        rollback: impl FnOnce(
            [Resources; N],
            Auxiliary,
            [UnpublishedGenerationIdentityV1; N],
        ) -> [GenerationRollbackReceiptV1; N],
    ) -> Result<
        FullyRolledBackExecutionGenerationCohortV1<N>,
        (GenerationCohortValidationErrorV1, Self),
    > {
        if expected_commit != self.commit_identity || !self.remains_rollbackable_exact() {
            return Err((
                if expected_commit != self.commit_identity {
                    GenerationCohortValidationErrorV1::WrongCommitIdentity
                } else {
                    GenerationCohortValidationErrorV1::ReorderedTransition
                },
                self,
            ));
        }
        let resources = self
            .resources
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let auxiliary = self
            .auxiliary
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let mut selector_record = self
            .selector_record
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let receipts = rollback(resources, auxiliary, self.expected);
        for (index, receipt) in receipts.iter().enumerate() {
            if receipt.identity != self.expected[index]
                || receipt.returned_owner_slots
                    != UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1
                || !receipt.reservation_released
            {
                unpublished_generation_owner_fail_stop();
            }
        }
        selector_record.rollback_exact_infallible();
        self.armed = false;
        Ok(FullyRolledBackExecutionGenerationCohortV1 {
            commit_identity: self.commit_identity,
            receipts,
        })
    }
}

impl<Resources, Auxiliary, const N: usize> Drop
    for PreparedExecutionGenerationCohortV1<Resources, Auxiliary, N>
{
    fn drop(&mut self) {
        if self.armed {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// Validate the whole bounded cohort before moving any owner. The supplied
/// commit epoch is allocated internally by the kernel and never accepted as a
/// caller scalar.
pub(crate) fn prepare_generation_cohort_commit_exact<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<N>,
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<N>,
    const N: usize,
>(
    participants: [UnpublishedProcessGenerationV1<Resources>; N],
    expected: [UnpublishedGenerationIdentityV1; N],
    auxiliary: Auxiliary,
    selector: PreparedExecutionGenerationSelectorV1,
) -> Result<
    PreparedExecutionGenerationCohortV1<Resources, Auxiliary, N>,
    (
        GenerationCohortValidationErrorV1,
        [UnpublishedProcessGenerationV1<Resources>; N],
        Auxiliary,
        PreparedExecutionGenerationSelectorV1,
    ),
> {
    prepare_generation_cohort_commit_with_image_predecessor(
        participants,
        expected,
        auxiliary,
        selector,
        None,
    )
}

fn prepare_generation_cohort_commit_with_image_predecessor<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<N>,
    Auxiliary: ExecutionGenerationCohortAuxiliaryCustodyV1<N>,
    const N: usize,
>(
    participants: [UnpublishedProcessGenerationV1<Resources>; N],
    expected: [UnpublishedGenerationIdentityV1; N],
    auxiliary: Auxiliary,
    selector: PreparedExecutionGenerationSelectorV1,
    image_predecessor: Option<&ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>>,
) -> Result<
    PreparedExecutionGenerationCohortV1<Resources, Auxiliary, N>,
    (
        GenerationCohortValidationErrorV1,
        [UnpublishedProcessGenerationV1<Resources>; N],
        Auxiliary,
        PreparedExecutionGenerationSelectorV1,
    ),
> {
    if N == 0 || N > MAX_EXECUTION_GENERATION_COHORT_PARTICIPANTS_V1 {
        return Err((
            GenerationCohortValidationErrorV1::UnsupportedParticipantCount,
            participants,
            auxiliary,
            selector,
        ));
    }
    let Some(auxiliary_participants) = auxiliary.participant_identities_exact() else {
        return Err((
            GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid,
            participants,
            auxiliary,
            selector,
        ));
    };
    let Some(endpoint_set_digest) = auxiliary.endpoint_set_digest_exact() else {
        return Err((
            GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid,
            participants,
            auxiliary,
            selector,
        ));
    };
    if auxiliary_participants != expected || endpoint_set_digest == [0; 32] {
        return Err((
            GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid,
            participants,
            auxiliary,
            selector,
        ));
    }

    let mut index = 0;
    while index < N {
        if let Err(error) = participants[index].validate_cohort_member(expected[index]) {
            return Err((error, participants, auxiliary, selector));
        }
        let identity = participants[index].identity;
        let mut previous = 0;
        while previous < index {
            let other = participants[previous].identity;
            let identity_slot = identity.full_pid() & abi::proc::PID_SLOT_MASK_V1;
            let other_slot = other.full_pid() & abi::proc::PID_SLOT_MASK_V1;
            if identity.full_pid == other.full_pid
                || identity.root == other.root
                || identity_slot == other_slot
            {
                return Err((
                    GenerationCohortValidationErrorV1::DuplicateParticipant,
                    participants,
                    auxiliary,
                    selector,
                ));
            }
            previous += 1;
        }
        index += 1;
    }

    let bootinfo_seal_digests = core::array::from_fn(|index| {
        let resources = participants[index]
            .resources
            .as_ref()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        resources
            .bootinfo_seal_digest_exact(expected[index])
            .unwrap_or([0; 32])
    });
    if bootinfo_seal_digests
        .iter()
        .any(|digest| *digest == [0; 32])
        || !auxiliary.participant_bootinfo_seal_digests_match_exact(bootinfo_seal_digests)
    {
        return Err((
            GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid,
            participants,
            auxiliary,
            selector,
        ));
    }
    let admissions = core::array::from_fn(|index| {
        prepare_execution_generation_admission_binding_exact(
            expected[index],
            bootinfo_seal_digests[index],
            endpoint_set_digest,
        )
    });
    if admissions.iter().any(Option::is_none) {
        return Err((
            GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid,
            participants,
            auxiliary,
            selector,
        ));
    }
    let admissions = admissions
        .map(|admission| admission.unwrap_or_else(|| unpublished_generation_owner_fail_stop()));
    let commit_epoch = allocate_nonwrapping_epoch(&EXECUTION_GENERATION_COMMIT_EPOCH_V1)
        .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
    let commit_identity = ExecutionGenerationCohortCommitIdentityV1::try_new(
        commit_epoch,
        &admissions,
        endpoint_set_digest,
    )
    .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
    let selector_record = match if let Some(predecessor) = image_predecessor {
        selector.bind_exact_with_image_predecessor(commit_identity, admissions, Some(predecessor))
    } else {
        selector.bind_exact(commit_identity, admissions)
    } {
        Ok(record) => record,
        Err(selector) => {
            return Err((
                GenerationCohortValidationErrorV1::SelectorStateChanged,
                participants,
                auxiliary,
                selector,
            ));
        }
    };
    let resources = participants.map(|mut participant| {
        participant.state = UnpublishedGenerationStateV1::CommitReady;
        let resources = participant
            .resources
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        participant.armed = false;
        resources
    });
    Ok(PreparedExecutionGenerationCohortV1 {
        resources: Some(resources),
        auxiliary: Some(auxiliary),
        expected,
        commit_identity,
        selector_record: Some(selector_record),
        armed: true,
    })
}

#[must_use = "prepared rollback must return every owner and consume an exact rollback receipt"]
pub(crate) struct RollbackPreparedGenerationV1<Resources> {
    identity: UnpublishedGenerationIdentityV1,
    resources: Option<Resources>,
    expected_owner_slots: u8,
    armed: bool,
}

impl<Resources> RollbackPreparedGenerationV1<Resources> {
    /// The callback is deliberately infallible: a production adapter must
    /// return all exact owners or fail-stop inside the callback. Only its
    /// identity-bound receipt can create `FullyRolledBackGenerationV1`.
    pub(crate) fn finish_fully_rolled_back(
        mut self,
        rollback: impl FnOnce(
            Option<Resources>,
            UnpublishedGenerationIdentityV1,
        ) -> GenerationRollbackReceiptV1,
    ) -> FullyRolledBackGenerationV1 {
        let resources = self.resources.take();
        let receipt = rollback(resources, self.identity);
        self.armed = false;
        if receipt.identity != self.identity
            || receipt.returned_owner_slots != self.expected_owner_slots
            || !receipt.reservation_released
        {
            unpublished_generation_owner_fail_stop();
        }
        FullyRolledBackGenerationV1 { receipt }
    }
}

impl<Resources> Drop for RollbackPreparedGenerationV1<Resources> {
    fn drop(&mut self) {
        if self.armed {
            unpublished_generation_owner_fail_stop();
        }
    }
}

/// Exact-two participant rollback barrier for architecture resources that can
/// only be reversed as one non-decomposable pair.
///
/// Both participants are validated before either is moved into
/// `RollbackPreparedGenerationV1`. The pair closure is not invoked until both
/// prepared owners remain exact, so an architecture adapter never has to mint
/// a successful scalar rollback receipt while retaining the peer resource.
#[must_use = "both prepared participant rollbacks must finish through one exact pair closure"]
#[cfg_attr(
    not(target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "C3.3b consumes the generic exact-pair rollback barrier only from the x86 full origin before Phase 6 connects other architecture origins"
    )
)]
pub(crate) struct PreparedExecutionGenerationParticipantPairRollbackV1<Resources> {
    expected: [UnpublishedGenerationIdentityV1; 2],
    prepared: [Option<RollbackPreparedGenerationV1<Resources>>; 2],
    armed: bool,
}

/// Prepare two exact staged participants for one architecture-owned pair
/// rollback.
///
/// Reordered, duplicate, or missing-resource inputs are rejected before the
/// first participant changes typestate. Once accepted, partial completion is
/// impossible: `Drop` fails closed until the single pair closure returns both
/// exact rollback receipts.
#[cfg_attr(
    not(target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "C3.3b consumes the generic exact-pair rollback barrier only from the x86 full origin before Phase 6 connects other architecture origins"
    )
)]
pub(crate) fn prepare_execution_generation_participant_pair_rollback_exact<
    Resources: ExecutionGenerationParticipantResourceCustodyV1<2>,
>(
    participants: [UnpublishedProcessGenerationV1<Resources>; 2],
    expected: [UnpublishedGenerationIdentityV1; 2],
) -> Result<
    PreparedExecutionGenerationParticipantPairRollbackV1<Resources>,
    (
        GenerationCohortValidationErrorV1,
        [UnpublishedProcessGenerationV1<Resources>; 2],
    ),
> {
    let identities_are_distinct = expected[0].full_pid() != expected[1].full_pid()
        && expected[0].root() != expected[1].root()
        && (expected[0].full_pid() & abi::proc::PID_SLOT_MASK_V1)
            != (expected[1].full_pid() & abi::proc::PID_SLOT_MASK_V1);
    if !identities_are_distinct {
        return Err((
            GenerationCohortValidationErrorV1::DuplicateParticipant,
            participants,
        ));
    }
    for index in 0..2 {
        if let Err(error) = participants[index].validate_cohort_member(expected[index]) {
            return Err((error, participants));
        }
    }

    let [first, second] = participants;
    let first = first
        .prepare_rollback_before_cas(expected[0])
        .unwrap_or_else(|(_, participant)| {
            core::mem::forget(participant);
            unpublished_generation_owner_fail_stop()
        });
    let second = match second.prepare_rollback_before_cas(expected[1]) {
        Ok(second) => second,
        Err((_, participant)) => {
            core::mem::forget(first);
            core::mem::forget(participant);
            unpublished_generation_owner_fail_stop()
        }
    };
    Ok(PreparedExecutionGenerationParticipantPairRollbackV1 {
        expected,
        prepared: [Some(first), Some(second)],
        armed: true,
    })
}

#[cfg_attr(
    not(target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "C3.3b consumes the generic exact-pair rollback barrier only from the x86 full origin before Phase 6 connects other architecture origins"
    )
)]
impl<Resources> PreparedExecutionGenerationParticipantPairRollbackV1<Resources> {
    /// Finish both generic rollback reservations around exactly one
    /// architecture pair rollback.
    pub(crate) fn finish_pair_fully_rolled_back<Output>(
        mut self,
        rollback_pair: impl FnOnce(
            [Resources; 2],
            [UnpublishedGenerationIdentityV1; 2],
        ) -> ([GenerationRollbackReceiptV1; 2], Output),
    ) -> ([FullyRolledBackGenerationV1; 2], Output) {
        let prepared_are_exact = self.armed
            && (0..2).all(|index| {
                self.prepared[index].as_ref().is_some_and(|prepared| {
                    prepared.armed
                        && prepared.identity == self.expected[index]
                        && prepared.expected_owner_slots
                            == UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1
                        && prepared.resources.is_some()
                })
            });
        if !prepared_are_exact {
            core::mem::forget(self);
            unpublished_generation_owner_fail_stop();
        }
        let resources = core::array::from_fn(|index| {
            self.prepared[index]
                .as_mut()
                .and_then(|prepared| prepared.resources.take())
                .unwrap_or_else(|| unpublished_generation_owner_fail_stop())
        });
        let (receipts, output) = rollback_pair(resources, self.expected);
        for index in 0..2 {
            let prepared = self.prepared[index]
                .as_mut()
                .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
            if receipts[index].identity != self.expected[index]
                || receipts[index].returned_owner_slots
                    != UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1
                || !receipts[index].reservation_released
            {
                core::mem::forget(self);
                unpublished_generation_owner_fail_stop();
            }
            prepared.armed = false;
        }
        self.prepared = [None, None];
        self.armed = false;
        (
            receipts.map(|receipt| FullyRolledBackGenerationV1 { receipt }),
            output,
        )
    }
}

impl<Resources> Drop for PreparedExecutionGenerationParticipantPairRollbackV1<Resources> {
    fn drop(&mut self) {
        if self.armed || self.prepared.iter().any(Option::is_some) {
            for prepared in &mut self.prepared {
                if let Some(prepared) = prepared.take() {
                    // Preserve both resource custodies at the fail-stop
                    // boundary. In tests this also prevents a second panic
                    // from the scalar owner's Drop while the pair panic is
                    // being observed.
                    core::mem::forget(prepared);
                }
            }
            self.armed = false;
            unpublished_generation_owner_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FullyRolledBackGenerationV1 {
    receipt: GenerationRollbackReceiptV1,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains exact rollback receipt projections; the Phase 6 lifecycle origin is not connected"
    )
)]
impl FullyRolledBackGenerationV1 {
    #[cfg(test)]
    pub(crate) const fn identity(self) -> UnpublishedGenerationIdentityV1 {
        self.receipt.identity
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FullyRolledBackExecutionGenerationCohortV1<const N: usize> {
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    receipts: [GenerationRollbackReceiptV1; N],
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains cohort rollback receipt projections; the Phase 6 lifecycle origin is not connected"
    )
)]
impl<const N: usize> FullyRolledBackExecutionGenerationCohortV1<N> {
    #[cfg(test)]
    pub(crate) const fn receipts(self) -> [GenerationRollbackReceiptV1; N] {
        self.receipts
    }
}

#[must_use = "published cohort resources must enter runtime custody as one exact set"]
pub(crate) struct PublishedExecutionGenerationCohortV1<Resources, Auxiliary, const N: usize> {
    expected: [UnpublishedGenerationIdentityV1; N],
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    selector_identity: ExecutionGenerationSelectorCellIdentityV1,
    record_word: u64,
    #[cfg_attr(
        not(target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "the owner-local receipt is consumed by the x86 exact-N=2 suffix before the Phase 6 cross-architecture origin is connected"
        )
    )]
    commit_receipt_projection: GenericCohortCommitReceiptV1<N>,
    resources: Option<[Resources; N]>,
    auxiliary: Option<Auxiliary>,
    retirement_authority_set: Option<ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>>,
    armed: bool,
}

impl<Resources, Auxiliary, const N: usize>
    PublishedExecutionGenerationCohortV1<Resources, Auxiliary, N>
{
    #[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
    pub(crate) fn commit_receipt_exact(&self) -> Option<GenericCohortCommitReceiptV1<N>> {
        if !self.armed {
            return None;
        }
        recover_generic_cohort_commit_receipt_exact(self.selector_identity, self.commit_identity)
            .filter(|receipt| receipt.record_word() == self.record_word)
    }

    /// Return the receipt captured under the generic writer gate without
    /// reacquiring global commit state. Architecture suffixes holding their
    /// own retained guards use this owner-local projection to avoid lock-order
    /// inversion after the selector CAS.
    #[cfg_attr(
        not(target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "the owner-local receipt is consumed by the x86 exact-N=2 suffix before the Phase 6 cross-architecture origin is connected"
        )
    )]
    pub(crate) fn owner_local_commit_receipt_projection_exact(
        &self,
    ) -> Option<GenericCohortCommitReceiptV1<N>> {
        let receipt = self.commit_receipt_projection;
        (self.armed
            && receipt.selector_identity() == self.selector_identity
            && receipt.record_word() == self.record_word
            && receipt.commit_identity() == self.commit_identity
            && receipt.integrity_is_exact())
        .then_some(receipt)
    }

    /// Validate every participant before returning any runtime owner. A wrong
    /// epoch/digest leaves the complete published cohort armed and intact.
    pub(crate) fn handoff_all_to_runtime_exact(
        mut self,
        expected_commit: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) -> Result<
        (
            [Resources; N],
            Auxiliary,
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
        ),
        (GenerationCohortValidationErrorV1, Self),
    > {
        if expected_commit != self.commit_identity
            || self.commit_identity.participant_count() != u8::try_from(N).unwrap_or(u8::MAX)
            || self.resources.is_none()
            || self.auxiliary.is_none()
            || self.retirement_authority_set.is_none()
            || self.expected.iter().any(|identity| identity.root() == 0)
        {
            return Err((
                if expected_commit != self.commit_identity {
                    GenerationCohortValidationErrorV1::WrongCommitIdentity
                } else {
                    GenerationCohortValidationErrorV1::MissingResourceCustody
                },
                self,
            ));
        }
        let resources = self
            .resources
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let auxiliary = self
            .auxiliary
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        let retirement_authority_set = self
            .retirement_authority_set
            .take()
            .unwrap_or_else(|| unpublished_generation_owner_fail_stop());
        self.armed = false;
        Ok((resources, auxiliary, retirement_authority_set))
    }
}

impl<Resources, Auxiliary, const N: usize> Drop
    for PublishedExecutionGenerationCohortV1<Resources, Auxiliary, N>
{
    fn drop(&mut self) {
        if self.armed {
            unpublished_generation_owner_fail_stop();
        }
    }
}

#[cold]
#[track_caller]
fn unpublished_generation_owner_fail_stop() -> ! {
    #[cfg(test)]
    panic!("unpublished process generation custody lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::UnpublishedGenerationOwner,
        &[],
    );
}

#[cfg(test)]
mod exact_pair_rollback_tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct PairRollbackTestOwnerV1 {
        drops: Arc<AtomicUsize>,
    }

    impl Drop for PairRollbackTestOwnerV1 {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl<const N: usize> ExecutionGenerationVisibleRetainedOwnerV1<N> for PairRollbackTestOwnerV1 {
        fn enter_visible_retained_ownership_infallible(
            &mut self,
            _identity: UnpublishedGenerationIdentityV1,
            _commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        ) {
        }
    }

    struct PairRollbackTestBootInfoOwnerV1 {
        identity: UnpublishedGenerationIdentityV1,
        _owner: PairRollbackTestOwnerV1,
    }

    impl ExecutionGenerationBootInfoSealCustodyV1 for PairRollbackTestBootInfoOwnerV1 {
        fn bootinfo_seal_digest_exact(
            &self,
            identity: UnpublishedGenerationIdentityV1,
        ) -> Option<[u8; 32]> {
            (self.identity == identity).then_some([0xa5; 32])
        }
    }

    impl<const N: usize> ExecutionGenerationVisibleRetainedOwnerV1<N>
        for PairRollbackTestBootInfoOwnerV1
    {
        fn enter_visible_retained_ownership_infallible(
            &mut self,
            _identity: UnpublishedGenerationIdentityV1,
            _commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
        ) {
        }
    }

    type PairRollbackTestResourcesV1 = UnpublishedGenerationResourceOwnersV1<
        PairRollbackTestOwnerV1,
        PairRollbackTestOwnerV1,
        PairRollbackTestOwnerV1,
        PairRollbackTestOwnerV1,
        PairRollbackTestBootInfoOwnerV1,
    >;

    fn pair_identities() -> [UnpublishedGenerationIdentityV1; 2] {
        let pids = [
            (0x7b01 << abi::proc::PID_INDEX_BITS_V1) | 0x0e31,
            (0x7b02 << abi::proc::PID_INDEX_BITS_V1) | 0x0e32,
        ];
        [
            UnpublishedGenerationIdentityV1::try_new(pids[0], 0xa1_0000, 81, u64::from(pids[0]))
                .expect("valid first generic pair rollback identity"),
            UnpublishedGenerationIdentityV1::try_new(pids[1], 0xa2_0000, 83, u64::from(pids[1]))
                .expect("valid second generic pair rollback identity"),
        ]
    }

    fn resources(
        identity: UnpublishedGenerationIdentityV1,
        drops: &Arc<AtomicUsize>,
    ) -> PairRollbackTestResourcesV1 {
        let owner = || PairRollbackTestOwnerV1 {
            drops: Arc::clone(drops),
        };
        UnpublishedGenerationResourceOwnersV1::new(
            identity,
            owner(),
            owner(),
            owner(),
            owner(),
            PairRollbackTestBootInfoOwnerV1 {
                identity,
                _owner: owner(),
            },
        )
    }

    fn staged_pair() -> (
        [UnpublishedProcessGenerationV1<PairRollbackTestResourcesV1>; 2],
        [UnpublishedGenerationIdentityV1; 2],
        [Arc<AtomicUsize>; 2],
    ) {
        let identities = pair_identities();
        let drops = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        let participants = core::array::from_fn(|index| {
            UnpublishedProcessGenerationV1::reserve(identities[index])
                .stage_resources(
                    identities[index],
                    resources(identities[index], &drops[index]),
                )
                .unwrap_or_else(|_| panic!("stage generic pair rollback fixture"))
        });
        (participants, identities, drops)
    }

    fn rollback_participant(
        participant: UnpublishedProcessGenerationV1<PairRollbackTestResourcesV1>,
        identity: UnpublishedGenerationIdentityV1,
    ) {
        participant
            .prepare_rollback_before_cas(identity)
            .unwrap_or_else(|_| panic!("prepare scalar cleanup rollback"))
            .finish_fully_rolled_back(|resources, identity| {
                drop(resources.expect("staged cleanup resources"));
                GenerationRollbackReceiptV1::new(
                    identity,
                    UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1,
                    true,
                )
            });
    }

    #[test]
    fn exact_pair_rollback_invokes_fnonce_once_and_consumes_both_resources() {
        let (participants, identities, drops) = staged_pair();
        let prepared =
            prepare_execution_generation_participant_pair_rollback_exact(participants, identities)
                .unwrap_or_else(|_| panic!("prepare exact generic pair rollback"));
        let calls = AtomicUsize::new(0);
        let (receipts, ()) =
            prepared.finish_pair_fully_rolled_back(|resources, callback_identities| {
                calls.fetch_add(1, Ordering::SeqCst);
                drop(resources);
                (
                    callback_identities.map(|identity| {
                        GenerationRollbackReceiptV1::new(
                            identity,
                            UNPUBLISHED_GENERATION_RESOURCE_OWNER_SLOT_COUNT_V1,
                            true,
                        )
                    }),
                    (),
                )
            });

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            receipts.map(FullyRolledBackGenerationV1::identity),
            identities
        );
        assert_eq!(drops.map(|counter| counter.load(Ordering::SeqCst)), [5, 5]);
    }

    #[test]
    fn exact_pair_rollback_rejects_duplicate_and_reordered_inputs_mutation_zero() {
        let (participants, identities, drops) = staged_pair();
        let (error, participants) =
            match prepare_execution_generation_participant_pair_rollback_exact(
                participants,
                [identities[0], identities[0]],
            ) {
                Ok(_) => panic!("duplicate expected pair was admitted"),
                Err(rejected) => rejected,
            };
        assert_eq!(
            error,
            GenerationCohortValidationErrorV1::DuplicateParticipant
        );
        assert_eq!(
            [
                drops[0].load(Ordering::SeqCst),
                drops[1].load(Ordering::SeqCst),
            ],
            [0, 0],
        );
        for (participant, identity) in participants.into_iter().zip(identities) {
            rollback_participant(participant, identity);
        }
        assert_eq!(drops.map(|counter| counter.load(Ordering::SeqCst)), [5, 5]);

        let (participants, identities, drops) = staged_pair();
        let (error, participants) =
            match prepare_execution_generation_participant_pair_rollback_exact(
                participants,
                [identities[1], identities[0]],
            ) {
                Ok(_) => panic!("reordered expected pair was admitted"),
                Err(rejected) => rejected,
            };
        assert_eq!(error, GenerationCohortValidationErrorV1::WrongIdentity);
        assert_eq!(
            [
                drops[0].load(Ordering::SeqCst),
                drops[1].load(Ordering::SeqCst),
            ],
            [0, 0],
        );
        for (participant, identity) in participants.into_iter().zip(identities) {
            rollback_participant(participant, identity);
        }
        assert_eq!(drops.map(|counter| counter.load(Ordering::SeqCst)), [5, 5]);
    }

    #[test]
    fn exact_pair_rollback_partial_drop_fail_stops_without_releasing_custody() {
        let (participants, identities, drops) = staged_pair();
        let prepared =
            prepare_execution_generation_participant_pair_rollback_exact(participants, identities)
                .unwrap_or_else(|_| panic!("prepare partial-Drop generic pair rollback"));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(prepared)));

        assert!(result.is_err());
        assert_eq!(
            drops.map(|counter| counter.load(Ordering::SeqCst)),
            [0, 0],
            "fail-stop must retain rather than release partially owned resources",
        );
    }
}

#[cfg(test)]
#[path = "unpublished_generation_v2_tests.rs"]
mod v2_tests;

#[cfg(test)]
pub(crate) fn take_execution_generation_retirement_permit_set_exact<
    Pin: ExecutionGenerationRetirementIdentityPinV1,
    const N: usize,
>(
    pins: [&Pin; N],
    authority_set: ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
) -> Result<
    ExecutionGenerationRetirementPermitSetV1<N>,
    ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
> {
    let gate = acquire_generic_cohort_commit_gate_custody();
    take_execution_generation_retirement_permit_set_under_gate_exact(&gate, pins, authority_set)
}

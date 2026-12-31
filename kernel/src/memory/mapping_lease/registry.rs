use crate::sync::{Mutex, MutexGuard};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::mem::{ManuallyDrop, size_of};
use sha2::{Digest, Sha256};

use super::member_admission::{
    PreparedRootMemberPublicationV1, RootMemberAdmissionErrorV1, RootMemberAdmissionV1,
    RootMemberExclusionV1,
};
#[cfg(any(test, target_arch = "aarch64"))]
use super::member_admission::{RootMemberIntroductionV1, RootMemberRetirementV1};

use abi::mapping_lease::{
    MAPPING_LEASE_INVALIDATION_ADDRESS_SPACE_REPLACED,
    MAPPING_LEASE_INVALIDATION_KERNEL_INVARIANT_FAILURE, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
    MAPPING_LEASE_MAX_SPANS_V1, MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_VERSION_V1,
    MappingLeaseAbiErrorV1, MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1,
    MappingLeaseRangeV1, MappingLeaseReceiptV1, mapping_lease_receipt_digest_v1,
    validate_mapping_lease_request_v1,
};
#[cfg(any(test, target_arch = "aarch64"))]
use abi::mapping_lease::{
    MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE, MAPPING_LEASE_PERMS_V1,
};

use super::types::{
    AddressSpaceLeaseState, MappingLeaseEntry, PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1,
    ProtectedEndpointMappingLeaseErrorV1, ProtectedEndpointMappingLeaseReceiptV1,
    ProtectedEndpointMappingLeaseSpecV1, RetiringAddressSpace,
};
#[cfg(any(test, target_arch = "aarch64"))]
use super::types::{
    MAPPING_LEASE_MAX_TRANSIENT_OUTPUTS_V1, MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1,
    MappingLeaseExactOutputPageV1, MappingLeaseTransientOutputEntryV1,
    MappingLeaseTransientOutputOwnerV1, MappingLeaseTransientOutputPhaseV1,
    MappingLeaseTransientOutputSnapshotV1,
};
use super::{
    AddressSpaceIdentity, MAPPING_LEASE_MAX_ADDRESS_SPACE_MEMBERS,
    MAPPING_LEASE_MAX_ADDRESS_SPACES, MAPPING_LEASE_MAX_LIVE_LEASES, MappingLeaseBindOutcome,
    MappingLeaseKernelError, MappingLeasePageObservation,
};

/// Bindings keep their fixed indices through hidden commit, publish, restore and
/// retirement. The exclusive registry owner maintains a bound on the live
/// prefix, so lookups need not read unused tail slots under the lifecycle lock.
#[derive(Debug)]
struct UnpublishedBindingSlots {
    rows: [Option<MappingLeaseUnpublishedPidAttachBindingV1>; MAPPING_LEASE_MAX_ADDRESS_SPACES],
    end: usize,
}

impl UnpublishedBindingSlots {
    const fn new() -> Self {
        Self {
            rows: [None; MAPPING_LEASE_MAX_ADDRESS_SPACES],
            end: 0,
        }
    }

    /// Free-slot reservation still sees the entire fixed-capacity backing.
    fn slots(&self) -> &[Option<MappingLeaseUnpublishedPidAttachBindingV1>] {
        &self.rows
    }

    fn present(&self) -> impl Iterator<Item = &MappingLeaseUnpublishedPidAttachBindingV1> {
        self.rows[..self.end].iter().flatten()
    }

    fn set(&mut self, slot: usize, next: Option<MappingLeaseUnpublishedPidAttachBindingV1>) {
        self.rows[slot] = next;
        if next.is_some() {
            self.end = self.end.max(slot + 1);
        } else if slot + 1 == self.end {
            while self.end != 0 && self.rows[self.end - 1].is_none() {
                self.end -= 1;
            }
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Membership exclusion on a surviving address space, never a retirement permit.
#[cfg(any(test, target_arch = "aarch64"))]
#[derive(Debug)]
pub(crate) struct SharedMemberDepartureV1 {
    departing: u32,
    survivor: u32,
    root: u64,
    incarnation: u64,
    member: usize,
    guard: RootMemberExclusionV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl SharedMemberDepartureV1 {
    pub(super) fn poll_current_in(
        &self,
        registry: &crate::sync::SharedMutex<MappingLeaseRegistry>,
    ) -> core::task::Poll<bool> {
        match registry.try_lock() {
            Some(guard) => core::task::Poll::Ready(self.member_index(&guard).is_ok()),
            None => core::task::Poll::Pending,
        }
    }

    pub(super) fn member_index(
        &self,
        registry: &MappingLeaseRegistry,
    ) -> Result<usize, MappingLeaseKernelError> {
        let index = registry
            .space_index_for_root(self.root)
            .ok_or(MappingLeaseKernelError::Busy)?;
        let state = &registry.spaces[index];
        if !self.guard.holds(&state.member_admission)
            || state.incarnation != self.incarnation
            || state.members.get(self.member) != Some(&self.departing)
            || !state.members.contains(&self.survivor)
            || state.dying
            || state
                .transient_outputs
                .iter()
                .any(|o| o.snapshot.full_pid == self.departing)
            || registry
                .initial_image_export_lease
                .is_some_and(|e| e.pid == self.departing)
            || !registry.unpublished_root_attach_is_current_exact(self.root)
            || registry.retiring_index_for_root(self.root).is_some()
            || registry.unpublished_pid_attach_binding_raw(self.departing) != Ok(None)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(index)
    }
}

#[derive(Debug)]
pub struct MappingLeaseRegistry {
    spaces: Vec<AddressSpaceLeaseState>,
    // One reference here, one in every outstanding fresh attachment. Only
    // the registry writer can add references. Concurrent cancellation can
    // only decrease the count, so a stale observation is conservative.
    pending_spaces: Option<Arc<()>>,
    #[cfg(any(test, target_arch = "aarch64"))]
    initial_image_export_lease: Option<InitialImageExportMappingLeaseBindingV1>,
    retiring_spaces: Vec<RetiringAddressSpace>,
    unpublished_pid_attaches: UnpublishedBindingSlots,
    // A replaced image keeps its old root occupied until the actual old-memory
    // terminal owner releases it. The new PID binding never owns this marker.
    image_retirements: UnpublishedBindingSlots,
    next_incarnation: u64,
    next_lease_id: u64,
}

const PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1: u8 = 1;
const PROTECTED_ENDPOINT_MAPPING_PHASE_VISIBLE_V1: u8 = 2;
const PROTECTED_ENDPOINT_MAPPING_PHASE_POISONED_V1: u8 = 3;
const PROTECTED_ENDPOINT_MAPPING_RECEIPT_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.mapping_lease.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProtectedEndpointMappingRegistryEntryV1 {
    phase: u8,
    spec: ProtectedEndpointMappingLeaseSpecV1,
    receipt: ProtectedEndpointMappingLeaseReceiptV1,
}

struct ProtectedEndpointMappingRegistryV1 {
    entries: [Option<ProtectedEndpointMappingRegistryEntryV1>;
        PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1],
    next_lease_id: u64,
}

impl ProtectedEndpointMappingRegistryV1 {
    const fn new() -> Self {
        Self {
            entries: [None; PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1],
            next_lease_id: 1,
        }
    }
}

static PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1: Mutex<ProtectedEndpointMappingRegistryV1> =
    Mutex::new(ProtectedEndpointMappingRegistryV1::new());

/// Revalidate the two immutable protected-endpoint lease receipts against the
/// live mapping registry.
///
/// Receipts are observations only.  A match requires the exact active cohort
/// identities, one distinct resident registry slot per target, and the same
/// endpoint generation on every stored spec and receipt.
pub(crate) fn protected_endpoint_mapping_pair_receipts_resident_exact_v1(
    receipts: [ProtectedEndpointMappingLeaseReceiptV1; 2],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    endpoint_generation: u64,
) -> bool {
    if endpoint_generation == 0
        || identities[0] == identities[1]
        || receipts[0] == receipts[1]
        || receipts.iter().enumerate().any(|(index, receipt)| {
            receipt.lease_id() == 0
                || receipt.target_pid() != identities[index].full_pid()
                || receipt.endpoint_generation() != endpoint_generation
                || receipt.page_count() == 0
        })
    {
        return false;
    }
    let guard = PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock();
    receipts.iter().enumerate().all(|(index, receipt)| {
        let mut matches = guard.entries.iter().filter(|entry| {
            entry.is_some_and(|entry| {
                entry.phase == PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1
                    && entry.receipt == *receipt
                    && entry.spec.target() == identities[index]
                    && entry.spec.endpoint_generation() == endpoint_generation
                    && entry.spec.page_count() == receipt.page_count()
            })
        });
        matches.next().is_some() && matches.next().is_none()
    })
}

/// Architecture adapters must place their concrete move-only descriptor
/// mutation owner in this wrapper. A public MappingLease receipt or digest
/// cannot construct it.
#[must_use = "mapping effect custody must be composed into a protected MappingLease"]
pub(crate) struct ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner> {
    spec: ProtectedEndpointMappingLeaseSpecV1,
    effect_digest: [u8; 32],
    _architecture_owner: ArchitectureOwner,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Architecture journal contract consumed by the common protected-endpoint
/// composer.
///
/// The concrete owner must retain the exact unpublished root mutation and
/// roll it back from `Drop` until a later cohort frontier transfers it. The
/// common wrapper derives its spec and digest from this owner; callers cannot
/// supply a parallel expected spec or digest.
pub(crate) trait ProtectedEndpointArchitectureMappingCustodyV1 {
    fn protected_endpoint_mapping_spec(&self) -> ProtectedEndpointMappingLeaseSpecV1;
    fn protected_endpoint_mapping_resident_exact(&self) -> bool;
}

impl<ArchitectureOwner> ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner> {
    pub(crate) const fn spec(&self) -> ProtectedEndpointMappingLeaseSpecV1 {
        self.spec
    }
}

impl<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1>
    ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>
{
    fn binding_exact(&self) -> bool {
        self._architecture_owner.protected_endpoint_mapping_spec() == self.spec
            && self.effect_digest == protected_endpoint_mapping_spec_digest_v1(self.spec, 0)
    }

    fn resident_exact(&self) -> bool {
        self._architecture_owner
            .protected_endpoint_mapping_resident_exact()
            && self.binding_exact()
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn resident_exact_with_authority<Authority>(&self, authority: &Authority) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        authority.protected_endpoint_mapping_resident_with_authority_exact(
            &self._architecture_owner,
            self.spec,
        ) && self.binding_exact()
    }
}

/// Bind one concrete architecture journal to the common MappingLease owner.
/// The spec/digest have no caller-controlled input.
#[allow(
    dead_code,
    reason = "the full kernel architecture composers consume this; the focused MappingLease core omits them"
)]
pub(crate) fn bind_protected_endpoint_mapping_effect_owner<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
>(
    architecture_owner: ArchitectureOwner,
) -> Result<
    ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>,
    (ProtectedEndpointMappingLeaseErrorV1, ArchitectureOwner),
> {
    let spec = architecture_owner.protected_endpoint_mapping_spec();
    if !architecture_owner.protected_endpoint_mapping_resident_exact() {
        return Err((
            ProtectedEndpointMappingLeaseErrorV1::WrongMappingEffectOwner,
            architecture_owner,
        ));
    }
    Ok(ProtectedEndpointMappingEffectOwnerV1 {
        spec,
        effect_digest: protected_endpoint_mapping_spec_digest_v1(spec, 0),
        _architecture_owner: architecture_owner,
        _not_send_sync: PhantomData,
    })
}

#[cfg(test)]
#[allow(
    dead_code,
    reason = "the full kernel protected-endpoint tests consume this fixture; the focused core omits the composer"
)]
pub(crate) struct ProtectedEndpointHostMappingEffectOwnerV1 {
    spec: ProtectedEndpointMappingLeaseSpecV1,
    resident: core::cell::Cell<bool>,
    reads: core::cell::Cell<usize>,
}

#[cfg(test)]
impl ProtectedEndpointArchitectureMappingCustodyV1 for ProtectedEndpointHostMappingEffectOwnerV1 {
    fn protected_endpoint_mapping_spec(&self) -> ProtectedEndpointMappingLeaseSpecV1 {
        self.spec
    }

    fn protected_endpoint_mapping_resident_exact(&self) -> bool {
        self.reads.set(self.reads.get() + 1);
        self.resident.get()
    }
}

fn protected_endpoint_mapping_spec_digest_v1(
    spec: ProtectedEndpointMappingLeaseSpecV1,
    lease_id: u64,
) -> [u8; 32] {
    let target = spec.target();
    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_MAPPING_RECEIPT_DOMAIN_V1);
    hasher.update(lease_id.to_le_bytes());
    hasher.update(target.full_pid().to_le_bytes());
    hasher.update(target.root().to_le_bytes());
    hasher.update(target.root_generation().to_le_bytes());
    hasher.update(spec.endpoint_generation().to_le_bytes());
    hasher.update(spec.page_count().to_le_bytes());
    for range in spec.ranges() {
        hasher.update(range.start_va.to_le_bytes());
        hasher.update(range.byte_len.to_le_bytes());
        hasher.update(range.required_perms.to_le_bytes());
        hasher.update(range.reserved0.to_le_bytes());
    }
    for span in spec.spans() {
        hasher.update(span.range_index.to_le_bytes());
        hasher.update(span.first_page_index.to_le_bytes());
        hasher.update(span.physical_base.to_le_bytes());
        hasher.update(span.page_count.to_le_bytes());
        hasher.update(span.actual_perms.to_le_bytes());
    }
    hasher.finalize().into()
}

#[must_use = "protected MappingLease reservation must commit or release its guard"]
pub(crate) struct ProtectedEndpointMappingLeaseReservationV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
> {
    guard: Option<MutexGuard<'static, ProtectedEndpointMappingRegistryV1>>,
    slot_index: usize,
    entry: ProtectedEndpointMappingRegistryEntryV1,
    effect_owner: Option<ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>>,
    next_lease_id_after_commit: u64,
    _not_send_sync: PhantomData<*mut ()>,
}

pub(crate) fn reserve_protected_endpoint_mapping_lease<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
>(
    effect_owner: ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>,
) -> Result<
    ProtectedEndpointMappingLeaseReservationV1<ArchitectureOwner>,
    (
        ProtectedEndpointMappingLeaseErrorV1,
        ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>,
    ),
> {
    if !effect_owner.resident_exact() {
        return Err((
            ProtectedEndpointMappingLeaseErrorV1::WrongMappingEffectOwner,
            effect_owner,
        ));
    }
    let guard = PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock();
    let Some(slot_index) = guard.entries.iter().position(Option::is_none) else {
        return Err((
            ProtectedEndpointMappingLeaseErrorV1::CapacityExhausted,
            effect_owner,
        ));
    };
    let lease_id = guard.next_lease_id;
    let Some(next_lease_id_after_commit) = lease_id.checked_add(1).filter(|_| lease_id != 0) else {
        return Err((
            ProtectedEndpointMappingLeaseErrorV1::CapacityExhausted,
            effect_owner,
        ));
    };
    let spec = effect_owner.spec;
    let target = spec.target();
    let receipt_digest = protected_endpoint_mapping_spec_digest_v1(spec, lease_id);
    if receipt_digest == [0; 32] {
        return Err((
            ProtectedEndpointMappingLeaseErrorV1::WrongMappingEffectOwner,
            effect_owner,
        ));
    }
    let entry = ProtectedEndpointMappingRegistryEntryV1 {
        phase: PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1,
        spec,
        receipt: ProtectedEndpointMappingLeaseReceiptV1::new(
            lease_id,
            target.full_pid(),
            target.root(),
            target.root_generation(),
            spec.endpoint_generation(),
            spec.page_count(),
            receipt_digest,
        ),
    };
    Ok(ProtectedEndpointMappingLeaseReservationV1 {
        guard: Some(guard),
        slot_index,
        entry,
        effect_owner: Some(effect_owner),
        next_lease_id_after_commit,
        _not_send_sync: PhantomData,
    })
}

impl<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1>
    ProtectedEndpointMappingLeaseReservationV1<ArchitectureOwner>
{
    pub(crate) fn commit_hidden_infallible(
        mut self,
    ) -> ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner> {
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| protected_endpoint_mapping_fail_stop());
        if guard.entries.get(self.slot_index) != Some(&None)
            || guard.next_lease_id != self.entry.receipt.lease_id()
        {
            protected_endpoint_mapping_fail_stop();
        }
        guard.entries[self.slot_index] = Some(self.entry);
        guard.next_lease_id = self.next_lease_id_after_commit;
        drop(guard);
        ProtectedEndpointMappingLeaseOwnerV1 {
            slot_index: self.slot_index,
            entry: self.entry,
            effect_owner: ManuallyDrop::new(
                self.effect_owner
                    .take()
                    .unwrap_or_else(|| protected_endpoint_mapping_fail_stop()),
            ),
            phase: PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1,
            endpoint_set_digest: [0; 32],
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }
}

impl<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1> Drop
    for ProtectedEndpointMappingLeaseReservationV1<ArchitectureOwner>
{
    fn drop(&mut self) {
        self.guard.take();
        self.effect_owner.take();
    }
}

#[must_use = "protected MappingLease owner must roll back or remain retained"]
pub(crate) struct ProtectedEndpointMappingLeaseOwnerV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
> {
    slot_index: usize,
    entry: ProtectedEndpointMappingRegistryEntryV1,
    effect_owner: ManuallyDrop<ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>>,
    phase: u8,
    endpoint_set_digest: [u8; 32],
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1>
    ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner>
{
    pub(crate) const fn spec(&self) -> ProtectedEndpointMappingLeaseSpecV1 {
        self.entry.spec
    }

    pub(crate) const fn receipt(&self) -> ProtectedEndpointMappingLeaseReceiptV1 {
        self.entry.receipt
    }

    /// Structural custody only: gives no PTE coverage or mutation authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retained_binding_exact(&self) -> bool {
        !self.terminal
            && self.phase == PROTECTED_ENDPOINT_MAPPING_PHASE_VISIBLE_V1
            && self.entry.phase == PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1
            && self.endpoint_set_digest != [0; 32]
            && self.effect_owner.binding_exact()
            && self.effect_owner.spec == self.entry.spec
            && self.entry.spec.page_count() == self.entry.receipt.page_count()
            && self.entry.spec.target().full_pid() == self.entry.receipt.target_pid()
            && PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1
                .lock()
                .entries
                .get(self.slot_index)
                .is_some_and(|entry| *entry == Some(self.entry))
    }

    pub(crate) fn resident_exact(&self) -> bool {
        self.effect_owner.resident_exact()
            && self.effect_owner.spec == self.entry.spec
            && PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1
                .lock()
                .entries
                .get(self.slot_index)
                .is_some_and(|entry| *entry == Some(self.entry))
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(crate) fn resident_exact_with_authority<Authority>(&self, authority: &Authority) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        self.effect_owner.resident_exact_with_authority(authority)
            && self.effect_owner.spec == self.entry.spec
            && PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1
                .lock()
                .entries
                .get(self.slot_index)
                .is_some_and(|entry| *entry == Some(self.entry))
    }

    pub(crate) fn mark_visible_retained(
        &mut self,
        endpoint_set_digest: [u8; 32],
    ) -> Result<(), ProtectedEndpointMappingLeaseErrorV1> {
        if self.terminal
            || self.phase != PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1
            || self.entry.phase != PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1
            || endpoint_set_digest == [0; 32]
            || self.endpoint_set_digest != [0; 32]
            || !self.resident_exact()
        {
            return Err(ProtectedEndpointMappingLeaseErrorV1::IdentityDrift);
        }
        // The registry entry is immutable hidden-resident state. Selector
        // publication already made it reachable; this post-CAS hook may only
        // advance custody held inside the move-only owner.
        self.endpoint_set_digest = endpoint_set_digest;
        self.phase = PROTECTED_ENDPOINT_MAPPING_PHASE_VISIBLE_V1;
        Ok(())
    }

    fn rollback_hidden_in_place(&mut self) {
        if self.terminal || self.phase != PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1 {
            return;
        }
        // Keep the registry slot reserved until the concrete architecture
        // journal has removed the exact unpublished-root mappings. Releasing
        // the slot first would permit a new lease to reuse capacity while the
        // old page-table effect was still resident.
        let effect_owner = unsafe { ManuallyDrop::take(&mut self.effect_owner) };
        // From this point a panic/fail-stop must retain the registry entry,
        // never re-enter and take the same move-only journal twice.
        self.terminal = true;
        drop(effect_owner);
        let mut guard = PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock();
        let Some(entry) = guard.entries.get_mut(self.slot_index) else {
            protected_endpoint_mapping_fail_stop();
        };
        if *entry != Some(self.entry) {
            protected_endpoint_mapping_fail_stop();
        }
        *entry = None;
        drop(guard);
    }
}

impl<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1> Drop
    for ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner>
{
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        match self.phase {
            PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1 => self.rollback_hidden_in_place(),
            PROTECTED_ENDPOINT_MAPPING_PHASE_POISONED_V1 => {
                self.terminal = true;
            }
            PROTECTED_ENDPOINT_MAPPING_PHASE_VISIBLE_V1 => {
                self.terminal = true;
                protected_endpoint_mapping_fail_stop();
            }
            _ => protected_endpoint_mapping_fail_stop(),
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl
    ProtectedEndpointMappingLeaseOwnerV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
    >
{
    pub(crate) fn resident_in_pinned_pair_exact(
        &self,
        pinned: &crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
        pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    ) -> bool {
        self.retained_binding_exact()
            && self
                .effect_owner
                ._architecture_owner
                .resident_in_pinned_pair_exact(pinned, pair)
            && self.effect_owner.binding_exact()
    }
}

#[cold]
#[track_caller]
fn protected_endpoint_mapping_fail_stop() -> ! {
    #[cfg(test)]
    panic!("protected endpoint MappingLease custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MappingLeaseStopReason::ProtectedEndpointMapping,
        &[],
    );
}

#[cfg(any(test, target_arch = "aarch64"))]
const MAPPING_LEASE_TRANSIENT_OUTPUT_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.mapping_lease.transient_output.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MappingLeaseUnpublishedPidAttachBindingV1 {
    pub(super) binding_slot: usize,
    pub(super) full_pid: u32,
    pub(super) generation_root: u64,
    pub(super) root_generation: u64,
    pub(super) cap_table_owner_generation: u64,
    pub(super) address_identity: AddressSpaceIdentity,
    pub(super) address_space_incarnation: u64,
}

impl MappingLeaseUnpublishedPidAttachBindingV1 {
    /// The registry chooses the slot when it commits. The PID, address
    /// identity, owner, generations and incarnation all remain exact.
    pub(super) fn matches_preparation(self, expected: Self) -> bool {
        self == Self {
            binding_slot: self.binding_slot,
            ..expected
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Allocation-complete registry half of one same-PID replacement. Only the
/// published-owner adapter may create this from its exact predecessor. The
/// ordinary attach path keeps its existing duplicate-PID rejection.
#[must_use = "hidden image replacement must commit or restore its exact old state"]
#[derive(Debug)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct PreparedMappingLeaseImageReplacementV1 {
    old_binding: MappingLeaseUnpublishedPidAttachBindingV1,
    new_binding: MappingLeaseUnpublishedPidAttachBindingV1,
    space_index: usize,
    expected_spaces_len: usize,
    // New before materialization, old afterward. Keeping one state slot
    // avoids stacking multiple full inline transient-output inventories.
    local_state: Option<AddressSpaceLeaseState>,
    materialized: bool,
    terminal: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The complete old state is kept outside the new PID residency. Its registry
/// tombstone and marker can be removed only through this actual retained owner.
#[must_use = "old mapping state must survive until the exact old-memory terminal"]
#[derive(Debug)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct RetiredMappingLeaseImageStateV1 {
    old_binding: MappingLeaseUnpublishedPidAttachBindingV1,
    new_binding: MappingLeaseUnpublishedPidAttachBindingV1,
    state: AddressSpaceLeaseState,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedMappingLeaseImageReplacementV1 {
    pub(super) const fn new_binding(&self) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        self.new_binding
    }

    pub(super) const fn is_materialized(&self) -> bool {
        self.materialized
    }

    /// Post-selector work is a local move only. In particular this method
    /// performs no registry lookup, lock, allocation or mirror publication.
    pub(super) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> RetiredMappingLeaseImageStateV1 {
        if !self.materialized || self.terminal {
            super::mapping_lease_terminal_fail_stop();
        }
        let state = self
            .local_state
            .take()
            .unwrap_or_else(|| super::mapping_lease_terminal_fail_stop());
        self.terminal = true;
        RetiredMappingLeaseImageStateV1 {
            old_binding: self.old_binding,
            new_binding: self.new_binding,
            state,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedMappingLeaseImageReplacementV1 {
    fn drop(&mut self) {
        if self.materialized && !self.terminal {
            if let Some(state) = self.local_state.take() {
                core::mem::forget(state);
            }
            super::mapping_lease_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl RetiredMappingLeaseImageStateV1 {
    pub(super) const fn old_binding(&self) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        self.old_binding
    }

    pub(super) const fn new_binding(&self) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        self.new_binding
    }
}

#[derive(Debug)]
enum PreparedMappingLeaseAttachActionV1 {
    RegisterIdentity {
        expected_spaces_len: usize,
        state: AddressSpaceLeaseState,
    },
    NoopExact {
        space_index: usize,
        incarnation: u64,
        expected_members_len: usize,
    },
    Join {
        space_index: usize,
        incarnation: u64,
        expected_members_len: usize,
    },
}

/// Allocation-complete registry half of universal PID/root identity attach.
/// Preparing may reserve Vec capacity but never changes semantic membership.
#[must_use = "a prepared MappingLease attach must commit or be dropped before ProcTable mutation"]
#[derive(Debug)]
pub struct PreparedMappingLeaseAttachIdentityV1 {
    pid: u32,
    identity: AddressSpaceIdentity,
    action: PreparedMappingLeaseAttachActionV1,
    introduction: Option<PreparedRootMemberPublicationV1>,
}

/// Correlation with the one actual initial-export owner. This record cannot
/// authorize retirement; the production adapter requires its retained owner
/// and the exact admission/Proc release closure for that operation.
#[cfg(any(test, target_arch = "aarch64"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InitialImageExportMappingLeaseBindingV1 {
    pub(super) pid: u32,
    pub(super) identity: AddressSpaceIdentity,
    pub(super) root_generation: u64,
    pub(super) address_revision: u64,
    pub(super) request: MappingLeaseBindRequestV1,
    pub(super) receipt: MappingLeaseReceiptV1,
    pub(super) regions: [abi::initial_image_export::InitialImageExportRegionProjectionV1;
        abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
}

#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "prepared export lease must accompany the exact fresh attach"]
#[derive(Debug)]
pub(super) struct PreparedInitialImageExportMappingLeaseV1 {
    pub(super) binding: InitialImageExportMappingLeaseBindingV1,
    entry: MappingLeaseEntry,
}

/// Fresh-only allocation-complete registration for one unpublished
/// execution generation. No ordinary Noop/Join attach can enter this type.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains prepared unpublished registry custody; the Phase 6 lifecycle origin is not connected"
    )
)]
#[must_use = "unpublished MappingLease attach must commit hidden or be dropped"]
#[derive(Debug)]
pub(crate) struct PreparedMappingLeaseUnpublishedPidAttachV1 {
    inner: PreparedMappingLeaseAttachIdentityV1,
    // A move-only reservation. Cancellation can run while this registry
    // is already locked, so it must never acquire that lock in Drop.
    reservation: Arc<()>,
    // The slot is provisional until the final registry writer is held.
    binding: MappingLeaseUnpublishedPidAttachBindingV1,
}

/// Allocation-complete, non-decomposable preparation for the two fresh
/// MappingLease identities installed by the AArch64 initial-generation pair.
/// Both units of capacity are retained until the pair is dropped or both
/// slots are selected under the same registry writer at hidden commit.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "an unpublished MappingLease pair must commit hidden or be dropped"]
#[derive(Debug)]
pub(super) struct PreparedMappingLeaseUnpublishedPidAttachPairV1 {
    members: [PreparedMappingLeaseUnpublishedPidAttachV1; 2],
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains exact unpublished registry binding access; the Phase 6 lifecycle origin is not connected"
    )
)]
impl PreparedMappingLeaseUnpublishedPidAttachV1 {
    pub(super) const fn binding(&self) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        self.binding
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl PreparedMappingLeaseUnpublishedPidAttachPairV1 {
    pub(super) const fn bindings(&self) -> [MappingLeaseUnpublishedPidAttachBindingV1; 2] {
        [self.members[0].binding, self.members[1].binding]
    }
}

impl PreparedMappingLeaseAttachIdentityV1 {
    pub fn requires_empty_identity_writer(&self) -> bool {
        matches!(
            &self.action,
            PreparedMappingLeaseAttachActionV1::RegisterIdentity { .. }
                | PreparedMappingLeaseAttachActionV1::Join { .. }
        )
    }

    pub fn expected_incarnation(&self) -> Option<u64> {
        match &self.action {
            PreparedMappingLeaseAttachActionV1::RegisterIdentity { state, .. } => {
                Some(state.incarnation)
            }
            PreparedMappingLeaseAttachActionV1::NoopExact { incarnation, .. }
            | PreparedMappingLeaseAttachActionV1::Join { incarnation, .. } => Some(*incarnation),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingLeasePreparedAttachCommitV1 {
    incarnation: Option<u64>,
    joined: bool,
}

impl MappingLeasePreparedAttachCommitV1 {
    pub const fn joined(self) -> bool {
        self.joined
    }

    pub const fn incarnation(self) -> Option<u64> {
        self.incarnation
    }
}

impl MappingLeaseRegistry {
    pub const fn new() -> Self {
        Self {
            spaces: Vec::new(),
            pending_spaces: None,
            #[cfg(any(test, target_arch = "aarch64"))]
            initial_image_export_lease: None,
            retiring_spaces: Vec::new(),
            unpublished_pid_attaches: UnpublishedBindingSlots::new(),
            image_retirements: UnpublishedBindingSlots::new(),
            next_incarnation: 1,
            next_lease_id: 1,
        }
    }

    fn allocate_incarnation(&mut self) -> Result<u64, MappingLeaseKernelError> {
        let value = self.next_incarnation;
        if value == 0 {
            return Err(MappingLeaseKernelError::RangeExhausted);
        }
        self.next_incarnation = value
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        Ok(value)
    }

    fn allocate_lease_id(&mut self) -> Result<u64, MappingLeaseKernelError> {
        let value = self.next_lease_id;
        if value == 0 {
            return Err(MappingLeaseKernelError::RangeExhausted);
        }
        self.next_lease_id = value
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        Ok(value)
    }

    fn space_index_for_pid(&self, pid: u32) -> Option<usize> {
        self.spaces
            .iter()
            .position(|space| space.members.contains(&pid))
    }

    fn unpublished_pid_attach_binding_raw(
        &self,
        pid: u32,
    ) -> Result<Option<MappingLeaseUnpublishedPidAttachBindingV1>, ()> {
        let mut found = None;
        for binding in self.unpublished_pid_attaches.present().copied() {
            if binding.full_pid == pid {
                if found.replace(binding).is_some() {
                    return Err(());
                }
            }
        }
        Ok(found)
    }

    #[cfg(test)]
    pub(super) fn unpublished_pid_attach_binding(
        &self,
        pid: u32,
    ) -> Option<MappingLeaseUnpublishedPidAttachBindingV1> {
        self.unpublished_pid_attach_binding_raw(pid).ok().flatten()
    }

    #[cfg(test)]
    pub(super) fn inject_duplicate_unpublished_pid_attach_binding_for_test(
        &mut self,
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        let Some(binding_slot) = self
            .unpublished_pid_attaches
            .slots()
            .iter()
            .position(Option::is_none)
        else {
            return false;
        };
        if binding_slot == binding.binding_slot {
            return false;
        }
        self.unpublished_pid_attaches.set(
            binding_slot,
            Some(MappingLeaseUnpublishedPidAttachBindingV1 {
                binding_slot,
                ..binding
            }),
        );
        true
    }

    fn unpublished_pid_attach_binding_is_current_exact(
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
            binding.full_pid,
        )
        .is_some_and(|admission| {
            let identity = admission.identity();
            identity.full_pid() == binding.full_pid
                && identity.root() == binding.generation_root
                && identity.root_generation() == binding.root_generation
                && identity.cap_table_owner_generation() == binding.cap_table_owner_generation
        })
    }

    fn unpublished_pid_attach_is_current_exact(&self, pid: u32) -> bool {
        match self.unpublished_pid_attach_binding_raw(pid) {
            Ok(None) => true,
            Ok(Some(binding)) => Self::unpublished_pid_attach_binding_is_current_exact(binding),
            Err(()) => false,
        }
    }

    pub(super) fn unpublished_root_attach_is_current_exact(&self, root: u64) -> bool {
        // A missing/corrupt tombstone is never permission to revive an old
        // image root while its separate terminal owner is still outstanding.
        if self.image_retirement_marker_for_root(root) {
            return false;
        }
        let mut found = None;
        for binding in self.unpublished_pid_attaches.present().copied() {
            if binding.generation_root == root {
                if found.replace(binding).is_some() {
                    return false;
                }
            }
        }
        found.is_none_or(Self::unpublished_pid_attach_binding_is_current_exact)
    }

    fn visible_space_index_for_pid(&self, pid: u32) -> Option<usize> {
        self.unpublished_pid_attach_is_current_exact(pid)
            .then(|| self.space_index_for_pid(pid))
            .flatten()
    }

    fn space_index_for_root(&self, root: u64) -> Option<usize> {
        self.spaces
            .iter()
            .position(|space| space.identity.root == root)
    }

    fn visible_space_index_for_root(&self, root: u64) -> Option<usize> {
        self.unpublished_root_attach_is_current_exact(root)
            .then(|| self.space_index_for_root(root))
            .flatten()
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn has_unpublished_pid_attach_for_root(&self, root: u64) -> bool {
        self.unpublished_pid_attaches
            .present()
            .any(|binding| binding.generation_root == root)
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains fresh-install collision rejection; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn root_identity_occupied_for_fresh_install(&self, root: u64) -> bool {
        self.space_index_for_root(root).is_some() || self.image_retirement_marker_for_root(root)
    }

    fn retiring_index_for_root(&self, root: u64) -> Option<usize> {
        self.retiring_spaces
            .iter()
            .position(|space| space.root == root)
    }

    fn reserve_retirement_storage(
        &mut self,
        additional_slots: usize,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.retiring_spaces.len().saturating_add(additional_slots)
            > MAPPING_LEASE_MAX_ADDRESS_SPACES
        {
            return Err(MappingLeaseKernelError::NoMemory);
        }
        self.retiring_spaces
            .try_reserve(additional_slots)
            .map_err(|_| MappingLeaseKernelError::NoMemory)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn initial_image_export_identity_is_fresh(
        &self,
        pid: u32,
        identity: AddressSpaceIdentity,
    ) -> bool {
        abi::proc::exact_pid_identity_is_valid_v1(pid)
            && identity.is_complete()
            && self.space_index_for_pid(pid).is_none()
            && self.space_index_for_root(identity.root).is_none()
            && self.retiring_index_for_root(identity.root).is_none()
            && !self.unpublished_pid_attaches.present().any(|binding| {
                binding.full_pid == pid
                    || binding.generation_root == identity.root
                    || binding.address_identity.root == identity.root
            })
    }

    /// Reserve storage and a non-reusable incarnation, without inserting an
    /// address space or a common-selector hidden binding.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_initial_image_export_attach_identity(
        &mut self,
        pid: u32,
        identity: AddressSpaceIdentity,
    ) -> Result<PreparedMappingLeaseAttachIdentityV1, MappingLeaseKernelError> {
        if !self.initial_image_export_identity_is_fresh(pid, identity) {
            return Err(MappingLeaseKernelError::Busy);
        }
        let prepared = self.prepare_attach_pid_identity(pid, identity)?;
        let incarnation = prepared
            .expected_incarnation()
            .ok_or(MappingLeaseKernelError::Busy)?;
        if !self.initial_image_export_attach_is_current_exact(&prepared, pid, identity, incarnation)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(prepared)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn initial_image_export_attach_is_current_exact(
        &self,
        prepared: &PreparedMappingLeaseAttachIdentityV1,
        pid: u32,
        identity: AddressSpaceIdentity,
        incarnation: u64,
    ) -> bool {
        let PreparedMappingLeaseAttachActionV1::RegisterIdentity {
            expected_spaces_len,
            state,
        } = &prepared.action
        else {
            return false;
        };
        prepared.pid == pid
            && prepared.identity == identity
            && self.initial_image_export_identity_is_fresh(pid, identity)
            && self.spaces.len() == *expected_spaces_len
            && self.spaces.len() < self.spaces.capacity()
            && self.spaces.len() < MAPPING_LEASE_MAX_ADDRESS_SPACES
            && state.identity == identity
            && incarnation != 0
            && state.incarnation == incarnation
            && state.next_epoch == 1
            && state.mapping_generation == 1
            && state.permission_generation == 1
            && state.members.as_slice() == [pid]
            && state.leases.is_empty()
            && state.transient_outputs.is_empty()
            && !state.dying
    }

    /// The production caller holds one registry lock across this fallible
    /// fresh check and the existing allocation-free identity commit.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn commit_initial_image_export_attach_identity_exact(
        &mut self,
        prepared: PreparedMappingLeaseAttachIdentityV1,
        pid: u32,
        identity: AddressSpaceIdentity,
        incarnation: u64,
    ) -> Result<
        u64,
        (
            MappingLeaseKernelError,
            PreparedMappingLeaseAttachIdentityV1,
        ),
    > {
        if !self.initial_image_export_attach_is_current_exact(&prepared, pid, identity, incarnation)
        {
            return Err((MappingLeaseKernelError::Busy, prepared));
        }
        let committed = self.commit_prepared_attach_identity_infallible(prepared);
        assert!(committed.joined() && committed.incarnation() == Some(incarnation));
        Ok(incarnation)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_initial_image_export_mapping_lease(
        &mut self,
        prepared: &mut PreparedMappingLeaseAttachIdentityV1,
        root_generation: u64,
        address_revision: u64,
        regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
             abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    ) -> Result<PreparedInitialImageExportMappingLeaseV1, MappingLeaseKernelError> {
        let incarnation = prepared
            .expected_incarnation()
            .ok_or(MappingLeaseKernelError::Busy)?;
        if self.initial_image_export_lease.is_some()
            || root_generation == 0
            || address_revision == 0
            || !self.initial_image_export_attach_is_current_exact(
                prepared,
                prepared.pid,
                prepared.identity,
                incarnation,
            )
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let ranges = regions.map(|region| MappingLeaseRangeV1 {
            start_va: region.start_va,
            byte_len: region.byte_len,
            required_perms: region.guest_perms,
            reserved0: 0,
        });
        let spans = core::array::from_fn::<
            _,
            { abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1 },
            _,
        >(|index| {
            let region = regions[index];
            MappingLeasePhysicalSpanV1 {
                range_index: index as u32,
                first_page_index: 0,
                physical_base: region.physical_base,
                page_count: region.page_count,
                actual_perms: region.guest_perms,
            }
        });
        if regions.iter().enumerate().any(|(index, region)| {
            let permissions_match_writer = match region.writer_domain {
                abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1 => {
                    region.guest_perms == MAPPING_LEASE_PERM_READ
                        || region.guest_perms
                            == (MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE)
                }
                abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1
                | abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1 => {
                    region.guest_perms == MAPPING_LEASE_PERM_READ
                }
                _ => false,
            };
            region.index != index as u16
                || region.reserved0 != 0
                || region.allocation_generation == 0
                || region.allocation_generation == u64::MAX
                || !permissions_match_writer
                || region.extent_digest
                    != abi::initial_image_export::initial_image_export_extent_digest_v1(region)
                || region.physical_base == 0
                || region.physical_base % MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || u64::from(region.page_count).checked_mul(MAPPING_LEASE_PAGE_SIZE_V1)
                    != Some(region.byte_len)
                || region.physical_base.checked_add(region.byte_len).is_none()
                || !self.physical_reclaim_allowed(region.physical_base, region.byte_len)
                || regions[..index].iter().any(|previous| {
                    previous
                        .physical_base
                        .checked_add(previous.byte_len)
                        .is_none_or(|end| {
                            region.physical_base < end
                                && previous.physical_base < region.physical_base + region.byte_len
                        })
                })
        }) {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let lease_id = self.allocate_lease_id()?;
        let request = MappingLeaseBindRequestV1 {
            version: MAPPING_LEASE_VERSION_V1,
            header_len: size_of::<MappingLeaseBindRequestV1>() as u16,
            range_count: regions.len() as u32,
            client_request_id: lease_id,
            expected_address_space_incarnation: incarnation,
            ..Default::default()
        };
        let page_count = validate_mapping_lease_request_v1(&request, &ranges)
            .map_err(|_| MappingLeaseKernelError::Invalid)?;
        if page_count > abi::initial_image_export::INITIAL_IMAGE_EXPORT_MAX_PAGES_V1 {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let mut receipt = MappingLeaseReceiptV1 {
            version: MAPPING_LEASE_VERSION_V1,
            size: size_of::<MappingLeaseReceiptV1>() as u16,
            lease_id,
            client_request_id: lease_id,
            address_space_incarnation: incarnation,
            mapping_epoch: 1,
            range_count: regions.len() as u32,
            page_count,
            span_count: regions.len() as u32,
            required_span_count: regions.len() as u32,
            ..Default::default()
        };
        receipt.receipt_digest =
            mapping_lease_receipt_digest_v1(&request, &ranges, &receipt, &spans)
                .map_err(|_| MappingLeaseKernelError::Invalid)?;
        let entry = MappingLeaseEntry {
            request,
            receipt,
            ranges: clone_bounded(&ranges)?,
            spans: clone_bounded(&spans)?,
        };
        let PreparedMappingLeaseAttachActionV1::RegisterIdentity { state, .. } =
            &mut prepared.action
        else {
            return Err(MappingLeaseKernelError::Busy);
        };
        state
            .leases
            .try_reserve_exact(1)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        Ok(PreparedInitialImageExportMappingLeaseV1 {
            binding: InitialImageExportMappingLeaseBindingV1 {
                pid: prepared.pid,
                identity: prepared.identity,
                root_generation,
                address_revision,
                request,
                receipt,
                regions: *regions,
            },
            entry,
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn initial_image_export_entry_is_exact(
        binding: InitialImageExportMappingLeaseBindingV1,
        entry: &MappingLeaseEntry,
    ) -> bool {
        entry.request == binding.request
            && entry.receipt == binding.receipt
            && entry.ranges.len() == binding.regions.len()
            && entry.spans.len() == binding.regions.len()
            && binding.regions.iter().enumerate().all(|(index, region)| {
                entry.ranges[index]
                    == MappingLeaseRangeV1 {
                        start_va: region.start_va,
                        byte_len: region.byte_len,
                        required_perms: region.guest_perms,
                        reserved0: 0,
                    }
                    && entry.spans[index]
                        == MappingLeasePhysicalSpanV1 {
                            range_index: index as u32,
                            first_page_index: 0,
                            physical_base: region.physical_base,
                            page_count: region.page_count,
                            actual_perms: region.guest_perms,
                        }
            })
            && abi::mapping_lease::validate_mapping_lease_receipt_v1(
                &entry.request,
                &entry.ranges,
                &entry.receipt,
                &entry.spans,
            )
            .is_ok()
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn initial_image_export_mapping_commit_is_current_exact(
        &self,
        prepared: &PreparedMappingLeaseAttachIdentityV1,
        mapping: &PreparedInitialImageExportMappingLeaseV1,
    ) -> bool {
        let binding = mapping.binding;
        self.initial_image_export_lease.is_none()
            && binding.root_generation != 0
            && binding.address_revision != 0
            && self.initial_image_export_attach_is_current_exact(
                prepared,
                binding.pid,
                binding.identity,
                binding.receipt.address_space_incarnation,
            )
            && matches!(&prepared.action, PreparedMappingLeaseAttachActionV1::RegisterIdentity { state, .. } if state.leases.capacity() >= 1)
            && Self::initial_image_export_entry_is_exact(binding, &mapping.entry)
            && binding
                .regions
                .iter()
                .all(|region| self.physical_reclaim_allowed(region.physical_base, region.byte_len))
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn commit_initial_image_export_mapping_lease_infallible(
        &mut self,
        prepared: PreparedMappingLeaseAttachIdentityV1,
        mapping: PreparedInitialImageExportMappingLeaseV1,
    ) -> InitialImageExportMappingLeaseBindingV1 {
        assert!(self.initial_image_export_mapping_commit_is_current_exact(&prepared, &mapping));
        let binding = mapping.binding;
        let incarnation = self
            .commit_initial_image_export_attach_identity_exact(
                prepared,
                binding.pid,
                binding.identity,
                binding.receipt.address_space_incarnation,
            )
            .unwrap_or_else(|_| panic!("fresh initial-export attach changed under registry lock"));
        let state = self
            .spaces
            .last_mut()
            .expect("fresh initial-export address space");
        assert!(
            state.identity == binding.identity
                && state.incarnation == incarnation
                && state.leases.is_empty()
                && state.leases.capacity() >= 1
        );
        state.leases.push(mapping.entry);
        state.next_epoch = 2;
        self.initial_image_export_lease = Some(binding);
        binding
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn initial_image_export_lease_is_resident_exact(
        &self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> bool {
        self.initial_image_export_lease == Some(binding)
            && self.space_index_for_pid(binding.pid).and_then(|index| self.spaces.get(index)).is_some_and(|state| {
                state.identity == binding.identity && state.incarnation == binding.receipt.address_space_incarnation
                    && state.members.as_slice() == [binding.pid] && !state.dying
                    // Ordinary transactions outside the leased ranges may
                    // advance these counters without replacing this lease.
                    && state.mapping_generation != 0 && state.permission_generation != 0
                    && state.leases.iter().filter(|entry| entry.receipt.lease_id == binding.receipt.lease_id).count() == 1
                    && state.leases.iter().any(|entry| Self::initial_image_export_entry_is_exact(binding, entry))
            })
            && self.retiring_index_for_root(binding.identity.root).is_none()
            && !self.has_unpublished_pid_attach_for_root(binding.identity.root)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn initial_image_export_virtual_mutation_allowed_exact(
        &self,
        binding: InitialImageExportMappingLeaseBindingV1,
        root: u64,
        start: u64,
        len: u64,
    ) -> bool {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        root == binding.identity.root
            && len != 0
            && self.initial_image_export_lease_is_resident_exact(binding)
            && binding.regions.iter().any(|region| {
                region.start_va <= start
                    && region
                        .start_va
                        .checked_add(region.byte_len)
                        .is_some_and(|limit| end <= limit)
            })
            && self
                .spaces
                .iter()
                .filter(|state| state.identity.root == root)
                .all(|state| {
                    !state
                        .leases
                        .iter()
                        .filter(|entry| entry.receipt.lease_id != binding.receipt.lease_id)
                        .any(|entry| {
                            entry.ranges.iter().any(|range| {
                                range
                                    .start_va
                                    .checked_add(range.byte_len)
                                    .is_none_or(|limit| start < limit && range.start_va < end)
                            })
                        })
                        && state.transient_outputs.is_empty()
                })
    }

    /// Check the whole retirement prefix before any export leaf is removed.
    /// The caller holds actual closure custody plus the lifecycle/registry
    /// locks; the one excluded lease remains owned until terminal readback.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn initial_image_export_retirement_ready_exact(
        &self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> bool {
        self.initial_image_export_lease_is_resident_exact(binding)
            && self.space_index_for_pid(binding.pid).is_some_and(|index| {
                let state = &self.spaces[index];
                state.leases.len() == 1 && state.transient_outputs.is_empty()
            })
            && binding.regions.iter().all(|region| {
                self.physical_reclaim_allowed_except_lease(
                    region.physical_base,
                    region.byte_len,
                    Some((
                        binding.receipt.address_space_incarnation,
                        binding.receipt.lease_id,
                    )),
                )
            })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_initial_image_export_teardown_storage(
        &mut self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> Result<(), MappingLeaseKernelError> {
        if !self.initial_image_export_retirement_ready_exact(binding)
            || self.space_index_for_pid(binding.pid).is_none()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        self.reserve_retirement_storage(1)
    }

    /// Revalidate the prepared empty-row transition under the same lifecycle
    /// exclusion. Storage reservation is not authority and may not stand in
    /// for exact identity, terminal completion, or absence of other custody.
    #[cfg(any(test, target_arch = "aarch64"))]
    fn initial_image_export_teardown_is_current_exact(
        &self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> bool {
        self.initial_image_export_lease.is_none()
            && self.space_index_for_pid(binding.pid).is_some_and(|index| {
                let state = &self.spaces[index];
                state.identity == binding.identity
                    && state.incarnation == binding.receipt.address_space_incarnation
                    && state.members.as_slice() == [binding.pid]
                    && state.leases.is_empty()
                    && state.transient_outputs.is_empty()
                    && !state.dying
            })
            && self.unpublished_pid_attach_binding_raw(binding.pid) == Ok(None)
            && !self.has_unpublished_pid_attach_for_root(binding.identity.root)
            && self
                .retiring_index_for_root(binding.identity.root)
                .is_none()
            && self
                .retiring_spaces
                .len()
                .checked_add(1)
                .is_some_and(|required| {
                    required <= MAPPING_LEASE_MAX_ADDRESS_SPACES
                        && required <= self.retiring_spaces.capacity()
                })
            && binding
                .regions
                .iter()
                .all(|region| self.physical_reclaim_allowed(region.physical_base, region.byte_len))
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn detach_initial_image_export_teardown_exact(
        &mut self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> Result<(), MappingLeaseKernelError> {
        if !self.initial_image_export_teardown_is_current_exact(binding) {
            return Err(MappingLeaseKernelError::Busy);
        }
        self.detach_pid_for_root_teardown(
            binding.pid,
            MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
            true,
        )?;
        assert!(
            self.is_root_retiring(binding.identity.root)
                && !self.has_live_root(binding.identity.root),
            "initial-export empty teardown must be exclusive"
        );
        Ok(())
    }

    /// The parent adapter supplies actual terminal custody; no scalar public
    /// rollback path may remove this lease.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn remove_initial_image_export_lease_after_terminal_exact(
        &mut self,
        binding: InitialImageExportMappingLeaseBindingV1,
    ) -> bool {
        if !self.initial_image_export_retirement_ready_exact(binding) {
            return false;
        }
        let space_index = self
            .space_index_for_pid(binding.pid)
            .expect("validated export PID");
        let state = &mut self.spaces[space_index];
        let index = state
            .leases
            .iter()
            .position(|entry| entry.receipt == binding.receipt)
            .expect("validated export lease");
        state.leases.remove(index);
        self.initial_image_export_lease = None;
        true
    }

    /// A Proc registration may hold its root only in the unpublished local
    /// owner. Account for that introduction before it can attach the root.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_root_member_introduction(
        &self,
        pid: u32,
        root: u64,
    ) -> Result<Option<RootMemberIntroductionV1>, MappingLeaseKernelError> {
        if pid == 0 || root == 0 {
            return Err(MappingLeaseKernelError::Invalid);
        }
        if self.retiring_index_for_root(root).is_some()
            || !self.unpublished_root_attach_is_current_exact(root)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let Some(index) = self.space_index_for_root(root) else {
            return Ok(None);
        };
        let state = &self.spaces[index];
        if state.dying {
            return Err(MappingLeaseKernelError::Busy);
        }
        state
            .member_admission
            .introduce(pid)
            .map(Some)
            .map_err(member_admission_error)
    }

    /// Validate the retained ticket while still reversible. It remains a
    /// pending obligation until the actual Proc publication has finished.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_root_member_publication(
        &self,
        ticket: RootMemberIntroductionV1,
        pid: u32,
        root: u64,
    ) -> Result<PreparedRootMemberPublicationV1, (MappingLeaseKernelError, RootMemberIntroductionV1)>
    {
        let Some(index) = self.space_index_for_root(root) else {
            return Err((MappingLeaseKernelError::Busy, ticket));
        };
        let state = &self.spaces[index];
        if state.dying
            || self.retiring_index_for_root(root).is_some()
            || !self.unpublished_root_attach_is_current_exact(root)
        {
            return Err((MappingLeaseKernelError::Busy, ticket));
        }
        state
            .member_admission
            .prepare_publication(ticket, pid)
            .map_err(|ticket| (MappingLeaseKernelError::Busy, ticket))
    }

    /// Whether `pid` shares `root` with another member (`None`: no such
    /// root, or `pid` is not a member). A caller's own image swap refuses a
    /// shared root at once instead of asking for a retry it cannot win.
    pub fn root_shared_with_another_member(&self, pid: u32, root: u64) -> Option<bool> {
        let members = self.spaces[self.space_index_for_root(root)?]
            .members
            .as_slice();
        members.contains(&pid).then_some(members.len() > 1)
    }

    /// Whether every member of `root` is one of `group`.
    pub fn root_held_only_by(&self, root: u64, group: &[u32]) -> bool {
        self.space_index_for_root(root).is_some_and(|index| {
            let members = self.spaces[index].members.as_slice();
            members.iter().all(|member| group.contains(member))
        })
    }

    /// Participant exclusion only. Execution, address mutation and root
    /// replacement need their own exact owners; this does not grant them.
    pub fn prepare_single_root_member_exclusion(
        &self,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> Result<RootMemberExclusionV1, MappingLeaseKernelError> {
        let index = self
            .space_index_for_root(root)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let state = &self.spaces[index];
        if pid == 0
            || state.incarnation != incarnation
            || state.members.as_slice() != [pid]
            || state.dying
            || self.retiring_index_for_root(root).is_some()
            || !self.unpublished_root_attach_is_current_exact(root)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        state
            .member_admission
            .exclude()
            .map_err(member_admission_error)
    }

    pub(super) fn root_member_install_allowed(&self, root: u64) -> bool {
        self.space_index_for_root(root)
            .is_none_or(|index| self.spaces[index].member_admission.install_allowed())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_root_member_retirement(
        &self,
        pid: u32,
        root: u64,
    ) -> Result<RootMemberRetirementV1, MappingLeaseKernelError> {
        let index = self
            .space_index_for_pid(pid)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let state = &self.spaces[index];
        if root == 0
            || state.identity.root != root
            || state.members.as_slice() != [pid]
            || state.dying
            || !self.unpublished_root_attach_is_current_exact(root)
            || self.retiring_index_for_root(root).is_some()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        state
            .member_admission
            .reserve_retirement()
            .map_err(member_admission_error)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Freeze introductions to a live root while exactly one non-owning
    /// member changes address spaces. The survivor is an actual member of
    /// this incarnation. The returned guard cannot retire or reclaim it.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_shared_member_departure(
        &self,
        departing: u32,
        survivor: u32,
        root: u64,
        incarnation: u64,
    ) -> Result<SharedMemberDepartureV1, MappingLeaseKernelError> {
        if !abi::proc::exact_pid_identity_is_valid_v1(departing)
            || !abi::proc::exact_pid_identity_is_valid_v1(survivor)
            || departing == survivor
            || abi::proc::pid_slot_v1(departing) == abi::proc::pid_slot_v1(survivor)
            || self.unpublished_pid_attach_binding_raw(departing) != Ok(None)
            || !self.unpublished_root_attach_is_current_exact(root)
            || self.retiring_index_for_root(root).is_some()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let space = self
            .visible_space_index_for_pid(departing)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let state = &self.spaces[space];
        if self.visible_space_index_for_pid(survivor) != Some(space)
            || state.identity.root != root
            || state.incarnation != incarnation
            || state.dying
            || state
                .transient_outputs
                .iter()
                .any(|o| o.snapshot.full_pid == departing)
            || self
                .initial_image_export_lease
                .is_some_and(|e| e.pid == departing)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let member = state
            .members
            .iter()
            .position(|p| *p == departing)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let guard = state
            .member_admission
            .exclude()
            .map_err(member_admission_error)?;
        Ok(SharedMemberDepartureV1 {
            departing,
            survivor,
            root,
            incarnation,
            member,
            guard,
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn prepare_shared_member_image(
        &mut self,
        source: &SharedMemberDepartureV1,
        successor: AddressSpaceIdentity,
        root_generation: u64,
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        if successor.root == source.root {
            return Err(MappingLeaseKernelError::Invalid);
        }
        source.member_index(self)?;
        self.prepare_fresh_pid_attach_at_exact(
            source.departing,
            successor.root,
            root_generation,
            u64::from(source.departing),
            successor,
            0,
        )
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn validate_shared_member_image(
        &self,
        source: &SharedMemberDepartureV1,
        successor: &mut PreparedMappingLeaseUnpublishedPidAttachV1,
    ) -> Result<usize, MappingLeaseKernelError> {
        let binding = successor.binding();
        let index = source.member_index(self)?;
        if binding.full_pid != source.departing
            || binding.generation_root == source.root
            || !self.select_fresh_placement(successor, 0)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(index)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn materialize_validated_shared_member_image(
        &mut self,
        source: &SharedMemberDepartureV1,
        index: usize,
        successor: PreparedMappingLeaseUnpublishedPidAttachV1,
    ) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        let state = &self.spaces[index];
        assert!(
            state.identity.root == source.root
                && state.incarnation == source.incarnation
                && state.members.get(source.member) == Some(&source.departing)
                && state.members.contains(&source.survivor)
                && source.guard.holds(&state.member_admission)
        );
        self.spaces[index].members.remove(source.member);
        self.commit_placed_unpublished_attach(successor)
    }

    #[cfg(test)]
    fn materialize_shared_member_image(
        &mut self,
        source: &SharedMemberDepartureV1,
        mut successor: PreparedMappingLeaseUnpublishedPidAttachV1,
    ) -> Result<MappingLeaseUnpublishedPidAttachBindingV1, MappingLeaseKernelError> {
        let index = self.validate_shared_member_image(source, &mut successor)?;
        Ok(self.materialize_validated_shared_member_image(source, index, successor))
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn restore_shared_member_image(
        &mut self,
        source: &SharedMemberDepartureV1,
        successor: MappingLeaseUnpublishedPidAttachBindingV1,
    ) {
        assert!(
            successor.full_pid == source.departing
                && successor.generation_root != source.root
                && self.unpublished_pid_attach_resident_exact(successor)
        );
        let index = self
            .space_index_for_root(source.root)
            .expect("held surviving root");
        let state = &self.spaces[index];
        assert!(
            source.guard.holds(&state.member_admission)
                && state.incarnation == source.incarnation
                && state.members.contains(&source.survivor)
                && !state.members.contains(&source.departing)
                && state.members.len() < state.members.capacity()
                && source.member <= state.members.len()
        );
        assert!(self.rollback_unpublished_pid_attach_hidden_exact(successor));
        let index = self
            .space_index_for_root(source.root)
            .expect("held surviving root");
        self.spaces[index]
            .members
            .insert(source.member, source.departing);
    }

    pub fn prepare_attach_pid_identity(
        &mut self,
        pid: u32,
        identity: AddressSpaceIdentity,
    ) -> Result<PreparedMappingLeaseAttachIdentityV1, MappingLeaseKernelError> {
        if pid == 0 || !identity.is_complete() {
            return Err(MappingLeaseKernelError::Invalid);
        }
        if !self.unpublished_pid_attach_is_current_exact(pid)
            || !self.unpublished_root_attach_is_current_exact(identity.root)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        if let Some(space_index) = self.space_index_for_pid(pid) {
            let state = &self.spaces[space_index];
            if state.identity != identity || state.dying {
                return Err(MappingLeaseKernelError::Busy);
            }
            if self.retiring_index_for_root(identity.root).is_some() {
                return Err(MappingLeaseKernelError::Busy);
            }
            return Ok(PreparedMappingLeaseAttachIdentityV1 {
                pid,
                identity,
                action: PreparedMappingLeaseAttachActionV1::NoopExact {
                    space_index,
                    incarnation: state.incarnation,
                    expected_members_len: state.members.len(),
                },
                introduction: Some(prepare_member_attach(state, pid)?),
            });
        }
        if self.retiring_index_for_root(identity.root).is_some() {
            return Err(MappingLeaseKernelError::Busy);
        }
        let Some(space_index) = self.space_index_for_root(identity.root) else {
            return self.prepare_new_address_space(pid, identity);
        };
        #[cfg(any(test, target_arch = "aarch64"))]
        if self
            .initial_image_export_lease
            .is_some_and(|binding| binding.identity.root == identity.root)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let state = &mut self.spaces[space_index];
        if state.identity != identity || state.dying {
            return Err(MappingLeaseKernelError::Busy);
        }
        if state.members.len() >= MAPPING_LEASE_MAX_ADDRESS_SPACE_MEMBERS {
            return Err(MappingLeaseKernelError::NoMemory);
        }
        state
            .members
            .try_reserve(1)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        Ok(PreparedMappingLeaseAttachIdentityV1 {
            pid,
            identity,
            action: PreparedMappingLeaseAttachActionV1::Join {
                space_index,
                incarnation: state.incarnation,
                expected_members_len: state.members.len(),
            },
            introduction: Some(prepare_member_attach(state, pid)?),
        })
    }

    /// Every binding slot occupied by an attachment or a retirement is
    /// backed by a resident space (a retirement keeps an empty tombstone).
    /// Reserving an additional space therefore also guarantees a free slot.
    fn reserve_space_capacity(&mut self) -> Result<(), MappingLeaseKernelError> {
        let additional = self.pending_spaces.as_ref().map_or(1, Arc::strong_count);
        if self.spaces.len() + additional > MAPPING_LEASE_MAX_ADDRESS_SPACES {
            return Err(MappingLeaseKernelError::NoMemory);
        }
        self.spaces
            .try_reserve(additional)
            .map_err(|_| MappingLeaseKernelError::NoMemory)
    }

    fn free_binding_slot(&self, ordinal: usize) -> Result<usize, MappingLeaseKernelError> {
        self.unpublished_pid_attaches
            .slots()
            .iter()
            .zip(self.image_retirements.slots())
            .enumerate()
            .filter_map(|(i, (live, old))| (live.is_none() && old.is_none()).then_some(i))
            .nth(ordinal)
            .ok_or(MappingLeaseKernelError::NoMemory)
    }

    fn prepare_new_address_space(
        &mut self,
        pid: u32,
        identity: AddressSpaceIdentity,
    ) -> Result<PreparedMappingLeaseAttachIdentityV1, MappingLeaseKernelError> {
        self.reserve_space_capacity()?;
        let expected_spaces_len = self.spaces.len();
        let incarnation = self.allocate_incarnation()?;
        let members = clone_bounded(&[pid])?;
        Ok(PreparedMappingLeaseAttachIdentityV1 {
            pid,
            identity,
            action: PreparedMappingLeaseAttachActionV1::RegisterIdentity {
                expected_spaces_len,
                state: AddressSpaceLeaseState {
                    identity,
                    incarnation,
                    member_admission: RootMemberAdmissionV1::try_new(identity.root, incarnation)
                        .map_err(member_admission_error)?,
                    next_epoch: 1,
                    mapping_generation: 1,
                    permission_generation: 1,
                    members,
                    leases: Vec::new(),
                    transient_outputs: heapless::Vec::new(),
                    dying: false,
                },
            },
            introduction: None,
        })
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact unpublished registry preparation; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn prepare_unpublished_pid_attach_exact(
        &mut self,
        full_pid: u32,
        generation_root: u64,
        root_generation: u64,
        cap_table_owner_generation: u64,
        address_identity: AddressSpaceIdentity,
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        self.prepare_unpublished_pid_attach_at_exact(
            (
                full_pid,
                generation_root,
                root_generation,
                cap_table_owner_generation,
                address_identity,
            ),
            0,
        )
    }

    /// Failure to reserve the second space drops the first reservation.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_unpublished_pid_attach_pair_exact(
        &mut self,
        members: [(u32, u64, u64, u64, AddressSpaceIdentity); 2],
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachPairV1, MappingLeaseKernelError> {
        let [first, second] = members;
        if first.0 == second.0 || first.1 == second.1 || first.4.root == second.4.root {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let first = self.prepare_unpublished_pid_attach_at_exact(first, 0)?;
        let second = self.prepare_unpublished_pid_attach_at_exact(second, 1)?;
        Ok(PreparedMappingLeaseUnpublishedPidAttachPairV1 {
            members: [first, second],
        })
    }

    fn prepare_unpublished_pid_attach_at_exact(
        &mut self,
        (pid, root, generation, owner, address): (u32, u64, u64, u64, AddressSpaceIdentity),
        ordinal: usize,
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        if self.space_index_for_pid(pid).is_some() {
            return Err(MappingLeaseKernelError::Busy);
        }
        self.prepare_fresh_pid_attach_at_exact(pid, root, generation, owner, address, ordinal)
    }

    fn prepare_fresh_pid_attach_at_exact(
        &mut self,
        full_pid: u32,
        generation_root: u64,
        root_generation: u64,
        cap_table_owner_generation: u64,
        address_identity: AddressSpaceIdentity,
        ordinal: usize,
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        let binding_slot = self.free_binding_slot(ordinal)?;
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || generation_root == 0
            || root_generation == 0
            || cap_table_owner_generation != u64::from(full_pid)
            || address_identity.root != generation_root
            || self.unpublished_pid_attaches.present().any(|binding| {
                binding.full_pid == full_pid || binding.generation_root == generation_root
            })
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        if !address_identity.is_complete() {
            return Err(MappingLeaseKernelError::Invalid);
        }
        if self.root_identity_occupied_for_fresh_install(generation_root)
            || self.retiring_index_for_root(generation_root).is_some()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let inner = self.prepare_new_address_space(full_pid, address_identity)?;
        let PreparedMappingLeaseAttachActionV1::RegisterIdentity { state, .. } = &inner.action
        else {
            return Err(MappingLeaseKernelError::Busy);
        };
        if state.identity != address_identity
            || state.incarnation == 0
            || state.members.as_slice() != [full_pid]
            || !state.leases.is_empty()
            || !state.transient_outputs.is_empty()
            || state.dying
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        if self.pending_spaces.is_none() {
            self.pending_spaces =
                Some(Arc::try_new(()).map_err(|_| MappingLeaseKernelError::NoMemory)?);
        }
        let pending = self
            .pending_spaces
            .as_ref()
            .ok_or(MappingLeaseKernelError::NoMemory)?;
        Ok(PreparedMappingLeaseUnpublishedPidAttachV1 {
            reservation: pending.clone(),
            binding: MappingLeaseUnpublishedPidAttachBindingV1 {
                binding_slot,
                full_pid,
                generation_root,
                root_generation,
                cap_table_owner_generation,
                address_identity,
                address_space_incarnation: state.incarnation,
            },
            inner,
        })
    }

    /// A different CPU can have registered or retired an unrelated space
    /// since prepare. Only the slot and append position may move. Check
    /// the reservation's registry and the exact identity before rebasing.
    fn select_fresh_placement(
        &self,
        prepared: &mut PreparedMappingLeaseUnpublishedPidAttachV1,
        ordinal: usize,
    ) -> bool {
        let binding = prepared.binding;
        let PreparedMappingLeaseAttachActionV1::RegisterIdentity {
            expected_spaces_len,
            state,
        } = &mut prepared.inner.action
        else {
            return false;
        };
        if !self
            .pending_spaces
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &prepared.reservation))
            || self.spaces.len() + ordinal >= self.spaces.capacity()
            || self.spaces.len() + ordinal >= MAPPING_LEASE_MAX_ADDRESS_SPACES
            || prepared.inner.pid != binding.full_pid
            || prepared.inner.identity != binding.address_identity
            || binding.cap_table_owner_generation != u64::from(binding.full_pid)
            || binding.generation_root != binding.address_identity.root
            || binding.root_generation == 0
            || state.identity != binding.address_identity
            || state.incarnation != binding.address_space_incarnation
            || state.incarnation == 0
            || state.members.as_slice() != [binding.full_pid]
            || !state.leases.is_empty()
            || !state.transient_outputs.is_empty()
            || state.dying
            || self.root_identity_occupied_for_fresh_install(binding.generation_root)
            || self
                .retiring_index_for_root(binding.generation_root)
                .is_some()
            || self.unpublished_pid_attaches.present().any(|resident| {
                resident.full_pid == binding.full_pid
                    || resident.generation_root == binding.generation_root
            })
        {
            return false;
        }
        let Ok(slot) = self.free_binding_slot(ordinal) else {
            return false;
        };
        prepared.binding.binding_slot = slot;
        *expected_spaces_len = self.spaces.len() + ordinal;
        true
    }

    /// Validate the complete pair prestate before either member becomes
    /// semantically resident, then commit both while retaining this one
    /// registry lock. No externally observable one-member prefix exists.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn commit_unpublished_pid_attach_pair_hidden_infallible(
        &mut self,
        mut prepared: PreparedMappingLeaseUnpublishedPidAttachPairV1,
    ) -> [MappingLeaseUnpublishedPidAttachBindingV1; 2] {
        let [first, second] = prepared.bindings();
        assert!(
            first.full_pid != second.full_pid
                && first.generation_root != second.generation_root
                && first.address_identity.root != second.address_identity.root
                && first.address_space_incarnation != second.address_space_incarnation
                && prepared
                    .members
                    .iter_mut()
                    .enumerate()
                    .all(|(ordinal, member)| {
                        self.space_index_for_pid(member.binding.full_pid).is_none()
                            && self.select_fresh_placement(member, ordinal)
                    }),
            "unpublished MappingLease pair reservation drifted before atomic hidden commit"
        );
        let bindings = prepared.bindings();
        assert_ne!(bindings[0].binding_slot, bindings[1].binding_slot);
        let [first, second] = prepared.members;
        let first = self.commit_placed_unpublished_attach(first);
        let second = self.commit_placed_unpublished_attach(second);
        assert!(
            [first, second] == bindings
                && self.unpublished_pid_attach_resident_exact(first)
                && self.unpublished_pid_attach_resident_exact(second),
            "unpublished MappingLease pair did not become exact hidden residents"
        );
        [first, second]
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains infallible hidden registry commit; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn commit_unpublished_pid_attach_hidden_infallible(
        &mut self,
        mut prepared: PreparedMappingLeaseUnpublishedPidAttachV1,
    ) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        assert!(
            self.space_index_for_pid(prepared.binding.full_pid)
                .is_none()
                && self.select_fresh_placement(&mut prepared, 0),
            "unpublished MappingLease attach reservation drifted before hidden commit"
        );
        self.commit_placed_unpublished_attach(prepared)
    }

    /// No allocation or fallible re-preparation between the two members.
    fn commit_placed_unpublished_attach(
        &mut self,
        prepared: PreparedMappingLeaseUnpublishedPidAttachV1,
    ) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        let binding = prepared.binding;
        assert!(
            self.unpublished_pid_attaches.slots()[binding.binding_slot].is_none()
                && self.image_retirements.slots()[binding.binding_slot].is_none()
        );
        let receipt = self.commit_prepared_attach_identity_infallible(prepared.inner);
        assert!(
            receipt.joined() && receipt.incarnation() == Some(binding.address_space_incarnation),
            "fresh unpublished MappingLease attach did not commit exact identity"
        );
        self.unpublished_pid_attaches
            .set(binding.binding_slot, Some(binding));
        binding
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact hidden residency checks; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn unpublished_pid_attach_resident_exact(
        &self,
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        if self
            .unpublished_pid_attaches
            .slots()
            .get(binding.binding_slot)
            != Some(&Some(binding))
            || self.unpublished_pid_attach_binding_raw(binding.full_pid) != Ok(Some(binding))
            || self
                .unpublished_pid_attaches
                .present()
                .filter(|resident| resident.generation_root == binding.generation_root)
                .count()
                != 1
        {
            return false;
        }
        self.space_index_for_pid(binding.full_pid)
            .and_then(|index| self.spaces.get(index))
            .is_some_and(|state| {
                state.identity == binding.address_identity
                    && state.incarnation == binding.address_space_incarnation
                    && state.members.as_slice() == [binding.full_pid]
                    && state.leases.is_empty()
                    && state.transient_outputs.is_empty()
                    && !state.dying
                    && self
                        .retiring_index_for_root(binding.generation_root)
                        .is_none()
            })
    }

    #[allow(
        dead_code,
        reason = "the full kernel armed runtime owner consumes this; the focused MappingLease core omits that wrapper"
    )]
    pub(super) fn unpublished_pid_attach_terminal_removed_exact(
        &self,
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        self.unpublished_pid_attaches
            .slots()
            .get(binding.binding_slot)
            == Some(&None)
            && self.unpublished_pid_attach_binding_raw(binding.full_pid) == Ok(None)
            && !self
                .unpublished_pid_attaches
                .present()
                .any(|resident| resident.generation_root == binding.generation_root)
            && self.space_index_for_pid(binding.full_pid).is_none()
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Dedicated replacement admission. The caller has consumed the actual
    /// published predecessor and claimed its exact mirror writer; scalars here
    /// are comparisons, never an alternate ordinary attach authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_image_mapping_replacement_exact(
        &mut self,
        old: MappingLeaseUnpublishedPidAttachBindingV1,
        new_root: u64,
        new_root_generation: u64,
        new_address: AddressSpaceIdentity,
        exclusion: &RootMemberExclusionV1,
    ) -> Result<PreparedMappingLeaseImageReplacementV1, MappingLeaseKernelError> {
        if !self.unpublished_pid_attach_resident_exact(old)
            || new_root == 0
            || new_root == old.generation_root
            || new_root_generation == 0
            || new_address.root != new_root
            || !new_address.is_complete()
            || self.image_retirements.slots().get(old.binding_slot) != Some(&None)
            || self.image_retirement_marker_for_root(new_root)
            || self.space_index_for_root(new_root).is_some()
            || self.retiring_index_for_root(new_root).is_some()
            || self
                .unpublished_pid_attaches
                .present()
                .any(|binding| binding.generation_root == new_root)
            || !exclusion.matches(old.generation_root, old.address_space_incarnation)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        #[cfg(any(test, target_arch = "aarch64"))]
        if self.initial_image_export_lease.is_some_and(|binding| {
            binding.pid == old.full_pid
                || binding.identity.root == old.generation_root
                || binding.identity.root == new_root
        }) {
            return Err(MappingLeaseKernelError::Busy);
        }
        let space_index = self
            .space_index_for_pid(old.full_pid)
            .ok_or(MappingLeaseKernelError::Busy)?;
        let old_state = &self.spaces[space_index];
        if !old_state.member_admission.is_excluded() {
            return Err(MappingLeaseKernelError::Busy);
        }
        // Both records and every heap allocation exist before the first
        // semantic effect. The old root needs an occupied empty tombstone.
        self.reserve_space_capacity()?;
        let incarnation = self.allocate_incarnation()?;
        let members = clone_bounded(&[old.full_pid])?;
        let member_admission = RootMemberAdmissionV1::try_new(new_root, incarnation)
            .map_err(member_admission_error)?;
        let replacement = AddressSpaceLeaseState {
            identity: new_address,
            incarnation,
            member_admission,
            next_epoch: 1,
            mapping_generation: 1,
            permission_generation: 1,
            members,
            leases: Vec::new(),
            transient_outputs: heapless::Vec::new(),
            dying: false,
        };
        Ok(PreparedMappingLeaseImageReplacementV1 {
            old_binding: old,
            new_binding: MappingLeaseUnpublishedPidAttachBindingV1 {
                binding_slot: old.binding_slot,
                full_pid: old.full_pid,
                generation_root: new_root,
                root_generation: new_root_generation,
                cap_table_owner_generation: old.cap_table_owner_generation,
                address_identity: new_address,
                address_space_incarnation: incarnation,
            },
            space_index,
            expected_spaces_len: self.spaces.len(),
            local_state: Some(replacement),
            materialized: false,
            terminal: false,
        })
    }

    fn image_retirement_marker_for_root(&self, root: u64) -> bool {
        self.image_retirements
            .present()
            .any(|binding| binding.generation_root == root)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn image_retirement_tombstone_exact(
        &self,
        old: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        self.image_retirements.slots().get(old.binding_slot) == Some(&Some(old))
            && self
                .image_retirements
                .present()
                .filter(|binding| binding.generation_root == old.generation_root)
                .count()
                == 1
            && self
                .spaces
                .iter()
                .filter(|state| state.identity.root == old.generation_root)
                .count()
                == 1
            && self
                .space_index_for_root(old.generation_root)
                .and_then(|index| self.spaces.get(index))
                .is_some_and(|state| {
                    state.identity == old.address_identity
                        && state.incarnation == old.address_space_incarnation
                        && state
                            .member_admission
                            .matches(old.generation_root, old.address_space_incarnation)
                        && state.members.is_empty()
                        && state.leases.is_empty()
                        && state.transient_outputs.is_empty()
                        && state.dying
                })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn materialize_image_mapping_replacement_infallible(
        &mut self,
        prepared: &mut PreparedMappingLeaseImageReplacementV1,
    ) {
        assert!(
            !prepared.materialized
                && !prepared.terminal
                && self.spaces.len() == prepared.expected_spaces_len
                && self.spaces.len() < self.spaces.capacity()
                && self.unpublished_pid_attach_resident_exact(prepared.old_binding)
                && self.space_index_for_pid(prepared.old_binding.full_pid)
                    == Some(prepared.space_index)
                && self.spaces[prepared.space_index]
                    .member_admission
                    .is_excluded()
                && self
                    .space_index_for_root(prepared.new_binding.generation_root)
                    .is_none()
                && self.image_retirements.slots()[prepared.old_binding.binding_slot].is_none(),
            "image replacement changed before its retained registry effect"
        );
        let replacement = prepared
            .local_state
            .take()
            .expect("prepared replacement state");
        // Empty Vec/heapless construction and an Arc retain allocate nothing.
        // The destination Vec capacity was reserved before returning prepare.
        let old = &self.spaces[prepared.space_index];
        let tombstone = AddressSpaceLeaseState {
            identity: old.identity,
            incarnation: old.incarnation,
            member_admission: old.member_admission.clone(),
            next_epoch: old.next_epoch,
            mapping_generation: old.mapping_generation,
            permission_generation: old.permission_generation,
            members: Vec::new(),
            leases: Vec::new(),
            transient_outputs: heapless::Vec::new(),
            dying: true,
        };
        let old_state = core::mem::replace(&mut self.spaces[prepared.space_index], replacement);
        self.spaces.push(tombstone);
        self.image_retirements.set(
            prepared.old_binding.binding_slot,
            Some(prepared.old_binding),
        );
        self.unpublished_pid_attaches.set(
            prepared.new_binding.binding_slot,
            Some(prepared.new_binding),
        );
        prepared.local_state = Some(old_state);
        prepared.materialized = true;
        assert!(
            self.unpublished_pid_attach_resident_exact(prepared.new_binding)
                && self.image_retirement_tombstone_exact(prepared.old_binding),
            "image replacement failed to retain distinct new residency and old root"
        );
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn rollback_image_mapping_replacement_infallible(
        &mut self,
        prepared: &mut PreparedMappingLeaseImageReplacementV1,
    ) {
        assert!(
            !prepared.terminal,
            "image replacement rollback after terminal"
        );
        if !prepared.materialized {
            prepared.terminal = true;
            return;
        }
        assert!(
            self.spaces.len() == prepared.expected_spaces_len + 1
                && self.unpublished_pid_attach_resident_exact(prepared.new_binding)
                && self.image_retirement_tombstone_exact(prepared.old_binding)
                && self.space_index_for_root(prepared.old_binding.generation_root)
                    == Some(prepared.expected_spaces_len)
                && self.space_index_for_pid(prepared.new_binding.full_pid)
                    == Some(prepared.space_index),
            "image replacement rollback lost its exact retained registry state"
        );
        let tombstone = self.spaces.pop().expect("retained old-root tombstone");
        let old_state = prepared
            .local_state
            .take()
            .expect("retained full old image state");
        let replacement = core::mem::replace(&mut self.spaces[prepared.space_index], old_state);
        self.unpublished_pid_attaches.set(
            prepared.old_binding.binding_slot,
            Some(prepared.old_binding),
        );
        self.image_retirements
            .set(prepared.old_binding.binding_slot, None);
        prepared.local_state = Some(replacement);
        drop(tombstone);
        prepared.materialized = false;
        prepared.terminal = true;
        assert!(
            self.unpublished_pid_attach_resident_exact(prepared.old_binding)
                && self
                    .space_index_for_root(prepared.new_binding.generation_root)
                    .is_none(),
            "image replacement abort did not restore its exact predecessor"
        );
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Called only by the retained old-owner adapter after both actual
    /// selector-replacement and old-memory terminal proofs have matched.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn retired_image_mapping_finish_matches_exact(
        &self,
        retired: &RetiredMappingLeaseImageStateV1,
    ) -> bool {
        let old = retired.old_binding;
        self.image_retirement_tombstone_exact(old)
            && self.unpublished_pid_attach_resident_exact(retired.new_binding)
            && retired.state.identity == old.address_identity
            && retired.state.incarnation == old.address_space_incarnation
            && retired.state.members.as_slice() == [old.full_pid]
            && retired
                .state
                .member_admission
                .matches(old.generation_root, old.address_space_incarnation)
            && retired.state.leases.is_empty()
            && retired.state.transient_outputs.is_empty()
            && !retired.state.dying
            && old.full_pid == retired.new_binding.full_pid
            && old.generation_root != retired.new_binding.generation_root
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn prepared_image_mapping_old_matches_exact(
        &self,
        prepared: &PreparedMappingLeaseImageReplacementV1,
    ) -> bool {
        if prepared.terminal {
            return false;
        }
        let old = prepared.old_binding;
        if !prepared.materialized {
            return self.unpublished_pid_attach_resident_exact(old)
                && self
                    .space_index_for_pid(old.full_pid)
                    .is_some_and(|index| self.spaces[index].member_admission.is_excluded());
        }
        self.image_retirement_tombstone_exact(old)
            && self.unpublished_pid_attach_resident_exact(prepared.new_binding)
            && prepared.local_state.as_ref().is_some_and(|state| {
                state.identity == old.address_identity
                    && state.incarnation == old.address_space_incarnation
                    && state.members.as_slice() == [old.full_pid]
                    && state.member_admission.is_excluded()
            })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn prepared_image_mapping_old_mutation_allowed_exact(
        &self,
        prepared: &PreparedMappingLeaseImageReplacementV1,
        root: u64,
        start: u64,
        len: u64,
    ) -> bool {
        root == prepared.old_binding.generation_root
            && self.prepared_image_mapping_old_matches_exact(prepared)
            && self.mutation_allowed_for_root_after_visibility_exact(root, start, len)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn retired_image_mapping_old_mutation_allowed_exact(
        &self,
        retired: &RetiredMappingLeaseImageStateV1,
        root: u64,
        start: u64,
        len: u64,
    ) -> bool {
        root == retired.old_binding.generation_root
            && self.retired_image_mapping_old_matches_exact(retired)
            && self.mutation_allowed_for_root_after_visibility_exact(root, start, len)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn retired_image_mapping_old_matches_exact(
        &self,
        retired: &RetiredMappingLeaseImageStateV1,
    ) -> bool {
        self.retired_image_mapping_finish_matches_exact(retired)
            && !retired.state.member_admission.is_idle()
    }

    #[cfg(test)]
    pub(super) fn image_mapping_replacement_fixture_for_test(
        &mut self,
        pid: u32,
        address: AddressSpaceIdentity,
        root_generation: u64,
    ) -> (
        MappingLeaseUnpublishedPidAttachBindingV1,
        RootMemberExclusionV1,
    ) {
        // Only the same production backend is under test. Actual common
        // selector binding, allocator-table ownership and TTBRs are separate.
        let prepared = self
            .prepare_unpublished_pid_attach_exact(
                pid,
                address.root,
                root_generation,
                u64::from(pid),
                address,
            )
            .unwrap();
        let binding = self.commit_unpublished_pid_attach_hidden_infallible(prepared);
        let index = self.space_index_for_pid(pid).unwrap();
        let exclusion = self.spaces[index].member_admission.exclude().unwrap();
        (binding, exclusion)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn finish_retired_image_mapping_infallible(
        &mut self,
        retired: RetiredMappingLeaseImageStateV1,
    ) {
        let old = retired.old_binding;
        assert!(
            self.retired_image_mapping_finish_matches_exact(&retired),
            "old-image terminal may remove only its exact retained tombstone"
        );
        let index = self
            .space_index_for_root(old.generation_root)
            .expect("exact old tombstone");
        self.spaces.remove(index);
        self.image_retirements.set(old.binding_slot, None);
        assert!(
            self.unpublished_pid_attach_resident_exact(retired.new_binding),
            "old-image terminal changed the successor residency"
        );
        drop(retired);
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact hidden attach rollback; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn rollback_unpublished_pid_attach_hidden_exact(
        &mut self,
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
    ) -> bool {
        if !self.unpublished_pid_attach_resident_exact(binding) {
            return false;
        }
        let Some(space_index) = self.space_index_for_pid(binding.full_pid) else {
            return false;
        };
        self.unpublished_pid_attaches
            .set(binding.binding_slot, None);
        let state = self.spaces.remove(space_index);
        state.identity == binding.address_identity
            && state.incarnation == binding.address_space_incarnation
            && state.members.as_slice() == [binding.full_pid]
            && state.leases.is_empty()
            && state.transient_outputs.is_empty()
            && !state.dying
    }

    pub fn commit_prepared_attach_identity_infallible(
        &mut self,
        prepared: PreparedMappingLeaseAttachIdentityV1,
    ) -> MappingLeasePreparedAttachCommitV1 {
        let PreparedMappingLeaseAttachIdentityV1 {
            pid,
            identity,
            action,
            introduction,
        } = prepared;
        let committed = match action {
            PreparedMappingLeaseAttachActionV1::RegisterIdentity {
                expected_spaces_len,
                state,
            } => {
                assert!(
                    self.space_index_for_pid(pid).is_none()
                        && self.space_index_for_root(identity.root).is_none()
                        && self.spaces.len() == expected_spaces_len
                        && self.spaces.len() < self.spaces.capacity()
                        && state.identity == identity
                        && state.incarnation != 0
                        && introduction.is_none()
                        && state.members.as_slice() == [pid]
                        && state.leases.is_empty()
                        && state.transient_outputs.is_empty()
                        && !state.dying
                        && self.retiring_index_for_root(identity.root).is_none(),
                    "prepared identity registration state changed before commit"
                );
                let incarnation = state.incarnation;
                self.spaces.push(state);
                MappingLeasePreparedAttachCommitV1 {
                    incarnation: Some(incarnation),
                    joined: true,
                }
            }
            PreparedMappingLeaseAttachActionV1::NoopExact {
                space_index,
                incarnation,
                expected_members_len,
            } => {
                let state = self
                    .spaces
                    .get(space_index)
                    .expect("prepared exact attach space must remain present");
                assert!(
                    state.identity == identity
                        && state.incarnation == incarnation
                        && introduction
                            .as_ref()
                            .is_some_and(|owner| owner.belongs_to(&state.member_admission, pid))
                        && state.members.len() == expected_members_len
                        && state.members.contains(&pid)
                        && !state.dying,
                    "prepared exact attach state changed before commit"
                );
                MappingLeasePreparedAttachCommitV1 {
                    incarnation: Some(incarnation),
                    joined: false,
                }
            }
            PreparedMappingLeaseAttachActionV1::Join {
                space_index,
                incarnation,
                expected_members_len,
            } => {
                assert!(
                    self.space_index_for_pid(pid).is_none()
                        && self.retiring_index_for_root(identity.root).is_none(),
                    "prepared join acquired conflicting identity before commit"
                );
                let state = self
                    .spaces
                    .get_mut(space_index)
                    .expect("prepared join space must remain present");
                assert!(
                    state.identity == identity
                        && state.incarnation == incarnation
                        && introduction
                            .as_ref()
                            .is_some_and(|owner| owner.belongs_to(&state.member_admission, pid))
                        && state.members.len() == expected_members_len
                        && !state.dying
                        && state.members.capacity() > state.members.len(),
                    "prepared join state or capacity changed before commit"
                );
                state.members.push(pid);
                MappingLeasePreparedAttachCommitV1 {
                    incarnation: Some(incarnation),
                    joined: true,
                }
            }
        };
        if let Some(introduction) = introduction {
            introduction.commit_after_member_visible_infallible();
        }
        committed
    }

    pub(super) fn detach_pid_for_root_teardown(
        &mut self,
        pid: u32,
        reason: u32,
        retire_root: bool,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.visible_space_index_for_pid(pid).is_none() {
            return Err(MappingLeaseKernelError::Invalid);
        }
        match self.unpublished_pid_attach_binding_raw(pid) {
            Ok(None) => {}
            Ok(Some(_)) | Err(()) => {
                return Err(MappingLeaseKernelError::Busy);
            }
        }
        self.detach_pid_for_root_teardown_inner(pid, reason, retire_root)
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact unpublished teardown; the Phase 6 retirement origin is not connected"
        )
    )]
    #[cfg_attr(
        test,
        allow(
            dead_code,
            reason = "host harness excludes the production unpublished-generation teardown adapter"
        )
    )]
    pub(super) fn detach_unpublished_pid_attach_for_root_teardown_exact(
        &mut self,
        binding: MappingLeaseUnpublishedPidAttachBindingV1,
        reason: u32,
        retire_root: bool,
    ) -> Result<(), MappingLeaseKernelError> {
        if !self.unpublished_pid_attach_resident_exact(binding) {
            return Err(MappingLeaseKernelError::Busy);
        }
        self.detach_pid_for_root_teardown_inner(binding.full_pid, reason, retire_root)
    }

    fn detach_pid_for_root_teardown_inner(
        &mut self,
        pid: u32,
        reason: u32,
        retire_root: bool,
    ) -> Result<(), MappingLeaseKernelError> {
        #[cfg(any(test, target_arch = "aarch64"))]
        if self.initial_image_export_lease.is_some_and(|binding| {
            binding.pid == pid
                || self
                    .space_index_for_pid(pid)
                    .is_some_and(|index| self.spaces[index].identity.root == binding.identity.root)
        }) {
            return Err(MappingLeaseKernelError::Busy);
        }
        if !matches!(
            reason,
            MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN
                | MAPPING_LEASE_INVALIDATION_ADDRESS_SPACE_REPLACED
                | MAPPING_LEASE_INVALIDATION_KERNEL_INVARIANT_FAILURE
        ) {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let index = self
            .space_index_for_pid(pid)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let unpublished_binding = self
            .unpublished_pid_attach_binding_raw(pid)
            .map_err(|()| MappingLeaseKernelError::Busy)?;
        if unpublished_binding.is_some_and(|binding| {
            binding.full_pid != pid
                || binding.generation_root != self.spaces[index].identity.root
                || binding.address_identity != self.spaces[index].identity
                || binding.address_space_incarnation != self.spaces[index].incarnation
                || self
                    .unpublished_pid_attaches
                    .slots()
                    .get(binding.binding_slot)
                    != Some(&Some(binding))
        }) {
            return Err(MappingLeaseKernelError::Busy);
        }
        if self.spaces[index]
            .transient_outputs
            .iter()
            .any(|entry| entry.snapshot.full_pid == pid)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let member_index = self.spaces[index]
            .members
            .iter()
            .position(|member| *member == pid)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let last_member = self.spaces[index].members.len() == 1;
        if self.spaces[index].member_admission.is_excluded()
            || (last_member && !self.spaces[index].member_admission.permits_retirement())
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        if retire_root != last_member {
            // ProcTable ownership is the source of truth for whether the root
            // may be reclaimed. A disagreement with the lease membership
            // mirror is an invariant failure, never permission to guess.
            return Err(MappingLeaseKernelError::Busy);
        }
        if last_member {
            // Live leases keep their pages mapped for a reader outside this
            // address space, so the root cannot go away under them.
            if !self.spaces[index].transient_outputs.is_empty()
                || !self.spaces[index].leases.is_empty()
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            self.reserve_retirement_storage(1)?;
        }
        if let Some(binding) = unpublished_binding {
            self.unpublished_pid_attaches
                .set(binding.binding_slot, None);
        }
        self.spaces[index].members.remove(member_index);
        if !self.spaces[index].members.is_empty() {
            return Ok(());
        }
        let state = self.spaces.remove(index);
        self.retiring_spaces.push(RetiringAddressSpace {
            root: state.identity.root,
            incarnation: state.incarnation,
        });
        Ok(())
    }

    /// Install a sticky retirement intent for a root which was never entered
    /// in the lease registry (the normal feature-off case). The intent is
    /// idempotent so a failed teardown can retry, and remains until an explicit
    /// successful completion removes it.
    pub fn ensure_untracked_root_retiring(
        &mut self,
        root: u64,
    ) -> Result<(), MappingLeaseKernelError> {
        if root == 0 {
            return Err(MappingLeaseKernelError::Invalid);
        }
        if self.space_index_for_root(root).is_some() {
            return Err(MappingLeaseKernelError::Busy);
        }
        if self.retiring_index_for_root(root).is_some() {
            return Ok(());
        }
        self.reserve_retirement_storage(1)?;
        self.retiring_spaces.push(RetiringAddressSpace {
            root,
            // Zero is reserved for roots which never acquired a lease
            // incarnation. It is not exposed as a successful bind identity.
            incarnation: 0,
        });
        Ok(())
    }

    pub fn bind<F>(
        &mut self,
        pid: u32,
        request: MappingLeaseBindRequestV1,
        ranges: &[MappingLeaseRangeV1],
        span_capacity: usize,
        mut observe: F,
    ) -> Result<MappingLeaseBindOutcome, MappingLeaseKernelError>
    where
        F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
    {
        let page_count = validate_mapping_lease_request_v1(&request, ranges).map_err(|error| {
            if matches!(
                error,
                MappingLeaseAbiErrorV1::RangeOverflow
                    | MappingLeaseAbiErrorV1::PhysicalSpanOverflow
            ) {
                MappingLeaseKernelError::RangeExhausted
            } else {
                MappingLeaseKernelError::Invalid
            }
        })?;
        let space_index = self
            .visible_space_index_for_pid(pid)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let state = &self.spaces[space_index];
        if state.dying {
            return Err(MappingLeaseKernelError::Busy);
        }
        if request.expected_address_space_incarnation != 0
            && request.expected_address_space_incarnation != state.incarnation
        {
            return Err(MappingLeaseKernelError::IncarnationMismatch);
        }
        if let Some(existing) = state
            .leases
            .iter()
            .find(|entry| entry.request.client_request_id == request.client_request_id)
        {
            if existing.request != request || existing.ranges != ranges {
                return Err(MappingLeaseKernelError::Busy);
            }
            if existing.spans.len() > span_capacity {
                return Err(MappingLeaseKernelError::SpanCapacity(
                    existing.spans.len() as u32
                ));
            }
            return Ok(MappingLeaseBindOutcome {
                receipt: existing.receipt,
                spans: clone_bounded(&existing.spans)?,
                created: false,
            });
        }
        if state.leases.len() >= MAPPING_LEASE_MAX_LIVE_LEASES {
            return Err(MappingLeaseKernelError::NoMemory);
        }
        if state
            .leases
            .iter()
            .any(|entry| ranges_overlap(&entry.ranges, ranges))
            || state.transient_outputs.iter().any(|entry| {
                ranges.iter().any(|range| {
                    let snapshot = entry.snapshot;
                    let output_end = snapshot.exact_start.checked_add(snapshot.exact_len);
                    let range_end = range.start_va.checked_add(range.byte_len);
                    output_end
                        .zip(range_end)
                        .is_none_or(|(output_end, range_end)| {
                            snapshot.exact_start < range_end && range.start_va < output_end
                        })
                })
            })
        {
            return Err(MappingLeaseKernelError::Busy);
        }

        let root = state.identity.root;
        let incarnation = state.incarnation;
        let mapping_epoch = state.next_epoch;
        if mapping_epoch == 0 {
            return Err(MappingLeaseKernelError::RangeExhausted);
        }
        let spans = observe_spans(root, ranges, &mut observe)?;
        if spans.len() > MAPPING_LEASE_MAX_SPANS_V1 {
            return Err(MappingLeaseKernelError::NoMemory);
        }
        if spans.len() > span_capacity {
            return Err(MappingLeaseKernelError::SpanCapacity(spans.len() as u32));
        }
        let lease_id = self.allocate_lease_id()?;
        let mut receipt = MappingLeaseReceiptV1 {
            version: MAPPING_LEASE_VERSION_V1,
            size: size_of::<MappingLeaseReceiptV1>() as u16,
            flags: 0,
            lease_id,
            client_request_id: request.client_request_id,
            address_space_incarnation: incarnation,
            mapping_epoch,
            range_count: request.range_count,
            page_count,
            span_count: spans.len() as u32,
            required_span_count: spans.len() as u32,
            reserved0: 0,
            receipt_digest: Default::default(),
        };
        receipt.receipt_digest =
            mapping_lease_receipt_digest_v1(&request, ranges, &receipt, &spans)
                .map_err(|_| MappingLeaseKernelError::Invalid)?;

        let stored_ranges = clone_bounded(ranges)?;
        let stored_spans = clone_bounded(&spans)?;
        let state = &mut self.spaces[space_index];
        state
            .leases
            .try_reserve(1)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        state.next_epoch = mapping_epoch
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        state.leases.push(MappingLeaseEntry {
            request,
            ranges: stored_ranges,
            receipt,
            spans: stored_spans,
        });
        Ok(MappingLeaseBindOutcome {
            receipt,
            spans,
            created: true,
        })
    }

    /// Low-level mechanism harness. Production must enter through the parent
    /// module's Proc-pin-owning compositor; copied identity is not authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn reserve_transient_output_mapping(
        &mut self,
        full_pid: u32,
        root: u64,
        expected_address_space_incarnation: u64,
        address_revision: u64,
        exact_start: u64,
        exact_len: u64,
        ordered_pages: &[MappingLeaseExactOutputPageV1],
    ) -> Result<MappingLeaseTransientOutputOwnerV1, MappingLeaseKernelError> {
        if full_pid == 0
            || root == 0
            || expected_address_space_incarnation == 0
            || address_revision == 0
            || exact_len == 0
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let exact_end_exclusive = exact_start
            .checked_add(exact_len)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let exact_end = exact_start
            .checked_add(exact_len - 1)
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        let first_page = exact_start & !(MAPPING_LEASE_PAGE_SIZE_V1 - 1);
        let last_page = exact_end & !(MAPPING_LEASE_PAGE_SIZE_V1 - 1);
        let page_count = last_page
            .checked_sub(first_page)
            .and_then(|distance| distance.checked_div(MAPPING_LEASE_PAGE_SIZE_V1))
            .and_then(|pages| pages.checked_add(1))
            .and_then(|pages| usize::try_from(pages).ok())
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        if page_count == 0
            || page_count > MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1
            || ordered_pages.len() != page_count
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        for (index, page) in ordered_pages.iter().enumerate() {
            let expected_virtual = first_page
                .checked_add(
                    (index as u64)
                        .checked_mul(MAPPING_LEASE_PAGE_SIZE_V1)
                        .ok_or(MappingLeaseKernelError::RangeExhausted)?,
                )
                .ok_or(MappingLeaseKernelError::RangeExhausted)?;
            if page.page_index != index as u32
                || page.virtual_page_base != expected_virtual
                || page.physical_page_base % MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || page.actual_perms & !MAPPING_LEASE_PERMS_V1 != 0
                || page.actual_perms & (MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE)
                    != (MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE)
            {
                return Err(MappingLeaseKernelError::PermissionDenied);
            }
        }
        let space_index = self
            .visible_space_index_for_pid(full_pid)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let state = &self.spaces[space_index];
        if state.identity.root != root
            || state.incarnation != expected_address_space_incarnation
            || state.dying
        {
            return Err(MappingLeaseKernelError::IncarnationMismatch);
        }
        if self.retiring_index_for_root(root).is_some()
            || state.transient_outputs.len() >= MAPPING_LEASE_MAX_TRANSIENT_OUTPUTS_V1
            || state.leases.iter().any(|lease| {
                lease.ranges.iter().any(|range| {
                    range
                        .start_va
                        .checked_add(range.byte_len)
                        .is_none_or(|end| exact_start < end && range.start_va < exact_end_exclusive)
                })
            })
            || state.transient_outputs.iter().any(|entry| {
                let snapshot = entry.snapshot;
                snapshot
                    .exact_start
                    .checked_add(snapshot.exact_len)
                    .is_none_or(|end| {
                        exact_start < end && snapshot.exact_start < exact_end_exclusive
                    })
            })
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let lease_id = self.allocate_lease_id()?;
        let state = &mut self.spaces[space_index];
        let mapping_epoch = state.next_epoch;
        let next_epoch = mapping_epoch
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::RangeExhausted)?;
        let mut pages = [MappingLeaseExactOutputPageV1::new(0, 0, 0, 0);
            MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1];
        pages[..page_count].copy_from_slice(ordered_pages);
        let mut snapshot = MappingLeaseTransientOutputSnapshotV1 {
            lease_id,
            address_space_incarnation: state.incarnation,
            mapping_epoch,
            mapping_generation: state.mapping_generation,
            permission_generation: state.permission_generation,
            full_pid,
            root,
            address_revision,
            exact_start,
            exact_len,
            page_count: page_count as u8,
            pages,
            canonical_digest: [0; 32],
        };
        snapshot.canonical_digest = mapping_lease_transient_output_digest_v1(&snapshot);
        state
            .transient_outputs
            .push(MappingLeaseTransientOutputEntryV1 {
                snapshot,
                phase: MappingLeaseTransientOutputPhaseV1::Live,
            })
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        state.next_epoch = next_epoch;
        Ok(MappingLeaseTransientOutputOwnerV1 {
            snapshot,
            _not_send_sync: PhantomData,
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn release_transient_output_mapping(
        &mut self,
        owner: MappingLeaseTransientOutputOwnerV1,
    ) -> Result<(), (MappingLeaseKernelError, MappingLeaseTransientOutputOwnerV1)> {
        let snapshot = owner.snapshot;
        let Some(index) = self.space_index_for_root(snapshot.root) else {
            return Err((MappingLeaseKernelError::Invalid, owner));
        };
        let state = &mut self.spaces[index];
        if state.incarnation != snapshot.address_space_incarnation {
            return Err((MappingLeaseKernelError::IncarnationMismatch, owner));
        }
        let Some(entry_index) = state
            .transient_outputs
            .iter()
            .position(|entry| entry.snapshot.lease_id == snapshot.lease_id)
        else {
            return Err((MappingLeaseKernelError::Invalid, owner));
        };
        if state.transient_outputs[entry_index].snapshot != snapshot
            || state.transient_outputs[entry_index].phase
                != MappingLeaseTransientOutputPhaseV1::Live
        {
            return Err((MappingLeaseKernelError::Busy, owner));
        }
        state.transient_outputs.remove(entry_index);
        Ok(())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn transient_output_owner_matches(
        &self,
        owner: &MappingLeaseTransientOutputOwnerV1,
    ) -> bool {
        let snapshot = owner.snapshot;
        let Some(index) = self.space_index_for_root(snapshot.root) else {
            return false;
        };
        let state = &self.spaces[index];
        state.incarnation == snapshot.address_space_incarnation
            && state.transient_outputs.iter().any(|entry| {
                entry.snapshot == snapshot
                    && entry.phase == MappingLeaseTransientOutputPhaseV1::Live
            })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn quarantine_transient_output_owner_loss(
        &mut self,
        owner: MappingLeaseTransientOutputOwnerV1,
    ) -> bool {
        let snapshot = owner.snapshot;
        let Some(index) = self.space_index_for_root(snapshot.root) else {
            return false;
        };
        let Some(entry) = self.spaces[index]
            .transient_outputs
            .iter_mut()
            .find(|entry| entry.snapshot.lease_id == snapshot.lease_id)
        else {
            return false;
        };
        if entry.snapshot != snapshot {
            return false;
        }
        entry.phase = MappingLeaseTransientOutputPhaseV1::QuarantinedOwnerLost;
        true
    }

    pub fn mapping_generations_for_root(&self, root: u64) -> Option<(u64, u64)> {
        let index = self.visible_space_index_for_root(root)?;
        let state = &self.spaces[index];
        Some((state.mapping_generation, state.permission_generation))
    }

    pub fn rollback_new_lease(&mut self, lease_id: u64) -> bool {
        #[cfg(any(test, target_arch = "aarch64"))]
        if self
            .initial_image_export_lease
            .is_some_and(|binding| binding.receipt.lease_id == lease_id)
        {
            return false;
        }
        for space in &mut self.spaces {
            if let Some(index) = space
                .leases
                .iter()
                .position(|entry| entry.receipt.lease_id == lease_id)
            {
                space.leases.remove(index);
                return true;
            }
        }
        false
    }

    pub fn completable_retirement_incarnation(&self, root: u64) -> Option<u64> {
        let index = self.retiring_index_for_root(root)?;
        Some(self.retiring_spaces[index].incarnation)
    }

    pub fn complete_retirement(&mut self, root: u64) -> Option<u64> {
        let index = self.retiring_index_for_root(root)?;
        Some(self.retiring_spaces.remove(index).incarnation)
    }

    pub fn is_root_retiring(&self, root: u64) -> bool {
        self.retiring_index_for_root(root).is_some()
    }

    pub fn has_live_root(&self, root: u64) -> bool {
        self.visible_space_index_for_root(root)
            .and_then(|index| self.spaces.get(index))
            .is_some_and(|space| !space.dying)
    }

    pub fn mutation_allowed_for_root(&self, root: u64, start: u64, len: u64) -> bool {
        if !self.unpublished_root_attach_is_current_exact(root) {
            return false;
        }
        self.mutation_allowed_for_root_after_visibility_exact(root, start, len)
    }

    fn mutation_allowed_for_root_after_visibility_exact(
        &self,
        root: u64,
        start: u64,
        len: u64,
    ) -> bool {
        self.range_available_after_visibility(root, start, len)
    }

    fn range_available_after_visibility(&self, root: u64, start: u64, len: u64) -> bool {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if root == 0 || len == 0 {
            return false;
        }
        if self.retiring_index_for_root(root).is_some() {
            return false;
        }
        let Some(index) = self.space_index_for_root(root) else {
            return true;
        };
        !self.spaces[index].leases.iter().any(|entry| {
            entry.ranges.iter().any(|range| {
                range
                    .start_va
                    .checked_add(range.byte_len)
                    .is_none_or(|range_end| start < range_end && range.start_va < end)
            })
        }) && !self.spaces[index].transient_outputs.iter().any(|entry| {
            let snapshot = entry.snapshot;
            let page_start = snapshot.pages[0].virtual_page_base;
            let page_end =
                page_start.checked_add(u64::from(snapshot.page_count) * MAPPING_LEASE_PAGE_SIZE_V1);
            page_end.is_none_or(|output_end| start < output_end && page_start < end)
        })
    }

    pub fn physical_reclaim_allowed(&self, physical_start: u64, byte_len: u64) -> bool {
        self.physical_reclaim_allowed_except_lease(physical_start, byte_len, None)
    }

    // The optional exclusion is private retirement preflight only. It never
    // grants physical reclaim authority: the public query excludes no lease.
    fn physical_reclaim_allowed_except_lease(
        &self,
        physical_start: u64,
        byte_len: u64,
        excluded_lease: Option<(u64, u64)>,
    ) -> bool {
        let Some(physical_end) = physical_start.checked_add(byte_len) else {
            return false;
        };
        if physical_start % MAPPING_LEASE_PAGE_SIZE_V1 != 0
            || byte_len == 0
            || byte_len % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        {
            return false;
        }
        !self.spaces.iter().any(|space| {
            space
                .leases
                .iter()
                .filter(|entry| excluded_lease != Some((space.incarnation, entry.receipt.lease_id)))
                .any(|entry| {
                    entry.spans.iter().any(|span| {
                        let span_len =
                            u64::from(span.page_count).checked_mul(MAPPING_LEASE_PAGE_SIZE_V1);
                        let span_end = span_len.and_then(|len| span.physical_base.checked_add(len));
                        span_end.is_none_or(|end| {
                            physical_start < end && span.physical_base < physical_end
                        })
                    })
                })
                || space.transient_outputs.iter().any(|entry| {
                    entry.snapshot.pages[..usize::from(entry.snapshot.page_count)]
                        .iter()
                        .any(|page| {
                            page.physical_page_base
                                .checked_add(MAPPING_LEASE_PAGE_SIZE_V1)
                                .is_none_or(|end| {
                                    physical_start < end && page.physical_page_base < physical_end
                                })
                        })
                })
        })
    }

    pub fn incarnation_for_pid(&self, pid: u32) -> Option<u64> {
        self.visible_space_index_for_pid(pid)
            .map(|index| self.spaces[index].incarnation)
    }

    pub fn root_for_pid(&self, pid: u32) -> Option<u64> {
        self.visible_space_index_for_pid(pid)
            .map(|index| self.spaces[index].identity.root)
    }

    pub fn identity_for_pid(&self, pid: u32) -> Option<AddressSpaceIdentity> {
        self.visible_space_index_for_pid(pid)
            .map(|index| self.spaces[index].identity)
    }

    #[cfg(test)]
    pub fn attach_pid(
        &mut self,
        pid: u32,
        identity: AddressSpaceIdentity,
    ) -> Result<u64, MappingLeaseKernelError> {
        let prepared = self.prepare_attach_pid_identity(pid, identity)?;
        self.commit_prepared_attach_identity_infallible(prepared)
            .incarnation()
            .ok_or(MappingLeaseKernelError::Invalid)
    }

    /// Give one address space several members, one by one.
    #[cfg(test)]
    pub fn attach_pids(
        &mut self,
        pids: &[u32],
        identity: AddressSpaceIdentity,
    ) -> Result<u64, MappingLeaseKernelError> {
        let mut incarnation = Err(MappingLeaseKernelError::Invalid);
        for pid in pids {
            incarnation = Ok(self.attach_pid(*pid, identity)?);
        }
        incarnation
    }

    #[cfg(test)]
    pub fn detach_pid(&mut self, pid: u32, reason: u32) -> Result<(), MappingLeaseKernelError> {
        let retire_root = self
            .visible_space_index_for_pid(pid)
            .is_some_and(|index| self.spaces[index].members.len() == 1);
        if self.visible_space_index_for_pid(pid).is_none() {
            return Err(MappingLeaseKernelError::Invalid);
        }
        self.detach_pid_for_root_teardown(pid, reason, retire_root)
    }

    #[cfg(test)]
    pub fn incarnation_for_root(&self, root: u64) -> Option<u64> {
        self.visible_space_index_for_root(root)
            .map(|index| self.spaces[index].incarnation)
    }

    #[cfg(test)]
    pub fn mutation_allowed_for_pid(&self, pid: u32, start: u64, len: u64) -> bool {
        if !self.unpublished_pid_attach_is_current_exact(pid) {
            return false;
        }
        let Some(index) = self.visible_space_index_for_pid(pid) else {
            return len != 0 && start.checked_add(len).is_some();
        };
        self.mutation_allowed_for_root(self.spaces[index].identity.root, start, len)
    }

    #[cfg(test)]
    pub fn live_lease_count_for_pid(&self, pid: u32) -> usize {
        self.visible_space_index_for_pid(pid)
            .map_or(0, |index| self.spaces[index].leases.len())
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(super) fn mapping_lease_transient_output_digest_v1(
    snapshot: &MappingLeaseTransientOutputSnapshotV1,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MAPPING_LEASE_TRANSIENT_OUTPUT_DIGEST_DOMAIN_V1);
    hasher.update(snapshot.lease_id.to_le_bytes());
    hasher.update(snapshot.address_space_incarnation.to_le_bytes());
    hasher.update(snapshot.mapping_epoch.to_le_bytes());
    hasher.update(snapshot.mapping_generation.to_le_bytes());
    hasher.update(snapshot.permission_generation.to_le_bytes());
    hasher.update(snapshot.full_pid.to_le_bytes());
    hasher.update(snapshot.root.to_le_bytes());
    hasher.update(snapshot.address_revision.to_le_bytes());
    hasher.update(snapshot.exact_start.to_le_bytes());
    hasher.update(snapshot.exact_len.to_le_bytes());
    hasher.update([snapshot.page_count]);
    for page in &snapshot.pages[..usize::from(snapshot.page_count)] {
        hasher.update(page.page_index.to_le_bytes());
        hasher.update(page.virtual_page_base.to_le_bytes());
        hasher.update(page.physical_page_base.to_le_bytes());
        hasher.update(page.actual_perms.to_le_bytes());
    }
    hasher.finalize().into()
}

fn ranges_overlap(left: &[MappingLeaseRangeV1], right: &[MappingLeaseRangeV1]) -> bool {
    left.iter().any(|lhs| {
        let Some(lhs_end) = lhs.start_va.checked_add(lhs.byte_len) else {
            return true;
        };
        right.iter().any(|rhs| {
            let Some(rhs_end) = rhs.start_va.checked_add(rhs.byte_len) else {
                return true;
            };
            lhs.start_va < rhs_end && rhs.start_va < lhs_end
        })
    })
}

fn observe_spans<F>(
    root: u64,
    ranges: &[MappingLeaseRangeV1],
    observe: &mut F,
) -> Result<Vec<MappingLeasePhysicalSpanV1>, MappingLeaseKernelError>
where
    F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
{
    let mut spans: Vec<MappingLeasePhysicalSpanV1> = Vec::new();
    let max_pages = ranges.iter().try_fold(0usize, |total, range| {
        let pages = usize::try_from(range.byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
            .map_err(|_| MappingLeaseKernelError::RangeExhausted)?;
        total
            .checked_add(pages)
            .ok_or(MappingLeaseKernelError::RangeExhausted)
    })?;
    spans
        .try_reserve_exact(max_pages)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    for (range_index, range) in ranges.iter().enumerate() {
        let pages = range.byte_len / MAPPING_LEASE_PAGE_SIZE_V1;
        for page_index in 0..pages {
            let va = range
                .start_va
                .checked_add(page_index * MAPPING_LEASE_PAGE_SIZE_V1)
                .ok_or(MappingLeaseKernelError::RangeExhausted)?;
            let observed = observe(root, va).ok_or(MappingLeaseKernelError::Fault)?;
            if observed.physical_base % MAPPING_LEASE_PAGE_SIZE_V1 != 0 {
                return Err(MappingLeaseKernelError::Fault);
            }
            if observed.actual_perms == 0 {
                return Err(MappingLeaseKernelError::PermissionDenied);
            }
            if observed.actual_perms & range.required_perms != range.required_perms {
                return Err(MappingLeaseKernelError::PermissionDenied);
            }
            let contiguous = spans.last_mut().is_some_and(|previous| {
                let expected = previous
                    .physical_base
                    .checked_add(u64::from(previous.page_count) * MAPPING_LEASE_PAGE_SIZE_V1);
                previous.range_index == range_index as u32
                    && previous.actual_perms == observed.actual_perms
                    && expected == Some(observed.physical_base)
            });
            if contiguous {
                let previous = spans.last_mut().expect("checked above");
                previous.page_count = previous
                    .page_count
                    .checked_add(1)
                    .ok_or(MappingLeaseKernelError::RangeExhausted)?;
            } else {
                spans.push(MappingLeasePhysicalSpanV1 {
                    range_index: range_index as u32,
                    first_page_index: page_index as u32,
                    physical_base: observed.physical_base,
                    page_count: 1,
                    actual_perms: observed.actual_perms,
                });
            }
        }
    }
    Ok(spans)
}

fn member_admission_error(error: RootMemberAdmissionErrorV1) -> MappingLeaseKernelError {
    match error {
        RootMemberAdmissionErrorV1::Invalid => MappingLeaseKernelError::Invalid,
        RootMemberAdmissionErrorV1::Busy => MappingLeaseKernelError::Busy,
        RootMemberAdmissionErrorV1::NoMemory => MappingLeaseKernelError::NoMemory,
        RootMemberAdmissionErrorV1::Exhausted => MappingLeaseKernelError::RangeExhausted,
    }
}

fn prepare_member_attach(
    state: &AddressSpaceLeaseState,
    pid: u32,
) -> Result<PreparedRootMemberPublicationV1, MappingLeaseKernelError> {
    if !state
        .member_admission
        .matches(state.identity.root, state.incarnation)
    {
        return Err(MappingLeaseKernelError::IncarnationMismatch);
    }
    let ticket = state
        .member_admission
        .introduce(pid)
        .map_err(member_admission_error)?;
    state
        .member_admission
        .prepare_publication(ticket, pid)
        .map_err(|_| MappingLeaseKernelError::Busy)
}

fn clone_bounded<T: Clone>(values: &[T]) -> Result<Vec<T>, MappingLeaseKernelError> {
    let mut out = Vec::new();
    out.try_reserve_exact(values.len())
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    out.extend_from_slice(values);
    Ok(out)
}

#[cfg(test)]
mod image_mapping_replacement_tests {
    use super::*;

    fn address(root: u64) -> AddressSpaceIdentity {
        AddressSpaceIdentity {
            root,
            arch_context: core::array::from_fn(|index| root + (index as u64 + 1) * 4096),
        }
    }

    fn shared_root() -> (MappingLeaseRegistry, AddressSpaceIdentity, u64) {
        let mut registry = MappingLeaseRegistry::new();
        let old = address(0x7710_0000);
        for pid in [4102, 4103, 4104] {
            registry.attach_pid(pid, old).unwrap();
        }
        let inc = registry.incarnation_for_pid(4103).unwrap();
        (registry, old, inc)
    }

    fn fresh(pid: u32) -> (u32, u64, u64, u64, AddressSpaceIdentity) {
        let root = 0x9000_0000 + u64::from(pid) * 0x10000;
        (pid, root, 1, u64::from(pid), address(root))
    }

    fn prepare_fresh(
        registry: &mut MappingLeaseRegistry,
        pid: u32,
    ) -> Result<PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        let (pid, root, generation, owner, address) = fresh(pid);
        registry.prepare_unpublished_pid_attach_exact(pid, root, generation, owner, address)
    }

    fn commit_shared_exec(
        registry: &mut MappingLeaseRegistry,
        root: u64,
        incarnation: u64,
    ) -> MappingLeaseUnpublishedPidAttachBindingV1 {
        let source = registry
            .prepare_shared_member_departure(4103, 4102, root, incarnation)
            .unwrap();
        let exec = registry
            .prepare_shared_member_image(&source, address(0x7720_0000), 29)
            .unwrap();
        registry
            .materialize_shared_member_image(&source, exec)
            .unwrap()
    }

    #[test]
    fn fresh_attach_survives_another_child_exec_taking_the_first_slot() {
        let (mut registry, old, inc) = shared_root();
        let prepared = prepare_fresh(&mut registry, 4105).unwrap();
        let expected = prepared.binding().address_space_incarnation;
        let child = commit_shared_exec(&mut registry, old.root, inc);
        let actual = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
        assert_ne!(actual.binding_slot, child.binding_slot);
        assert_eq!(actual.address_space_incarnation, expected);
        assert_eq!(actual.full_pid, 4105);
        assert_eq!(actual.address_identity, fresh(4105).4);
        assert!(registry.unpublished_pid_attach_resident_exact(actual));
        assert!(registry.unpublished_pid_attach_resident_exact(child));
        assert_eq!(registry.spaces[0].members, [4102, 4104]);
    }

    #[test]
    fn fresh_attach_survives_only_space_length_changing() {
        let mut registry = MappingLeaseRegistry::new();
        let prepared = prepare_fresh(&mut registry, 4105).unwrap();
        let other = registry.attach_pid(4106, fresh(4106).4).unwrap();
        assert!(registry.unpublished_pid_attaches.present().next().is_none());
        let actual = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
        assert!(registry.unpublished_pid_attach_resident_exact(actual));
        assert_eq!(registry.incarnation_for_pid(4106), Some(other));
    }

    #[test]
    fn fresh_pair_survives_another_child_exec_before_atomic_commit() {
        let (mut registry, old, inc) = shared_root();
        let prepared = registry
            .prepare_unpublished_pid_attach_pair_exact([fresh(4105), fresh(4106)])
            .unwrap();
        let expected = prepared.bindings().map(|b| b.address_space_incarnation);
        let child = commit_shared_exec(&mut registry, old.root, inc);
        let actual = registry.commit_unpublished_pid_attach_pair_hidden_infallible(prepared);
        assert_eq!(actual.map(|b| b.address_space_incarnation), expected);
        assert_ne!(actual[0].binding_slot, actual[1].binding_slot);
        for binding in actual {
            assert_ne!(binding.binding_slot, child.binding_slot);
            assert!(registry.unpublished_pid_attach_resident_exact(binding));
        }
        assert!(registry.unpublished_pid_attach_resident_exact(child));
    }

    #[test]
    fn fresh_capacity_keeps_other_registrations_out_and_returns_on_cancellation() {
        let mut registry = MappingLeaseRegistry::new();
        let first = prepare_fresh(&mut registry, 4105).unwrap();
        let pair = registry
            .prepare_unpublished_pid_attach_pair_exact([fresh(4106), fresh(4107)])
            .unwrap();
        let fill = MAPPING_LEASE_MAX_ADDRESS_SPACES - 3;
        for pid in 4110..4110 + fill as u32 {
            registry.attach_pid(pid, fresh(pid).4).unwrap();
        }
        assert!(matches!(
            prepare_fresh(&mut registry, 4108),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        assert_eq!(
            registry.attach_pid(4108, fresh(4108).4),
            Err(MappingLeaseKernelError::NoMemory)
        );
        drop(pair);
        registry.attach_pid(4108, fresh(4108).4).unwrap();
        // The first member of an aborted pair must return its own capacity too.
        assert!(matches!(
            registry.prepare_unpublished_pid_attach_pair_exact([fresh(4106), fresh(4107)]),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        let second = prepare_fresh(&mut registry, 4106).unwrap();
        drop(second);
        registry.attach_pid(4107, fresh(4107).4).unwrap();
        let ready = registry.spaces.capacity();
        let bound = registry.commit_unpublished_pid_attach_hidden_infallible(first);
        assert_eq!(registry.spaces.len(), MAPPING_LEASE_MAX_ADDRESS_SPACES);
        assert_eq!(registry.spaces.capacity(), ready);
        assert!(registry.unpublished_pid_attach_resident_exact(bound));
    }

    #[test]
    fn fresh_shared_exec_at_capacity_retains_incarnation_after_a_new_attach() {
        let (mut registry, old, inc) = shared_root();
        let source = registry
            .prepare_shared_member_departure(4103, 4102, old.root, inc)
            .unwrap();
        let mut child = registry
            .prepare_shared_member_image(&source, address(0x7720_0000), 29)
            .unwrap();
        let expected = child.binding();
        let first = prepare_fresh(&mut registry, 4105).unwrap();
        let resident = registry.commit_unpublished_pid_attach_hidden_infallible(first);
        assert_eq!(resident.binding_slot, expected.binding_slot);
        for pid in 4110..4110 + MAPPING_LEASE_MAX_ADDRESS_SPACES as u32 - 3 {
            registry.attach_pid(pid, fresh(pid).4).unwrap();
        }
        assert!(matches!(
            prepare_fresh(&mut registry, 4106),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        let capacity = registry.spaces.capacity();
        let index = registry
            .validate_shared_member_image(&source, &mut child)
            .unwrap();
        let chosen = child.binding();
        assert!(chosen.matches_preparation(expected));
        assert_ne!(chosen.binding_slot, resident.binding_slot);
        let actual = registry.materialize_validated_shared_member_image(&source, index, child);
        assert_eq!(actual, chosen);
        assert_eq!(registry.spaces.len(), MAPPING_LEASE_MAX_ADDRESS_SPACES);
        assert_eq!(registry.spaces.capacity(), capacity);
        assert!(registry.unpublished_pid_attach_resident_exact(actual));
        assert!(registry.unpublished_pid_attach_resident_exact(resident));
    }

    #[test]
    fn fresh_capacity_counts_image_retirement_and_does_not_cross_registries() {
        let (mut registry, old, excluded) = fixture();
        let mut pending = prepare_fresh(&mut registry, 4105).unwrap();
        let mut other = MappingLeaseRegistry::new();
        let _foreign = prepare_fresh(&mut other, 4106).unwrap();
        assert!(!other.select_fresh_placement(&mut pending, 0));
        for pid in 4110..4110 + MAPPING_LEASE_MAX_ADDRESS_SPACES as u32 - 2 {
            registry.attach_pid(pid, fresh(pid).4).unwrap();
        }
        let next = address(0x7420_0000);
        assert!(matches!(
            registry.prepare_image_mapping_replacement_exact(old, next.root, 72, next, &excluded),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        drop(pending);
        let mut image = registry
            .prepare_image_mapping_replacement_exact(old, next.root, 72, next, &excluded)
            .unwrap();
        registry.materialize_image_mapping_replacement_infallible(&mut image);
        assert!(matches!(
            prepare_fresh(&mut registry, 4105),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        registry.rollback_image_mapping_replacement_infallible(&mut image);
        let returned = prepare_fresh(&mut registry, 4105).unwrap();
        let committed = registry.commit_unpublished_pid_attach_hidden_infallible(returned);
        assert!(registry.unpublished_pid_attach_resident_exact(committed));
    }

    #[test]
    fn shared_member_image_defers_while_a_copy_holds_the_registry() {
        use core::task::Poll;
        let (registry, old, inc) = shared_root();
        let departure = registry
            .prepare_shared_member_departure(4103, 4102, old.root, inc)
            .unwrap();
        let lock = crate::sync::SharedMutex::new(registry);
        let copy = lock.lock_shared();
        assert_eq!(departure.poll_current_in(&lock), Poll::Pending);
        drop(copy);
        assert_eq!(departure.poll_current_in(&lock), Poll::Ready(true));
        let mut held = lock.lock();
        assert_eq!(departure.poll_current_in(&lock), Poll::Pending);
        held.spaces[0].incarnation += 1;
        drop(held);
        assert_eq!(departure.poll_current_in(&lock), Poll::Ready(false));
    }

    #[test]
    fn shared_member_image_changes_only_child_and_can_restore_its_exact_position() {
        let (mut registry, old, inc) = shared_root();
        let new = address(0x7720_0000);
        registry.spaces[0].next_epoch = 9;
        registry.spaces[0].mapping_generation = 7;
        let departure = registry
            .prepare_shared_member_departure(4103, 4102, old.root, inc)
            .unwrap();
        let prepared = registry
            .prepare_shared_member_image(&departure, new, 29)
            .unwrap();
        assert_eq!(registry.spaces[0].members, [4102, 4103, 4104]);
        assert_eq!(registry.spaces.len(), 1);
        assert!(
            registry
                .prepare_root_member_introduction(4105, old.root)
                .is_err()
        );
        let binding = registry
            .materialize_shared_member_image(&departure, prepared)
            .unwrap();
        assert!(registry.unpublished_pid_attach_resident_exact(binding));
        assert_ne!(binding.address_space_incarnation, inc);
        assert_eq!(registry.spaces[0].members, [4102, 4104]);
        assert_eq!(registry.incarnation_for_pid(4102), Some(inc));
        assert_eq!(registry.identity_for_pid(4104), Some(old));
        assert_eq!(registry.spaces[0].mapping_generation, 7);
        assert_eq!(registry.spaces[0].next_epoch, 9);
        assert_eq!(registry.image_retirements.present().count(), 0);
        registry.restore_shared_member_image(&departure, binding);
        assert_eq!(registry.spaces[0].members, [4102, 4103, 4104]);
        assert_eq!(registry.spaces.len(), 1);
        assert_eq!(registry.identity_for_pid(4103), Some(old));
        assert!(registry.space_index_for_root(new.root).is_none());
        drop(departure);
        registry.attach_pid(4105, old).unwrap();
    }

    #[test]
    fn shared_member_image_refuses_wrong_gate_stale_identity_and_source_or_destination_drift() {
        let (mut registry, old, inc) = shared_root();
        let new = address(0x7730_0000);
        for (child, parent, root, generation) in [
            (4102, 4102, old.root, inc),
            (4103, 4105, old.root, inc),
            (4103, 4102, new.root, inc),
            (4103, 4102, old.root, inc + 1),
            (8199, 4102, old.root, inc),
        ] {
            assert!(
                registry
                    .prepare_shared_member_departure(child, parent, root, generation)
                    .is_err()
            );
        }
        let ticket = registry
            .prepare_root_member_introduction(4105, old.root)
            .unwrap()
            .unwrap();
        assert!(
            registry
                .prepare_shared_member_departure(4103, 4102, old.root, inc)
                .is_err()
        );
        drop(ticket);
        let (other, _, _) = shared_root();
        let foreign = other
            .prepare_shared_member_departure(4103, 4102, old.root, inc)
            .unwrap();
        let source = registry
            .prepare_shared_member_departure(4103, 4102, old.root, inc)
            .unwrap();
        assert!(
            registry
                .prepare_shared_member_image(&foreign, new, 29)
                .is_err()
        );
        assert!(
            registry
                .prepare_shared_member_image(&source, old, 29)
                .is_err()
        );
        assert!(
            registry
                .prepare_shared_member_image(&source, new, 0)
                .is_err()
        );
        let prepared = registry
            .prepare_shared_member_image(&source, new, 29)
            .unwrap();
        registry.attach_pid(4105, new).unwrap();
        assert!(
            registry
                .materialize_shared_member_image(&source, prepared)
                .is_err()
        );
        assert_eq!(registry.spaces[0].members, [4102, 4103, 4104]);
        assert!(registry.unpublished_pid_attaches.present().next().is_none());
    }

    fn fixture() -> (
        MappingLeaseRegistry,
        MappingLeaseUnpublishedPidAttachBindingV1,
        RootMemberExclusionV1,
    ) {
        let mut registry = MappingLeaseRegistry::new();
        let (old, exclusion) =
            registry.image_mapping_replacement_fixture_for_test(4103, address(0x7410_0000), 71);
        let index = registry.space_index_for_pid(old.full_pid).unwrap();
        registry.spaces[index].next_epoch = 91;
        registry.spaces[index].mapping_generation = 17;
        registry.spaces[index].permission_generation = 23;
        (registry, old, exclusion)
    }

    #[test]
    fn image_mapping_actual_registry_rejects_stale_foreign_occupied_and_exhausted_prestate() {
        // This is the actual registry backend, not selector/allocator minting
        // or hardware proof. Failed preparation must leave old state resident.
        let (mut registry, old, exclusion) = fixture();
        let new_address = address(0x7420_0000);
        let foreign = RootMemberAdmissionV1::try_new(0x7430_0000, 301)
            .unwrap()
            .exclude()
            .unwrap();
        let mut stale = old;
        stale.root_generation += 1;
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    stale,
                    new_address.root,
                    72,
                    new_address,
                    &exclusion
                )
                .is_err()
        );
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    old,
                    new_address.root,
                    72,
                    new_address,
                    &foreign
                )
                .is_err()
        );
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    old,
                    old.generation_root,
                    72,
                    old.address_identity,
                    &exclusion
                )
                .is_err()
        );
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    old,
                    new_address.root,
                    0,
                    new_address,
                    &exclusion
                )
                .is_err()
        );
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    old,
                    new_address.root + 0x1000,
                    72,
                    new_address,
                    &exclusion
                )
                .is_err()
        );
        registry.attach_pid(4104, new_address).unwrap();
        assert!(
            registry
                .prepare_image_mapping_replacement_exact(
                    old,
                    new_address.root,
                    72,
                    new_address,
                    &exclusion
                )
                .is_err()
        );
        assert!(registry.unpublished_pid_attach_resident_exact(old));
        assert!(
            registry
                .image_retirements
                .slots()
                .iter()
                .all(Option::is_none)
        );
        registry.next_incarnation = u64::MAX;
        assert!(matches!(
            registry.prepare_image_mapping_replacement_exact(
                old,
                0x7440_0000,
                72,
                address(0x7440_0000),
                &exclusion
            ),
            Err(MappingLeaseKernelError::RangeExhausted)
        ));
        assert!(registry.unpublished_pid_attach_resident_exact(old));
        let state = &registry.spaces[registry.space_index_for_pid(old.full_pid).unwrap()];
        assert_eq!(
            (
                state.next_epoch,
                state.mapping_generation,
                state.permission_generation
            ),
            (91, 17, 23)
        );
        drop(exclusion);
    }

    #[test]
    fn image_mapping_actual_registry_hidden_abort_restores_full_old_state_without_allocation() {
        let (mut registry, old, exclusion) = fixture();
        let index = registry.space_index_for_pid(old.full_pid).unwrap();
        let old_members_allocation = registry.spaces[index].members.as_ptr();
        let original_len = registry.spaces.len();
        let mut prepared = registry
            .prepare_image_mapping_replacement_exact(
                old,
                0x7420_0000,
                72,
                address(0x7420_0000),
                &exclusion,
            )
            .unwrap();
        let new = prepared.new_binding();
        assert_ne!(new.address_space_incarnation, old.address_space_incarnation);
        assert!(registry.prepared_image_mapping_old_mutation_allowed_exact(
            &prepared,
            old.generation_root,
            0x1000,
            0x1000
        ));
        assert!(!registry.prepared_image_mapping_old_mutation_allowed_exact(
            &prepared,
            new.generation_root,
            0x1000,
            0x1000
        ));
        assert!(!prepared.is_materialized());
        registry.materialize_image_mapping_replacement_infallible(&mut prepared);
        assert!(prepared.is_materialized());
        assert!(registry.unpublished_pid_attach_resident_exact(new));
        assert!(registry.image_retirement_tombstone_exact(old));
        assert!(!registry.mutation_allowed_for_root(old.generation_root, 0x1000, 0x1000));
        assert!(registry.prepared_image_mapping_old_mutation_allowed_exact(
            &prepared,
            old.generation_root,
            0x1000,
            0x1000
        ));
        assert!(!registry.prepared_image_mapping_old_mutation_allowed_exact(
            &prepared,
            new.generation_root,
            0x1000,
            0x1000
        ));
        assert!(!registry.prepared_image_mapping_old_mutation_allowed_exact(
            &prepared,
            old.generation_root,
            u64::MAX,
            2
        ));
        let reserved_capacity = registry.spaces.capacity();
        registry.rollback_image_mapping_replacement_infallible(&mut prepared);
        assert_eq!(registry.spaces.capacity(), reserved_capacity);
        assert_eq!(registry.spaces.len(), original_len);
        assert!(registry.unpublished_pid_attach_resident_exact(old));
        assert!(registry.space_index_for_root(new.generation_root).is_none());
        assert!(
            registry
                .image_retirements
                .slots()
                .iter()
                .all(Option::is_none)
        );
        let restored = &registry.spaces[index];
        assert_eq!(restored.members.as_ptr(), old_members_allocation);
        assert_eq!(
            (
                restored.next_epoch,
                restored.mapping_generation,
                restored.permission_generation
            ),
            (91, 17, 23)
        );
        assert!(exclusion.matches(old.generation_root, old.address_space_incarnation));
        drop(prepared);
        drop(exclusion);
    }

    #[test]
    fn image_mapping_actual_registry_retired_marker_blocks_revival_and_stale_pa_cleanup() {
        let (mut registry, old, exclusion) = fixture();
        let mut prepared = registry
            .prepare_image_mapping_replacement_exact(
                old,
                0x7420_0000,
                72,
                address(0x7420_0000),
                &exclusion,
            )
            .unwrap();
        registry.materialize_image_mapping_replacement_infallible(&mut prepared);
        let new = prepared.new_binding();
        // Only the owner-local registry move is exercised; no selector CAS or
        // old-memory terminal is claimed by this native seam.
        let mut retired = prepared.commit_owner_after_selector_infallible();
        assert_eq!(retired.old_binding(), old);
        assert_eq!(retired.new_binding(), new);
        assert!(registry.retired_image_mapping_old_mutation_allowed_exact(
            &retired,
            old.generation_root,
            0x1000,
            0x1000
        ));
        assert!(!registry.retired_image_mapping_old_mutation_allowed_exact(
            &retired,
            new.generation_root,
            0x1000,
            0x1000
        ));
        drop(exclusion);
        assert!(
            registry
                .prepare_root_member_introduction(4105, old.generation_root)
                .is_err()
        );
        assert!(registry.attach_pid(4105, old.address_identity).is_err());
        assert!(
            registry
                .prepare_attach_pid_identity(4105, old.address_identity)
                .is_err()
        );
        assert!(
            registry
                .prepare_unpublished_pid_attach_exact(
                    4105,
                    old.generation_root,
                    old.root_generation + 1,
                    4105,
                    old.address_identity
                )
                .is_err()
        );
        // An unknown marker is not treated as an empty, fresh root even if
        // the corresponding tombstone were absent through inconsistent state.
        let tombstone_index = registry.space_index_for_root(old.generation_root).unwrap();
        let tombstone = registry.spaces.remove(tombstone_index);
        assert!(registry.root_identity_occupied_for_fresh_install(old.generation_root));
        assert!(registry.attach_pid(4105, old.address_identity).is_err());
        assert!(
            registry
                .prepare_root_member_introduction(4105, old.generation_root)
                .is_err()
        );
        assert!(!registry.retired_image_mapping_finish_matches_exact(&retired));
        registry.spaces.push(tombstone);
        assert!(registry.retired_image_mapping_finish_matches_exact(&retired));
        retired.old_binding.root_generation += 1;
        assert!(!registry.retired_image_mapping_finish_matches_exact(&retired));
        assert!(registry.unpublished_pid_attach_resident_exact(new));
        retired.old_binding = old;
        retired.state.incarnation += 1;
        assert!(!registry.retired_image_mapping_finish_matches_exact(&retired));
        retired.state.incarnation = old.address_space_incarnation;
        // Fixture cleanup invokes the private metadata terminal, not the
        // production finish that requires two actual non-mintable owners.
        registry.finish_retired_image_mapping_infallible(retired);
        assert!(registry.unpublished_pid_attach_resident_exact(new));
        assert_eq!(
            registry.spaces[registry.space_index_for_pid(new.full_pid).unwrap()].incarnation,
            new.address_space_incarnation
        );
        let reused = registry
            .prepare_unpublished_pid_attach_exact(
                4105,
                old.generation_root,
                old.root_generation + 1,
                4105,
                old.address_identity,
            )
            .unwrap();
        let reused = registry.commit_unpublished_pid_attach_hidden_infallible(reused);
        assert_ne!(
            reused.address_space_incarnation,
            old.address_space_incarnation
        );
        assert_ne!(reused.root_generation, old.root_generation);
        assert!(!registry.image_retirement_tombstone_exact(old));
        assert!(registry.unpublished_pid_attach_resident_exact(reused));
        assert!(registry.unpublished_pid_attach_resident_exact(new));
    }
}

#[cfg(test)]
mod root_member_admission_tests {
    use super::*;

    fn identity(root: u64) -> AddressSpaceIdentity {
        AddressSpaceIdentity {
            root,
            arch_context: [0; abi::aarch64_private_memory::L2_CONTEXT_PAGES],
        }
    }

    #[test]
    fn hidden_root_participant_never_becomes_single_visible_exclusion() {
        let mut registry = MappingLeaseRegistry::new();
        let address = identity(0x4000);
        let pid = (431 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let prepared = registry
            .prepare_unpublished_pid_attach_exact(pid, address.root, 3, u64::from(pid), address)
            .unwrap();
        let binding = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
        assert!(
            registry
                .prepare_single_root_member_exclusion(
                    pid,
                    address.root,
                    binding.address_space_incarnation
                )
                .is_err()
        );
        assert!(
            registry
                .prepare_root_member_introduction(pid + 1, address.root)
                .is_err()
        );
        assert!(
            registry
                .prepare_root_member_retirement(pid, address.root)
                .is_err()
        );
        assert!(registry.rollback_unpublished_pid_attach_hidden_exact(binding));
    }

    #[test]
    fn prepared_join_and_noop_block_exclusion_and_retirement_until_commit_or_drop() {
        let mut registry = MappingLeaseRegistry::new();
        let address = identity(0x4000);
        let incarnation = registry.attach_pid(4103, address).unwrap();
        for pid in [4103, 4104] {
            let prepared = registry.prepare_attach_pid_identity(pid, address).unwrap();
            assert!(
                registry
                    .prepare_single_root_member_exclusion(4103, address.root, incarnation)
                    .is_err()
            );
            assert!(
                registry
                    .prepare_root_member_retirement(4103, address.root)
                    .is_err()
            );
            assert_eq!(registry.spaces[0].members.as_slice(), [4103]);
            drop(prepared);
            let excluded = registry
                .prepare_single_root_member_exclusion(4103, address.root, incarnation)
                .unwrap();
            assert!(registry.prepare_attach_pid_identity(pid, address).is_err());
            assert!(
                registry
                    .detach_pid(4103, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
                    .is_err()
            );
            assert!(!registry.root_member_install_allowed(address.root));
            drop(excluded);
        }
        let prepared = registry.prepare_attach_pid_identity(4104, address).unwrap();
        registry.commit_prepared_attach_identity_infallible(prepared);
        assert_eq!(registry.spaces[0].members.as_slice(), [4103, 4104]);
        assert!(registry.spaces[0].member_admission.is_idle());
        assert!(
            registry
                .prepare_single_root_member_exclusion(4103, address.root, incarnation)
                .is_err()
        );
    }

    #[test]
    fn pending_root_cannot_retire_or_reuse_and_foreign_ticket_stays_owned() {
        let mut registry = MappingLeaseRegistry::new();
        let address = identity(0x4000);
        let incarnation = registry.attach_pid(4103, address).unwrap();
        let ticket = registry
            .prepare_root_member_introduction(4104, address.root)
            .unwrap()
            .unwrap();
        let (_, ticket) = registry
            .prepare_root_member_publication(ticket, 8200, address.root)
            .unwrap_err();
        assert!(
            registry
                .detach_pid(4103, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
                .is_err()
        );
        assert!(
            registry
                .prepare_root_member_retirement(4103, address.root)
                .is_err()
        );
        assert_eq!(
            registry.incarnation_for_root(address.root),
            Some(incarnation)
        );
        drop(ticket);
        let retirement = registry
            .prepare_root_member_retirement(4103, address.root)
            .unwrap();
        assert!(retirement.retains_root(address.root));
        assert!(
            registry
                .prepare_root_member_introduction(4104, address.root)
                .is_err()
        );
        assert!(registry.prepare_attach_pid_identity(4104, address).is_err());
        registry
            .detach_pid(4103, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
            .unwrap();
        assert!(registry.is_root_retiring(address.root));
        assert!(
            registry
                .prepare_root_member_introduction(4104, address.root)
                .is_err()
        );
        registry.complete_retirement(address.root).unwrap();
        let next = registry.attach_pid(8200, address).unwrap();
        assert_ne!(incarnation, next);
        assert!(
            registry
                .prepare_single_root_member_exclusion(8200, address.root, incarnation)
                .is_err()
        );
        let new_exclusion = registry
            .prepare_single_root_member_exclusion(8200, address.root, next)
            .unwrap();
        drop(retirement);
        assert!(new_exclusion.matches(address.root, next));
    }
}

#[cfg(test)]
mod protected_endpoint_and_initial_image_tests {
    use core::cell::Cell;

    use abi::mapping_lease::{MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE};

    use super::*;

    const INITIAL_EXPORT_TEST_PID: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
    const INITIAL_EXPORT_TEST_PEER: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 8;

    #[test]
    fn protected_census_binding_requires_live_exact_lease_without_architecture_reentry() {
        let pid = (0x79 << abi::proc::PID_INDEX_BITS_V1)
            | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
        let target = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7900_0000,
            19,
            u64::from(pid),
        )
        .unwrap();
        let ranges = core::array::from_fn(|index| MappingLeaseRangeV1 {
            start_va: 0x0003_0700_0000 + index as u64 * MAPPING_LEASE_PAGE_SIZE_V1,
            byte_len: MAPPING_LEASE_PAGE_SIZE_V1,
            required_perms: MAPPING_LEASE_PERM_READ,
            reserved0: 0,
        });
        let spans = core::array::from_fn(|index| MappingLeasePhysicalSpanV1 {
            range_index: index as u32,
            first_page_index: 0,
            physical_base: 0x7900_1000 + index as u64 * MAPPING_LEASE_PAGE_SIZE_V1,
            page_count: 1,
            actual_perms: MAPPING_LEASE_PERM_READ,
        });
        let spec = ProtectedEndpointMappingLeaseSpecV1::try_new(target, 23, ranges, spans).unwrap();
        let effect = bind_protected_endpoint_mapping_effect_owner(
            ProtectedEndpointHostMappingEffectOwnerV1 {
                spec,
                resident: Cell::new(true),
                reads: Cell::new(0),
            },
        )
        .unwrap_or_else(|_| panic!("actual architecture binding"));
        let reservation = reserve_protected_endpoint_mapping_lease(effect)
            .unwrap_or_else(|_| panic!("actual registry reservation"));
        let mut owner = reservation.commit_hidden_infallible();
        assert!(
            !owner.retained_binding_exact(),
            "hidden custody is not coverage"
        );
        owner.mark_visible_retained([0x79; 32]).unwrap();
        assert!(owner.retained_binding_exact());
        assert_eq!(owner.spec().page_count(), 4);
        let unmatching_pid = target.full_pid() + 1;
        assert_ne!(owner.spec().target().full_pid(), unmatching_pid);
        for index in 0..4 {
            let span = spans[index];
            let range = ranges[index];
            assert!(
                owner
                    .spec()
                    .overlaps_physical(span.physical_base, MAPPING_LEASE_PAGE_SIZE_V1),
                "all retained extents exclude Frames even without a matching scanned PID"
            );
            assert!(
                owner
                    .spec()
                    .overlaps(range.start_va, 0x1000, MAPPING_LEASE_PAGE_SIZE_V1)
            );
            assert!(
                owner
                    .spec()
                    .overlaps(0x1000, span.physical_base, MAPPING_LEASE_PAGE_SIZE_V1)
            );
        }
        assert!(
            !owner
                .spec()
                .overlaps_physical(0x7900_5000, MAPPING_LEASE_PAGE_SIZE_V1)
        );
        assert!(
            !owner
                .spec()
                .overlaps(0x0003_0700_4000, 0x1000, MAPPING_LEASE_PAGE_SIZE_V1)
        );
        assert!(
            owner.spec().overlaps_physical(u64::MAX, 2),
            "overflow is fail-closed"
        );
        let mut overflow_spans = spans;
        overflow_spans[3].physical_base = u64::MAX & !(MAPPING_LEASE_PAGE_SIZE_V1 - 1);
        assert!(
            ProtectedEndpointMappingLeaseSpecV1::try_new(target, 23, ranges, overflow_spans)
                .is_none()
        );
        let reads = owner.effect_owner._architecture_owner.reads.get();
        owner.effect_owner._architecture_owner.resident.set(false);
        assert!(
            owner.retained_binding_exact(),
            "structural custody alone cannot certify PTEs"
        );
        assert_eq!(owner.effect_owner._architecture_owner.reads.get(), reads);
        assert!(
            !owner.resident_exact(),
            "the PTE authority remains a separate check"
        );
        owner.effect_owner._architecture_owner.resident.set(true);
        let original = owner.entry;
        PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock().entries[owner.slot_index] = None;
        assert!(!owner.retained_binding_exact(), "missing registry custody");
        PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock().entries[owner.slot_index] = Some(original);
        let digest = owner.effect_owner.effect_digest;
        owner.effect_owner.effect_digest = [0; 32];
        assert!(
            !owner.retained_binding_exact(),
            "architecture binding drift"
        );
        owner.effect_owner.effect_digest = digest;
        owner.endpoint_set_digest = [0; 32];
        assert!(!owner.retained_binding_exact(), "unbound endpoint family");
        owner.endpoint_set_digest = [0x79; 32];
        owner.terminal = true;
        assert!(
            !owner.retained_binding_exact(),
            "terminal custody cannot be borrowed"
        );
        owner.terminal = false;
        // Restore fixture-local hidden state only to exercise the real rollback
        // owner and release precisely this slot; no production transition is added.
        owner.phase = PROTECTED_ENDPOINT_MAPPING_PHASE_HIDDEN_V1;
        owner.endpoint_set_digest = [0; 32];
        let slot = owner.slot_index;
        drop(owner);
        assert!(PROTECTED_ENDPOINT_MAPPING_REGISTRY_V1.lock().entries[slot].is_none());
    }

    fn initial_image_preparation(
        registry: &mut MappingLeaseRegistry,
    ) -> (
        PreparedMappingLeaseAttachIdentityV1,
        AddressSpaceIdentity,
        u64,
    ) {
        let identity = identity(0x5900_0000);
        let prepared = registry
            .prepare_initial_image_export_attach_identity(INITIAL_EXPORT_TEST_PID, identity)
            .unwrap();
        let incarnation = prepared.expected_incarnation().unwrap();
        assert!(registry.initial_image_export_attach_is_current_exact(
            &prepared,
            INITIAL_EXPORT_TEST_PID,
            identity,
            incarnation,
        ));
        (prepared, identity, incarnation)
    }

    fn rejected_initial_image_preparation(
        registry: &mut MappingLeaseRegistry,
        prepared: PreparedMappingLeaseAttachIdentityV1,
        pid: u32,
        identity: AddressSpaceIdentity,
        incarnation: u64,
    ) {
        let before = alloc::format!("{registry:?}");
        let retained = alloc::format!("{prepared:?}");
        let (error, prepared) = registry
            .commit_initial_image_export_attach_identity_exact(prepared, pid, identity, incarnation)
            .expect_err("stale initial-image preparation must return its owner");
        assert_eq!(error, MappingLeaseKernelError::Busy);
        assert_eq!(alloc::format!("{registry:?}"), before);
        assert_eq!(alloc::format!("{prepared:?}"), retained);
    }

    #[test]
    fn initial_image_export_attach_rejects_len_capacity_and_exact_identity_drift() {
        let incarnation_variant = 4 + abi::aarch64_private_memory::L2_CONTEXT_PAGES;
        for variant in 0..=incarnation_variant {
            let mut registry = MappingLeaseRegistry::new();
            let (prepared, mut expected_identity, mut expected_incarnation) =
                initial_image_preparation(&mut registry);
            let mut expected_pid = INITIAL_EXPORT_TEST_PID;
            match variant {
                0 => {
                    registry
                        .attach_pid(INITIAL_EXPORT_TEST_PEER, identity(0x5910_0000))
                        .unwrap();
                }
                1 => registry.spaces = Vec::new(),
                2 => expected_pid = INITIAL_EXPORT_TEST_PEER,
                3 => expected_identity.root += 4096,
                value if value == incarnation_variant => expected_incarnation += 1,
                value => expected_identity.arch_context[value - 4] += 4096,
            }
            rejected_initial_image_preparation(
                &mut registry,
                prepared,
                expected_pid,
                expected_identity,
                expected_incarnation,
            );
        }
    }

    #[test]
    fn initial_image_export_attach_rejects_noop_join_and_pid_or_root_collision() {
        let mut registry = MappingLeaseRegistry::new();
        let address = identity(0x5900_0000);
        let incarnation = registry
            .attach_pid(INITIAL_EXPORT_TEST_PID, address)
            .unwrap();
        for pid in [INITIAL_EXPORT_TEST_PID, INITIAL_EXPORT_TEST_PEER] {
            assert!(matches!(
                registry.prepare_initial_image_export_attach_identity(pid, address),
                Err(MappingLeaseKernelError::Busy)
            ));
            let prepared = registry.prepare_attach_pid_identity(pid, address).unwrap();
            rejected_initial_image_preparation(&mut registry, prepared, pid, address, incarnation);
        }
        for root_collision in [false, true] {
            let mut registry = MappingLeaseRegistry::new();
            let (prepared, address, incarnation) = initial_image_preparation(&mut registry);
            let (pid, collision) = if root_collision {
                (INITIAL_EXPORT_TEST_PEER, address)
            } else {
                (INITIAL_EXPORT_TEST_PID, identity(0x5910_0000))
            };
            registry.attach_pid(pid, collision).unwrap();
            // Keep the prepared length exact so absence, not only length,
            // must reject this collision.
            let mut prepared = prepared;
            if let PreparedMappingLeaseAttachActionV1::RegisterIdentity {
                expected_spaces_len,
                ..
            } = &mut prepared.action
            {
                *expected_spaces_len = registry.spaces.len();
            }
            rejected_initial_image_preparation(
                &mut registry,
                prepared,
                INITIAL_EXPORT_TEST_PID,
                address,
                incarnation,
            );
        }
    }

    #[test]
    fn initial_image_export_attach_rejects_hidden_and_retiring_roots() {
        for variant in 0..4 {
            let mut registry = MappingLeaseRegistry::new();
            let (prepared, address, incarnation) = initial_image_preparation(&mut registry);
            match variant {
                0..=2 => {
                    registry.unpublished_pid_attaches.set(
                        0,
                        Some(MappingLeaseUnpublishedPidAttachBindingV1 {
                            binding_slot: 0,
                            full_pid: if variant == 0 {
                                INITIAL_EXPORT_TEST_PID
                            } else {
                                INITIAL_EXPORT_TEST_PEER
                            },
                            generation_root: if variant == 1 {
                                address.root
                            } else {
                                0x5910_0000
                            },
                            root_generation: 1,
                            cap_table_owner_generation: u64::from(INITIAL_EXPORT_TEST_PEER),
                            address_identity: if variant == 2 {
                                address
                            } else {
                                identity(0x5910_0000)
                            },
                            address_space_incarnation: incarnation + 1,
                        }),
                    );
                }
                3 => {
                    registry
                        .attach_pid(INITIAL_EXPORT_TEST_PEER, address)
                        .unwrap();
                    registry
                        .detach_pid(
                            INITIAL_EXPORT_TEST_PEER,
                            MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
                        )
                        .unwrap();
                    assert!(registry.is_root_retiring(address.root));
                }
                _ => unreachable!(),
            }
            assert!(registry.spaces.is_empty());
            assert!(matches!(
                registry
                    .prepare_initial_image_export_attach_identity(INITIAL_EXPORT_TEST_PID, address),
                Err(MappingLeaseKernelError::Busy)
            ));
            rejected_initial_image_preparation(
                &mut registry,
                prepared,
                INITIAL_EXPORT_TEST_PID,
                address,
                incarnation,
            );
        }
    }

    #[test]
    fn initial_image_export_attach_rejects_nonempty_or_mutated_prepared_state() {
        for variant in 0..12 {
            let mut registry = MappingLeaseRegistry::new();
            let (mut prepared, address, incarnation) = initial_image_preparation(&mut registry);
            let PreparedMappingLeaseAttachActionV1::RegisterIdentity {
                expected_spaces_len,
                state,
            } = &mut prepared.action
            else {
                panic!("fresh preparation")
            };
            match variant {
                0 => *expected_spaces_len += 1,
                1 => state.identity.root += 4096,
                2 => state.identity.arch_context[0] += 4096,
                3 => state.incarnation = 0,
                4 => state.next_epoch += 1,
                5 => state.mapping_generation += 1,
                6 => state.permission_generation += 1,
                7 => state.members.push(INITIAL_EXPORT_TEST_PID),
                8 => state.dying = true,
                9 => state.leases.push(MappingLeaseEntry {
                    request: MappingLeaseBindRequestV1::default(),
                    ranges: Vec::new(),
                    receipt: MappingLeaseReceiptV1::default(),
                    spans: Vec::new(),
                }),
                10 => state
                    .transient_outputs
                    .push(MappingLeaseTransientOutputEntryV1 {
                        snapshot: MappingLeaseTransientOutputSnapshotV1 {
                            lease_id: 1,
                            address_space_incarnation: incarnation,
                            mapping_epoch: 1,
                            mapping_generation: 1,
                            permission_generation: 1,
                            full_pid: INITIAL_EXPORT_TEST_PID,
                            root: address.root,
                            address_revision: 1,
                            exact_start: 4096,
                            exact_len: 4096,
                            page_count: 1,
                            pages: [MappingLeaseExactOutputPageV1::new(
                                0,
                                4096,
                                4096,
                                MAPPING_LEASE_PERM_READ,
                            );
                                MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1],
                            canonical_digest: [1; 32],
                        },
                        phase: MappingLeaseTransientOutputPhaseV1::Live,
                    })
                    .unwrap(),
                11 => state.members[0] = INITIAL_EXPORT_TEST_PEER,
                _ => unreachable!(),
            }
            rejected_initial_image_preparation(
                &mut registry,
                prepared,
                INITIAL_EXPORT_TEST_PID,
                address,
                incarnation,
            );
        }
    }

    #[test]
    fn initial_image_export_attach_capacity_and_incarnation_exhaustion_stay_closed() {
        let mut registry = MappingLeaseRegistry::new();
        for index in 0..MAPPING_LEASE_MAX_ADDRESS_SPACES {
            registry
                .attach_pid(
                    index as u32 + 1,
                    identity(0x6000_0000 + index as u64 * 0x10000),
                )
                .unwrap();
        }
        let next = registry.next_incarnation;
        assert!(matches!(
            registry.prepare_initial_image_export_attach_identity(
                (1 << abi::proc::PID_INDEX_BITS_V1) | 1000,
                identity(0x7000_0000)
            ),
            Err(MappingLeaseKernelError::NoMemory)
        ));
        assert_eq!(registry.next_incarnation, next);
        let mut registry = MappingLeaseRegistry::new();
        registry.next_incarnation = u64::MAX;
        assert!(matches!(
            registry.prepare_initial_image_export_attach_identity(
                INITIAL_EXPORT_TEST_PID,
                identity(0x5900_0000)
            ),
            Err(MappingLeaseKernelError::RangeExhausted)
        ));
        assert!(registry.spaces.is_empty());
        assert_eq!(registry.next_incarnation, u64::MAX);
    }

    fn initial_export_test_regions()
    -> [abi::initial_image_export::InitialImageExportRegionProjectionV1; 7] {
        let mut offset = 0;
        core::array::from_fn(|index| {
            let pages = if index == 0 { 128 } else { 1 };
            let mut region = abi::initial_image_export::InitialImageExportRegionProjectionV1 {
                index: index as u16,
                writer_domain: abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
                guest_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
                start_va: 0x3_0e00_0000 + offset,
                byte_len: pages * 4096,
                allocation_generation: 1,
                physical_base: 0x8000_0000 + offset,
                page_count: pages as u32,
                ..Default::default()
            };
            offset += region.byte_len;
            region.extent_digest =
                abi::initial_image_export::initial_image_export_extent_digest_v1(&region);
            region
        })
    }

    #[test]
    fn initial_image_export_lease_uses_main_registry_exclusion_and_exact_removal() {
        let mut registry = MappingLeaseRegistry::new();
        let (mut prepared, address, _) = initial_image_preparation(&mut registry);
        let regions = initial_export_test_regions();
        let mapping = registry
            .prepare_initial_image_export_mapping_lease(&mut prepared, 3, 5, &regions)
            .unwrap();
        assert!(registry.spaces.is_empty());
        assert!(registry.initial_image_export_lease.is_none());
        assert_eq!(mapping.binding.receipt.page_count, 134);
        assert_eq!(mapping.binding.receipt.span_count, 7);
        assert!(registry.initial_image_export_mapping_commit_is_current_exact(&prepared, &mapping));
        let binding =
            registry.commit_initial_image_export_mapping_lease_infallible(prepared, mapping);
        assert_eq!(registry.spaces[0].leases.len(), 1);
        assert!(registry.initial_image_export_lease_is_resident_exact(binding));
        // A completed unrelated mapping/permission transaction does not
        // change root allocation identity, incarnation, or this exact lease.
        registry.spaces[0].mapping_generation = 2;
        registry.spaces[0].permission_generation = 3;
        assert!(registry.initial_image_export_lease_is_resident_exact(binding));
        assert!(registry.initial_image_export_retirement_ready_exact(binding));
        for region in regions {
            assert!(!registry.mutation_allowed_for_root(
                address.root,
                region.start_va,
                region.byte_len
            ));
            assert!(!registry.physical_reclaim_allowed(region.physical_base, region.byte_len));
            assert!(
                registry.initial_image_export_virtual_mutation_allowed_exact(
                    binding,
                    address.root,
                    region.start_va,
                    region.byte_len
                )
            );
        }
        assert!(
            !registry.initial_image_export_virtual_mutation_allowed_exact(
                binding,
                address.root,
                regions[6].start_va + 4096,
                4096
            )
        );
        assert!(!registry.rollback_new_lease(binding.receipt.lease_id));
        assert!(matches!(
            registry.detach_pid(
                INITIAL_EXPORT_TEST_PID,
                MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN
            ),
            Err(MappingLeaseKernelError::Busy)
        ));
        assert!(matches!(
            registry.prepare_attach_pid_identity(INITIAL_EXPORT_TEST_PEER, address),
            Err(MappingLeaseKernelError::Busy)
        ));
        let mut wrong = binding;
        wrong.address_revision += 1;
        assert!(!registry.initial_image_export_lease_is_resident_exact(wrong));
        assert!(!registry.remove_initial_image_export_lease_after_terminal_exact(wrong));
        assert!(registry.initial_image_export_lease_is_resident_exact(binding));
        // This is the registry core only. The production parent requires the
        // actual closure and terminal mapping owner before calling removal.
        assert!(registry.remove_initial_image_export_lease_after_terminal_exact(binding));
        assert!(!registry.remove_initial_image_export_lease_after_terminal_exact(binding));
        for region in regions {
            assert!(registry.mutation_allowed_for_root(
                address.root,
                region.start_va,
                region.byte_len
            ));
            assert!(registry.physical_reclaim_allowed(region.physical_base, region.byte_len));
        }
    }

    #[test]
    fn initial_image_export_lease_prepare_rejects_invalid_geometry_before_membership() {
        for variant in 0..12 {
            let mut registry = MappingLeaseRegistry::new();
            let (mut prepared, _, _) = initial_image_preparation(&mut registry);
            let mut regions = initial_export_test_regions();
            match variant {
                0 => regions[1].index = 0,
                1 => regions[1].reserved0 = 1,
                2 => regions[1].writer_domain = u16::MAX,
                3 => regions[1].guest_perms = MAPPING_LEASE_PERM_WRITE,
                4 => regions[1].physical_base = regions[0].physical_base,
                5 => regions[1].physical_base += 1,
                6 => regions[1].byte_len = u64::MAX,
                7 => regions[1].start_va = regions[0].start_va,
                8 => regions[1].page_count = 0,
                9 => {
                    regions[6].page_count = 2;
                    regions[6].byte_len = 8192;
                }
                10 => regions[1].allocation_generation = 0,
                11 => regions[1].allocation_generation = u64::MAX,
                _ => unreachable!(),
            }
            for region in &mut regions {
                region.extent_digest =
                    abi::initial_image_export::initial_image_export_extent_digest_v1(region);
            }
            assert!(
                registry
                    .prepare_initial_image_export_mapping_lease(&mut prepared, 3, 5, &regions)
                    .is_err(),
                "variant {variant}"
            );
            assert!(registry.spaces.is_empty());
            assert!(registry.initial_image_export_lease.is_none());
        }
    }

    #[test]
    fn initial_image_export_retirement_rejects_other_custody_before_unmap() {
        for variant in 0..3 {
            let mut registry = MappingLeaseRegistry::new();
            let (mut prepared, address, incarnation) = initial_image_preparation(&mut registry);
            let regions = initial_export_test_regions();
            let mapping = registry
                .prepare_initial_image_export_mapping_lease(&mut prepared, 3, 5, &regions)
                .unwrap();
            let binding =
                registry.commit_initial_image_export_mapping_lease_infallible(prepared, mapping);
            assert!(registry.initial_image_export_retirement_ready_exact(binding));
            let peer_root = 0x5910_0000;
            match variant {
                0 => {
                    let mut other = registry.spaces[0].leases[0].clone();
                    other.receipt.lease_id += 1;
                    registry.spaces[0].leases.push(other);
                }
                1 => registry.spaces[0]
                    .transient_outputs
                    .push(MappingLeaseTransientOutputEntryV1 {
                        snapshot: MappingLeaseTransientOutputSnapshotV1 {
                            lease_id: 99,
                            address_space_incarnation: incarnation,
                            mapping_epoch: 1,
                            mapping_generation: 1,
                            permission_generation: 1,
                            full_pid: INITIAL_EXPORT_TEST_PID,
                            root: address.root,
                            address_revision: 5,
                            exact_start: 4096,
                            exact_len: 4096,
                            page_count: 1,
                            pages: [MappingLeaseExactOutputPageV1::new(
                                0,
                                4096,
                                4096,
                                MAPPING_LEASE_PERM_READ,
                            );
                                MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1],
                            canonical_digest: [1; 32],
                        },
                        phase: MappingLeaseTransientOutputPhaseV1::Live,
                    })
                    .unwrap(),
                2 => {
                    registry
                        .attach_pid(INITIAL_EXPORT_TEST_PEER, identity(peer_root))
                        .unwrap();
                    let mut alias = registry.spaces[0].leases[0].clone();
                    alias.receipt.lease_id += 1;
                    registry.spaces[1].leases.push(alias);
                }
                _ => unreachable!(),
            }
            assert!(
                registry.initial_image_export_lease_is_resident_exact(binding),
                "variant {variant}"
            );
            let before = alloc::format!("{registry:?}");
            assert!(
                !registry.initial_image_export_retirement_ready_exact(binding),
                "variant {variant}"
            );
            assert!(
                !registry.remove_initial_image_export_lease_after_terminal_exact(binding),
                "variant {variant}"
            );
            assert_eq!(alloc::format!("{registry:?}"), before, "variant {variant}");
            assert!(
                !registry.physical_reclaim_allowed(regions[0].physical_base, regions[0].byte_len)
            );
        }
    }

    #[test]
    fn initial_image_export_lease_revalidates_reserved_storage_and_exact_binding() {
        for variant in 0..7 {
            let mut registry = MappingLeaseRegistry::new();
            let (mut prepared, _, _) = initial_image_preparation(&mut registry);
            let mut mapping = registry
                .prepare_initial_image_export_mapping_lease(
                    &mut prepared,
                    3,
                    5,
                    &initial_export_test_regions(),
                )
                .unwrap();
            assert!(
                registry.initial_image_export_mapping_commit_is_current_exact(&prepared, &mapping)
            );
            match variant {
                0 => {
                    registry
                        .attach_pid(INITIAL_EXPORT_TEST_PEER, identity(0x5910_0000))
                        .unwrap();
                }
                1 => registry.initial_image_export_lease = Some(mapping.binding),
                2 => mapping.binding.receipt.receipt_digest = abi::proof::Digest256::zero(),
                3 => mapping.entry.spans[0].physical_base += 4096,
                4 => mapping.entry.ranges[0].byte_len += 4096,
                5 => {
                    let PreparedMappingLeaseAttachActionV1::RegisterIdentity { state, .. } =
                        &mut prepared.action
                    else {
                        panic!("fresh preparation")
                    };
                    state.leases = Vec::new();
                }
                6 => mapping.binding.identity.arch_context[1] += 4096,
                _ => unreachable!(),
            }
            assert!(
                !registry.initial_image_export_mapping_commit_is_current_exact(&prepared, &mapping),
                "variant {variant}"
            );
            assert!(
                registry
                    .spaces
                    .iter()
                    .all(|space| !space.members.contains(&INITIAL_EXPORT_TEST_PID))
            );
        }
    }

    fn initial_export_teardown_fixture() -> (
        MappingLeaseRegistry,
        InitialImageExportMappingLeaseBindingV1,
    ) {
        let mut registry = MappingLeaseRegistry::new();
        let (mut prepared, _, _) = initial_image_preparation(&mut registry);
        let mapping = registry
            .prepare_initial_image_export_mapping_lease(
                &mut prepared,
                3,
                5,
                &initial_export_test_regions(),
            )
            .unwrap();
        let binding =
            registry.commit_initial_image_export_mapping_lease_infallible(prepared, mapping);
        (registry, binding)
    }

    #[test]
    fn initial_image_export_teardown_preallocates_before_exact_empty_detach() {
        let (mut registry, binding) = initial_export_teardown_fixture();
        assert!(!registry.initial_image_export_teardown_is_current_exact(binding));
        assert!(matches!(
            registry.detach_initial_image_export_teardown_exact(binding),
            Err(MappingLeaseKernelError::Busy)
        ));
        registry
            .prepare_initial_image_export_teardown_storage(binding)
            .unwrap();
        assert!(registry.initial_image_export_lease_is_resident_exact(binding));
        assert!(!registry.initial_image_export_teardown_is_current_exact(binding));
        let capacity = registry.retiring_spaces.capacity();
        assert!(capacity >= 1);
        assert!(registry.remove_initial_image_export_lease_after_terminal_exact(binding));
        assert!(registry.initial_image_export_teardown_is_current_exact(binding));
        registry
            .detach_initial_image_export_teardown_exact(binding)
            .unwrap();
        assert_eq!(registry.retiring_spaces.capacity(), capacity);
        assert!(registry.spaces.is_empty());
        assert_eq!(registry.retiring_spaces.len(), 1);
        assert_eq!(registry.retiring_spaces[0].root, binding.identity.root);
        assert_eq!(
            registry.retiring_spaces[0].incarnation,
            binding.receipt.address_space_incarnation
        );
        assert!(matches!(
            registry.detach_initial_image_export_teardown_exact(binding),
            Err(MappingLeaseKernelError::Busy)
        ));
    }

    #[test]
    fn initial_image_export_teardown_rejects_changed_identity_membership_and_capacity() {
        for variant in 0..8 {
            let (mut registry, mut binding) = initial_export_teardown_fixture();
            registry
                .prepare_initial_image_export_teardown_storage(binding)
                .unwrap();
            assert!(registry.remove_initial_image_export_lease_after_terminal_exact(binding));
            assert!(registry.initial_image_export_teardown_is_current_exact(binding));
            match variant {
                0 => binding.pid = INITIAL_EXPORT_TEST_PEER,
                1 => binding.identity.root += 4096,
                2 => binding.identity.arch_context[1] += 4096,
                3 => binding.receipt.address_space_incarnation += 1,
                4 => registry.retiring_spaces = Vec::new(),
                5 => registry.spaces[0].members.push(INITIAL_EXPORT_TEST_PEER),
                6 => registry.spaces[0].leases.push(MappingLeaseEntry {
                    request: MappingLeaseBindRequestV1::default(),
                    ranges: Vec::new(),
                    receipt: MappingLeaseReceiptV1::default(),
                    spans: Vec::new(),
                }),
                7 => registry.spaces[0].dying = true,
                _ => unreachable!(),
            }
            let before = alloc::format!("{registry:?}");
            assert!(
                !registry.initial_image_export_teardown_is_current_exact(binding),
                "variant {variant}"
            );
            assert!(
                matches!(
                    registry.detach_initial_image_export_teardown_exact(binding),
                    Err(MappingLeaseKernelError::Busy)
                ),
                "variant {variant}"
            );
            assert_eq!(alloc::format!("{registry:?}"), before, "variant {variant}");
        }
    }

    #[test]
    fn initial_image_export_teardown_prepare_rejects_retirement_pressure() {
        let (mut registry, binding) = initial_export_teardown_fixture();
        for index in 0..MAPPING_LEASE_MAX_ADDRESS_SPACES {
            registry
                .ensure_untracked_root_retiring(0x7000_0000 + index as u64 * 0x10000)
                .unwrap();
        }
        let before = alloc::format!("{registry:?}");
        assert_eq!(
            registry.prepare_initial_image_export_teardown_storage(binding),
            Err(MappingLeaseKernelError::NoMemory)
        );
        assert_eq!(alloc::format!("{registry:?}"), before);
        assert!(registry.initial_image_export_lease_is_resident_exact(binding));
    }

    fn identity(root: u64) -> AddressSpaceIdentity {
        AddressSpaceIdentity {
            root,
            arch_context: core::array::from_fn(|index| root + (index as u64 + 1) * 4096),
        }
    }
}

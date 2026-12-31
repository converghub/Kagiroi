//! Architecture-neutral pinned mapping lease mechanism.
//!
//! This module owns only address-space lifetime identity, mapped-resource
//! observations, overlap exclusion, and deterministic receipts. ArtifactStream
//! policy and acceptance remain outside the kernel.

#[cfg(target_arch = "aarch64")]
mod bind_publication;
mod deferred_batch;
#[cfg(all(target_arch = "aarch64", not(test)))]
mod initial_image_output;
mod member_admission;
mod registry;
#[cfg(any(kagiroi_linux_personality_active, test))]
pub use member_admission::RootMemberExclusionV1;
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) use member_admission::{
    PreparedRootMemberPublicationV1, RootMemberIntroductionV1, RootMemberRegistrationV1,
    RootMemberRetirementV1,
};
mod types;

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use initial_image_output::{
    InitialImageOutputCaptureV1, InitialImageOutputMappingOwnerV1,
};

// The lifecycle and registry locks admit shared holders (see
// `acquire_shared_mutation_guard_for_root`). Every guard type named in this
// module belongs to one of those two locks, so it is their exclusive guard.
use crate::sync::{SharedMutex, SharedMutexGuard as MutexGuard, SharedMutexReadGuard};
use core::cell::Cell;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(any(test, target_arch = "aarch64"))]
mod alloc_and_map_observation;
#[cfg(any(test, target_arch = "aarch64"))]
mod endpoint_mmio_observation;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn observe_endpoint_mmio_failure(record: abi::endpoint_mmio_failure::Record) {
    endpoint_mmio_observation::record(record);
}
#[cfg(any(test, target_arch = "aarch64"))]
mod fatal_page_fault_observation;
/// Fixed diagnostic only: no Registry/Proc/allocator lookup while publishing.
#[cfg(any(test, target_arch = "aarch64"))]
mod first_failure_observation;
#[cfg(any(test, target_arch = "aarch64"))]
mod shared_page_mapping_observation;

#[cfg(target_arch = "aarch64")]
pub(crate) fn observe_shared_page_mapping_failure(
    record: abi::shared_page_mapping_failure::Record,
) {
    shared_page_mapping_observation::record(record);
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn observe_fatal_page_fault_failure(record: abi::fatal_page_fault_failure::Record) {
    fatal_page_fault_observation::record(record);
}

use crate::memory::execution_address_identity_core::ExecutionAddressIdentityMirrorV1;

#[cfg(target_arch = "aarch64")]
use abi::mapping_lease::{MappingLeaseBindRequestV1, MappingLeaseRangeV1};

#[cfg(test)]
pub(crate) use deferred_batch::deferred_mutation_batch_roots_are_current_exact_v1;
#[allow(
    unused_imports,
    reason = "exact N=2 batch custody is intentionally exposed for the pending x86 production compositor; current production caller count is zero"
)]
pub(crate) use deferred_batch::{
    AddressSpaceMutationBatchGuardV1, acquire_deferred_mutation_batch_guard_for_roots_exact_v1,
};
pub use registry::MappingLeaseRegistry;
#[allow(
    unused_imports,
    reason = "B2.1B exposes typed custody before the production compositor connection"
)]
#[allow(
    unused_imports,
    reason = "Phase 5 C3.1 exposes the exact architecture-owner bind to the caller-zero x86 compositor primitive"
)]
pub(crate) use registry::bind_protected_endpoint_mapping_effect_owner;
#[cfg(test)]
use registry::mapping_lease_transient_output_digest_v1;
pub(crate) use registry::{
    ProtectedEndpointArchitectureMappingCustodyV1, ProtectedEndpointMappingEffectOwnerV1,
    ProtectedEndpointMappingLeaseOwnerV1, reserve_protected_endpoint_mapping_lease,
};
#[cfg(test)]
pub(crate) use registry::{
    ProtectedEndpointHostMappingEffectOwnerV1, ProtectedEndpointMappingLeaseReservationV1,
    protected_endpoint_mapping_effect_owner_for_test,
};
#[cfg(any(test, target_arch = "aarch64"))]
use types::MappingLeaseTransientOutputOwnerV1;
#[cfg(target_arch = "x86_64")]
pub(crate) use types::PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1;
pub use types::{
    AddressSpaceIdentity, MappingLeaseBindOutcome, MappingLeaseKernelError,
    MappingLeasePageObservation,
};
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) use types::{
    MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1, MappingLeaseExactOutputPageV1,
};
pub(crate) use types::{
    ProtectedEndpointMappingLeaseReceiptV1, ProtectedEndpointMappingLeaseSpecV1,
};

pub(crate) fn protected_endpoint_mapping_pair_receipts_resident_exact_v1(
    receipts: [ProtectedEndpointMappingLeaseReceiptV1; 2],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    endpoint_generation: u64,
) -> bool {
    registry::protected_endpoint_mapping_pair_receipts_resident_exact_v1(
        receipts,
        identities,
        endpoint_generation,
    )
}
#[cfg(test)]
pub(crate) use types::{
    PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1, ProtectedEndpointMappingLeaseErrorV1,
};

pub const MAPPING_LEASE_MAX_ADDRESS_SPACES: usize = 128;
pub const MAPPING_LEASE_MAX_ADDRESS_SPACE_MEMBERS: usize = 4096;
pub const MAPPING_LEASE_MAX_LIVE_LEASES: usize = 32;

static MAPPING_LEASE_LIFECYCLE: SharedMutex<()> = SharedMutex::new(());
static MAPPING_LEASE_REGISTRY: SharedMutex<MappingLeaseRegistry> =
    SharedMutex::new(MappingLeaseRegistry::new());
static EXECUTION_ADDRESS_IDENTITIES: ExecutionAddressIdentityMirrorV1<{ crate::proc::MAX_ENVS }> =
    ExecutionAddressIdentityMirrorV1::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnpublishedMappingAttachVisibilityBindingV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    cap_table_owner_generation: u64,
    address_space_incarnation: u64,
}

struct UnpublishedMappingAttachVisibilityGatesV1<const SLOTS: usize> {
    full_pids: [AtomicU32; SLOTS],
    roots: [AtomicU64; SLOTS],
    root_generations: [AtomicU64; SLOTS],
    cap_table_owner_generations: [AtomicU64; SLOTS],
    address_space_incarnations: [AtomicU64; SLOTS],
}

impl<const SLOTS: usize> UnpublishedMappingAttachVisibilityGatesV1<SLOTS> {
    const fn new() -> Self {
        Self {
            full_pids: [const { AtomicU32::new(0) }; SLOTS],
            roots: [const { AtomicU64::new(0) }; SLOTS],
            root_generations: [const { AtomicU64::new(0) }; SLOTS],
            cap_table_owner_generations: [const { AtomicU64::new(0) }; SLOTS],
            address_space_incarnations: [const { AtomicU64::new(0) }; SLOTS],
        }
    }

    fn observe(
        &self,
        full_pid: u32,
    ) -> Result<Option<UnpublishedMappingAttachVisibilityBindingV1>, ()> {
        let index = crate::proc::pid_index(full_pid);
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) || index >= SLOTS {
            return Err(());
        }
        let before = self.full_pids[index].load(Ordering::Acquire);
        let root = self.roots[index].load(Ordering::Acquire);
        let root_generation = self.root_generations[index].load(Ordering::Acquire);
        let cap_table_owner_generation =
            self.cap_table_owner_generations[index].load(Ordering::Acquire);
        let address_space_incarnation =
            self.address_space_incarnations[index].load(Ordering::Acquire);
        let after = self.full_pids[index].load(Ordering::Acquire);
        if before != after {
            return Err(());
        }
        if before == 0 {
            return if root == 0
                && root_generation == 0
                && cap_table_owner_generation == 0
                && address_space_incarnation == 0
            {
                Ok(None)
            } else {
                Err(())
            };
        }
        if before != full_pid
            || root == 0
            || root_generation == 0
            || cap_table_owner_generation != u64::from(full_pid)
            || address_space_incarnation == 0
        {
            return Err(());
        }
        Ok(Some(UnpublishedMappingAttachVisibilityBindingV1 {
            full_pid,
            root,
            root_generation,
            cap_table_owner_generation,
            address_space_incarnation,
        }))
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact hidden attach visibility; the Phase 6 lifecycle origin is not connected"
        )
    )]
    fn publish_hidden_exact(&self, binding: UnpublishedMappingAttachVisibilityBindingV1) -> bool {
        let index = crate::proc::pid_index(binding.full_pid);
        if !abi::proc::exact_pid_identity_is_valid_v1(binding.full_pid)
            || index >= SLOTS
            || binding.root == 0
            || binding.root_generation == 0
            || binding.cap_table_owner_generation != u64::from(binding.full_pid)
            || binding.address_space_incarnation == 0
            || self.observe(binding.full_pid) != Ok(None)
        {
            return false;
        }
        self.roots[index].store(binding.root, Ordering::Relaxed);
        self.root_generations[index].store(binding.root_generation, Ordering::Relaxed);
        self.cap_table_owner_generations[index]
            .store(binding.cap_table_owner_generation, Ordering::Relaxed);
        self.address_space_incarnations[index]
            .store(binding.address_space_incarnation, Ordering::Relaxed);
        self.full_pids[index].store(binding.full_pid, Ordering::Release);
        self.observe(binding.full_pid) == Ok(Some(binding))
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn publish_hidden_pair_exact(
        &self,
        bindings: [UnpublishedMappingAttachVisibilityBindingV1; 2],
    ) -> bool {
        let [first, second] = bindings;
        if first.full_pid == second.full_pid
            || crate::proc::pid_index(first.full_pid) == crate::proc::pid_index(second.full_pid)
            || bindings.iter().any(|binding| {
                let index = crate::proc::pid_index(binding.full_pid);
                !abi::proc::exact_pid_identity_is_valid_v1(binding.full_pid)
                    || index >= SLOTS
                    || binding.root == 0
                    || binding.root_generation == 0
                    || binding.cap_table_owner_generation != u64::from(binding.full_pid)
                    || binding.address_space_incarnation == 0
                    || self.observe(binding.full_pid) != Ok(None)
            })
        {
            return false;
        }
        self.publish_hidden_exact(first)
            && self.publish_hidden_exact(second)
            && self.observe(first.full_pid) == Ok(Some(first))
            && self.observe(second.full_pid) == Ok(Some(second))
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact hidden attach rollback; the Phase 6 lifecycle origin is not connected"
        )
    )]
    fn clear_exact(&self, binding: UnpublishedMappingAttachVisibilityBindingV1) -> bool {
        let index = crate::proc::pid_index(binding.full_pid);
        if index >= SLOTS || self.observe(binding.full_pid) != Ok(Some(binding)) {
            return false;
        }
        self.full_pids[index].store(0, Ordering::Release);
        self.address_space_incarnations[index].store(0, Ordering::Relaxed);
        self.cap_table_owner_generations[index].store(0, Ordering::Relaxed);
        self.root_generations[index].store(0, Ordering::Relaxed);
        self.roots[index].store(0, Ordering::Release);
        self.observe(binding.full_pid) == Ok(None)
    }
}

static UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1: UnpublishedMappingAttachVisibilityGatesV1<
    { crate::proc::MAX_ENVS },
> = UnpublishedMappingAttachVisibilityGatesV1::new();

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains the exact visibility binding adapter; the Phase 6 lifecycle origin is not connected"
    )
)]
fn unpublished_mapping_attach_visibility_binding(
    binding: registry::MappingLeaseUnpublishedPidAttachBindingV1,
) -> UnpublishedMappingAttachVisibilityBindingV1 {
    UnpublishedMappingAttachVisibilityBindingV1 {
        full_pid: binding.full_pid,
        root: binding.generation_root,
        root_generation: binding.root_generation,
        cap_table_owner_generation: binding.cap_table_owner_generation,
        address_space_incarnation: binding.address_space_incarnation,
    }
}

fn unpublished_mapping_attach_visibility_allows(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
) -> bool {
    match UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(full_pid) {
        Ok(None) => true,
        Ok(Some(binding)) => {
            binding.root == root
                && binding.address_space_incarnation
                    == address_space_incarnation
                && crate::proc::unpublished_generation::
                    published_execution_generation_admission_for_pid_exact(
                        full_pid,
                    )
                    .is_some_and(|admission| {
                        let identity = admission.identity();
                        identity.full_pid() == binding.full_pid
                            && identity.root() == binding.root
                            && identity.root_generation()
                                == binding.root_generation
                            && identity.cap_table_owner_generation()
                                == binding.cap_table_owner_generation
                    })
        }
        Err(()) => false,
    }
}

pub(crate) type ExecutionAddressIdentityWriterV1 =
    crate::memory::execution_address_identity_core::ExecutionAddressIdentityWriteGuardV1<
        'static,
        { crate::proc::MAX_ENVS },
    >;

fn claim_empty_execution_address_identity_writer(
    pid: u32,
) -> Result<ExecutionAddressIdentityWriterV1, MappingLeaseKernelError> {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= crate::proc::MAX_ENVS {
        return Err(MappingLeaseKernelError::Invalid);
    }
    EXECUTION_ADDRESS_IDENTITIES
        .claim_write_empty(index)
        .ok_or(MappingLeaseKernelError::Busy)
}

fn claim_exact_execution_address_identity_writer(
    pid: u32,
    root: u64,
    incarnation: u64,
) -> Result<ExecutionAddressIdentityWriterV1, MappingLeaseKernelError> {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= crate::proc::MAX_ENVS || root == 0 || incarnation == 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    EXECUTION_ADDRESS_IDENTITIES
        .claim_write_exact(index, pid, root, incarnation)
        .ok_or(MappingLeaseKernelError::Busy)
}

fn publish_execution_address_identity(
    writer: &mut ExecutionAddressIdentityWriterV1,
    pid: u32,
    root: u64,
    incarnation: u64,
) {
    let index = crate::proc::pid_index(pid);
    assert!(
        pid != 0 && index < crate::proc::MAX_ENVS && root != 0 && incarnation != 0,
        "mapping lease execution identity must be complete"
    );
    assert!(
        writer.index() == index
            && (writer.is_bound_empty() || writer.is_bound_exact(pid, root, incarnation)),
        "mapping lease execution identity publication must match empty or exact authority"
    );
    assert!(
        EXECUTION_ADDRESS_IDENTITIES.publish_claimed(writer, pid, root, incarnation),
        "mapping lease execution identity publication must be in range"
    );
}

fn clear_execution_address_identity(writer: &mut ExecutionAddressIdentityWriterV1, pid: u32) {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= crate::proc::MAX_ENVS {
        return;
    }
    let Some((root, incarnation)) = EXECUTION_ADDRESS_IDENTITIES.observe_exact(index, pid) else {
        panic!("mapping lease execution identity clear must observe exact identity");
    };
    assert!(
        writer.index() == index && writer.is_bound_exact(pid, root, incarnation),
        "mapping lease execution identity clear must own exact authority"
    );
    #[cfg(target_arch = "aarch64")]
    crate::sched::retire_shared_clone_member(pid);
    assert!(
        EXECUTION_ADDRESS_IDENTITIES.clear_claimed(writer, pid),
        "mapping lease execution identity clear must match writer claim"
    );
}

/// Lock-free lifecycle identity mirror for EL0-return safe points.
///
/// Incarnation is published last and cleared first. Reading it twice prevents
/// a root from one lifetime being combined with another lifetime's identity.
pub fn execution_address_identity_for_pid(pid: u32) -> Option<(u64, u64)> {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= crate::proc::MAX_ENVS {
        return None;
    }
    let exact = EXECUTION_ADDRESS_IDENTITIES.observe_exact(index, pid)?;
    if !unpublished_mapping_attach_visibility_allows(pid, exact.0, exact.1) {
        return None;
    }
    (EXECUTION_ADDRESS_IDENTITIES.observe_exact(index, pid) == Some(exact)).then_some(exact)
}

pub struct AddressSpaceLifecycleGuard {
    _lifecycle: MutexGuard<'static, ()>,
}

/// A fresh initial-image attach prepared from the actual unpublished Proc
/// registration. The reserved incarnation may enter the final BootInfo, but
/// this owner does not insert registry membership or retain a lifecycle lock.
#[cfg(target_arch = "aarch64")]
#[must_use = "initial-image attach preparation must commit exactly or be dropped"]
pub(crate) struct PreparedInitialImageExportAttachV1 {
    planned_identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    address_identity: AddressSpaceIdentity,
    root_generation: u64,
    incarnation: u64,
    prepared: Option<registry::PreparedMappingLeaseAttachIdentityV1>,
    mapping: Option<registry::PreparedInitialImageExportMappingLeaseV1>,
    _not_sync: PhantomData<Cell<()>>,
}

#[cfg(target_arch = "aarch64")]
impl PreparedInitialImageExportAttachV1 {
    pub(crate) const fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub(crate) fn mapping_request(&self) -> Option<abi::mapping_lease::MappingLeaseBindRequestV1> {
        self.mapping.as_ref().map(|mapping| mapping.binding.request)
    }

    pub(crate) fn mapping_receipt(&self) -> Option<abi::mapping_lease::MappingLeaseReceiptV1> {
        self.mapping.as_ref().map(|mapping| mapping.binding.receipt)
    }

    pub(crate) fn attach_export_mappings(
        &mut self,
        mappings: &crate::arch::aarch64::paging::InitialImageExportMappingsOwnerV1,
        registration: &mut crate::proc::ProcInitialImageRegistrationReservationV1,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.mapping.is_some()
            || initial_image_export_attach_observation(registration)
                != Ok((
                    self.planned_identity,
                    self.address_identity,
                    self.root_generation,
                ))
            || !self.mapping_identity_matches(mappings.generation_identity())
            || !mappings.resident_with_unpublished_root_exact(
                registration
                    .unpublished_user_tables_mut()
                    .map_err(|_| MappingLeaseKernelError::Busy)?,
            )
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let _lifecycle = acquire_lifecycle_guard();
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        let prepared = self
            .prepared
            .as_mut()
            .ok_or(MappingLeaseKernelError::Busy)?;
        let mapping = registry.prepare_initial_image_export_mapping_lease(
            prepared,
            self.root_generation,
            self.planned_identity.address_revision,
            mappings.regions(),
        )?;
        self.mapping = Some(mapping);
        Ok(())
    }

    fn mapping_identity_matches(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        identity.full_pid() == self.planned_identity.pid
            && identity.root() == self.planned_identity.root
            && identity.root_generation() == self.root_generation
            && identity.cap_table_owner_generation() == u64::from(self.planned_identity.pid)
    }
}

#[cfg(target_arch = "aarch64")]
fn initial_image_export_attach_observation(
    registration: &mut crate::proc::ProcInitialImageRegistrationReservationV1,
) -> Result<
    (
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
        AddressSpaceIdentity,
        u64,
    ),
    MappingLeaseKernelError,
> {
    if !registration.initial_export_attach_claims_are_current() {
        return Err(MappingLeaseKernelError::Busy);
    }
    let pid = registration.pid();
    let planned_identity = registration
        .planned_address_identity()
        .ok_or(MappingLeaseKernelError::Busy)?;
    let tables_owner = registration
        .unpublished_user_tables_mut()
        .map_err(|_| MappingLeaseKernelError::Busy)?;
    let tables = tables_owner.tables();
    let root_generation = tables_owner
        .root_generation()
        .ok_or(MappingLeaseKernelError::Busy)?;
    let address_identity = AddressSpaceIdentity {
        root: tables.l0_phys,
        arch_context: AddressSpaceIdentity::aarch_context(
            tables.l2_low_phys,
            tables.l2_userhi_phys,
            tables.l2_userhi13_phys,
            tables.l2_private_phys,
        ),
    };
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || planned_identity.pid != pid
        || planned_identity.root != address_identity.root
        || planned_identity.address_revision == 0
        || !address_identity.is_complete()
        || address_identity.arch_context.iter().any(|root| *root == 0)
        || root_generation == 0
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok((planned_identity, address_identity, root_generation))
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_initial_image_export_attach(
    registration: &mut crate::proc::ProcInitialImageRegistrationReservationV1,
) -> Result<PreparedInitialImageExportAttachV1, MappingLeaseKernelError> {
    let (planned_identity, address_identity, root_generation) =
        initial_image_export_attach_observation(registration)?;
    let lifecycle = acquire_lifecycle_guard();
    if UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(planned_identity.pid) != Ok(None) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    let prepared = registry
        .prepare_initial_image_export_attach_identity(planned_identity.pid, address_identity)?;
    let incarnation = prepared
        .expected_incarnation()
        .ok_or(MappingLeaseKernelError::Busy)?;
    drop(registry);
    drop(lifecycle);
    Ok(PreparedInitialImageExportAttachV1 {
        planned_identity,
        address_identity,
        root_generation,
        incarnation,
        prepared: Some(prepared),
        mapping: None,
        _not_sync: PhantomData,
    })
}

/// Revalidate and consume the same preparation at the existing initial-image
/// publication point. Actual registration claims are inspected before taking
/// lifecycle exclusion: their CapTable locks must not invert retirement order.
/// Failure returns all prepared custody after releasing the local guards.
#[cfg(target_arch = "aarch64")]
pub(crate) fn commit_initial_image_export_attach_exact(
    mut owner: PreparedInitialImageExportAttachV1,
    registration: &mut crate::proc::ProcInitialImageRegistrationReservationV1,
    mappings: &crate::arch::aarch64::paging::InitialImageExportMappingsOwnerV1,
) -> Result<
    InitialImageExportMappingLeaseOwnerV1,
    (MappingLeaseKernelError, PreparedInitialImageExportAttachV1),
> {
    let expected = (
        owner.planned_identity,
        owner.address_identity,
        owner.root_generation,
    );
    if initial_image_export_attach_observation(registration) != Ok(expected)
        || !owner.mapping_identity_matches(mappings.generation_identity())
        || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(owner.planned_identity.pid)
            != Ok(None)
    {
        return Err((MappingLeaseKernelError::Busy, owner));
    }
    let lifecycle = acquire_lifecycle_guard();
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    let readback = (|| {
        let prepared = owner.prepared.as_ref()?;
        let mapping = owner.mapping.as_ref()?;
        if mapping.binding.regions != *mappings.regions()
            || !registry.initial_image_export_mapping_commit_is_current_exact(prepared, mapping)
        {
            return None;
        }
        let root = registration.unpublished_user_tables_mut().ok()?;
        let permit = InitialImageExportMappingMutationPermitV1 {
            registry: InitialImageExportRegistryGuardV1::Borrowed(&registry),
            _lifecycle: &lifecycle,
            binding: mapping.binding,
            authority: InitialImageExportMappingAuthorityV1::Prepared {
                owner: &owner,
                root,
            },
        };
        mappings
            .resident_with_unpublished_root_and_permit_exact(root, &permit)
            .then_some(())
    })();
    if readback.is_none() {
        drop(registry);
        return Err((MappingLeaseKernelError::Busy, owner));
    }
    let pid = owner.planned_identity.pid;
    let gate_registration = match crate::sched::prepare_execution_user_access_root_registration(
        owner.address_identity.root,
        owner.incarnation,
    ) {
        Ok(gate) => gate,
        Err(()) => {
            drop(registry);
            return Err((MappingLeaseKernelError::Busy, owner));
        }
    };
    let mut identity_writer = match claim_empty_execution_address_identity_writer(pid) {
        Ok(writer) => writer,
        Err(error) => {
            drop(registry);
            drop(gate_registration);
            return Err((error, owner));
        }
    };
    // All fallible checks, exact readback, mirror/gate writers, and Vec storage
    // precede the one same-lock identity + lease insertion below.
    let prepared = owner
        .prepared
        .take()
        .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
    let mapping = owner
        .mapping
        .take()
        .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
    let binding = registry.commit_initial_image_export_mapping_lease_infallible(prepared, mapping);
    publish_execution_address_identity(
        &mut identity_writer,
        pid,
        binding.identity.root,
        binding.receipt.address_space_incarnation,
    );
    gate_registration.commit_infallible();
    drop(registry);
    drop(lifecycle);
    Ok(InitialImageExportMappingLeaseOwnerV1 {
        binding: Some(binding),
        generation_identity: mappings.generation_identity(),
        _not_sync: PhantomData,
    })
}

#[cfg(target_arch = "aarch64")]
#[must_use = "the initial-export main lease must remain owned until exact mapping retirement"]
pub(crate) struct InitialImageExportMappingLeaseOwnerV1 {
    binding: Option<registry::InitialImageExportMappingLeaseBindingV1>,
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    _not_sync: PhantomData<Cell<()>>,
}

#[cfg(target_arch = "aarch64")]
enum InitialImageExportRegistryGuardV1<'a> {
    Held(MutexGuard<'static, MappingLeaseRegistry>),
    Borrowed(&'a MappingLeaseRegistry),
}

#[cfg(target_arch = "aarch64")]
impl InitialImageExportRegistryGuardV1<'_> {
    fn registry(&self) -> &MappingLeaseRegistry {
        match self {
            Self::Held(guard) => guard,
            Self::Borrowed(registry) => registry,
        }
    }
}

#[cfg(target_arch = "aarch64")]
enum InitialImageExportMappingAuthorityV1<'a> {
    Prepared {
        owner: &'a PreparedInitialImageExportAttachV1,
        root: &'a crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    },
    Publication {
        owner: &'a InitialImageExportMappingLeaseOwnerV1,
        closure:
            &'a crate::protected_endpoint::initial_export::InitialImageExportPublicationPermitV1<
                'a,
            >,
    },
    Retirement {
        owner: &'a InitialImageExportMappingLeaseOwnerV1,
        closure:
            &'a crate::protected_endpoint::initial_export::InitialImageExportRetirementPermitV1<'a>,
    },
}

/// A borrow of real closure/root custody plus the exact main-registry lease.
/// A Proc pin or a copied lease receipt alone cannot construct this authority.
#[cfg(target_arch = "aarch64")]
pub(crate) struct InitialImageExportMappingMutationPermitV1<'a> {
    registry: InitialImageExportRegistryGuardV1<'a>,
    _lifecycle: &'a AddressSpaceLifecycleGuard,
    binding: registry::InitialImageExportMappingLeaseBindingV1,
    authority: InitialImageExportMappingAuthorityV1<'a>,
}

#[cfg(target_arch = "aarch64")]
fn initial_image_export_closure_identity_matches(
    binding: registry::InitialImageExportMappingLeaseBindingV1,
    generation: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    receipt: abi::mapping_lease::MappingLeaseReceiptV1,
) -> bool {
    generation.full_pid() == binding.pid
        && generation.root() == binding.identity.root
        && generation.root_generation() == binding.root_generation
        && generation.cap_table_owner_generation() == u64::from(binding.pid)
        && address.pid == binding.pid
        && address.root == binding.identity.root
        && address.address_revision == binding.address_revision
        && receipt == binding.receipt
}

#[cfg(target_arch = "aarch64")]
impl MappingMutationAuthority for InitialImageExportMappingMutationPermitV1<'_> {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        let registry = self.registry.registry();
        match &self.authority {
            InitialImageExportMappingAuthorityV1::Prepared {
                owner,
                root: root_owner,
            } => {
                let tables = root_owner.tables();
                let Some(end) = start.checked_add(len) else {
                    return false;
                };
                root == self.binding.identity.root
                    && len != 0
                    && root_owner.root_generation() == Some(owner.root_generation)
                    && tables.l0_phys == owner.address_identity.root
                    && AddressSpaceIdentity::aarch_context(
                        tables.l2_low_phys,
                        tables.l2_userhi_phys,
                        tables.l2_userhi13_phys,
                        tables.l2_private_phys,
                    ) == owner.address_identity.arch_context
                    && owner
                        .prepared
                        .as_ref()
                        .zip(owner.mapping.as_ref())
                        .is_some_and(|(prepared, mapping)| {
                            mapping.binding == self.binding
                                && registry.initial_image_export_mapping_commit_is_current_exact(
                                    prepared, mapping,
                                )
                        })
                    && self.binding.regions.iter().any(|region| {
                        region.start_va <= start
                            && region
                                .start_va
                                .checked_add(region.byte_len)
                                .is_some_and(|limit| end <= limit)
                    })
            }
            InitialImageExportMappingAuthorityV1::Publication { owner, closure } => {
                owner.binding == Some(self.binding)
                    && owner.generation_identity == closure.generation_identity()
                    && closure.closure_is_current_exact()
                    && initial_image_export_closure_identity_matches(
                        self.binding,
                        closure.generation_identity(),
                        closure.address_identity(),
                        closure.mapping_receipt(),
                    )
                    && registry.initial_image_export_virtual_mutation_allowed_exact(
                        self.binding,
                        root,
                        start,
                        len,
                    )
            }
            InitialImageExportMappingAuthorityV1::Retirement { owner, closure } => {
                owner.binding == Some(self.binding)
                    && owner.generation_identity == closure.generation_identity()
                    && closure.closure_is_current_exact()
                    && initial_image_export_closure_identity_matches(
                        self.binding,
                        closure.generation_identity(),
                        closure.address_identity(),
                        closure.mapping_receipt(),
                    )
                    && registry.initial_image_export_retirement_ready_exact(self.binding)
                    && registry.initial_image_export_virtual_mutation_allowed_exact(
                        self.binding,
                        root,
                        start,
                        len,
                    )
            }
        }
    }

    fn permits_physical_reclaim(&self, _physical_start: u64, _byte_len: u64) -> bool {
        false
    }
}

#[cfg(target_arch = "aarch64")]
impl InitialImageExportMappingLeaseOwnerV1 {
    pub(crate) fn publication_permit<'a>(
        &'a self,
        lifecycle: &'a AddressSpaceLifecycleGuard,
        closure: &'a crate::protected_endpoint::initial_export::InitialImageExportPublicationPermitV1<'a>,
    ) -> Result<InitialImageExportMappingMutationPermitV1<'a>, MappingLeaseKernelError> {
        let binding = self.binding.ok_or(MappingLeaseKernelError::Busy)?;
        let registry = MAPPING_LEASE_REGISTRY.lock();
        if self.generation_identity != closure.generation_identity()
            || !closure.closure_is_current_exact()
            || !initial_image_export_closure_identity_matches(
                binding,
                closure.generation_identity(),
                closure.address_identity(),
                closure.mapping_receipt(),
            )
            || !registry.initial_image_export_lease_is_resident_exact(binding)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(InitialImageExportMappingMutationPermitV1 {
            registry: InitialImageExportRegistryGuardV1::Held(registry),
            _lifecycle: lifecycle,
            binding,
            authority: InitialImageExportMappingAuthorityV1::Publication {
                owner: self,
                closure,
            },
        })
    }

    pub(crate) fn retirement_permit<'a>(
        &'a self,
        lifecycle: &'a AddressSpaceLifecycleGuard,
        closure: &'a crate::protected_endpoint::initial_export::InitialImageExportRetirementPermitV1<'a>,
    ) -> Result<InitialImageExportMappingMutationPermitV1<'a>, MappingLeaseKernelError> {
        let binding = self.binding.ok_or(MappingLeaseKernelError::Busy)?;
        let registry = MAPPING_LEASE_REGISTRY.lock();
        if self.generation_identity != closure.generation_identity()
            || !closure.closure_is_current_exact()
            || !initial_image_export_closure_identity_matches(
                binding,
                closure.generation_identity(),
                closure.address_identity(),
                closure.mapping_receipt(),
            )
            || !registry.initial_image_export_retirement_ready_exact(binding)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(InitialImageExportMappingMutationPermitV1 {
            registry: InitialImageExportRegistryGuardV1::Held(registry),
            _lifecycle: lifecycle,
            binding,
            authority: InitialImageExportMappingAuthorityV1::Retirement {
                owner: self,
                closure,
            },
        })
    }

    pub(crate) fn prepare_teardown(
        &self,
        _lifecycle: &AddressSpaceLifecycleGuard,
        closure: &crate::protected_endpoint::initial_export::InitialImageExportRetirementPermitV1<
            '_,
        >,
    ) -> Result<PreparedInitialImageExportTeardownV1, MappingLeaseKernelError> {
        let binding = self.binding.ok_or(MappingLeaseKernelError::Busy)?;
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        if self.generation_identity != closure.generation_identity()
            || !closure.closure_is_current_exact()
            || !initial_image_export_closure_identity_matches(
                binding,
                closure.generation_identity(),
                closure.address_identity(),
                closure.mapping_receipt(),
            )
            || !registry.initial_image_export_retirement_ready_exact(binding)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let identity_writer = claim_exact_execution_address_identity_writer(
            binding.pid,
            binding.identity.root,
            binding.receipt.address_space_incarnation,
        )?;
        registry.prepare_initial_image_export_teardown_storage(binding)?;
        Ok(PreparedInitialImageExportTeardownV1 {
            binding,
            identity_writer,
        })
    }

    pub(crate) fn finish_retirement(
        &mut self,
        _lifecycle: &AddressSpaceLifecycleGuard,
        closure: &crate::protected_endpoint::initial_export::InitialImageExportRetirementPermitV1<
            '_,
        >,
        mappings: &crate::arch::aarch64::paging::InitialImageExportMappingsOwnerV1,
        terminal: crate::arch::aarch64::paging::UnpublishedMappingsTerminalReceiptV1,
    ) -> Result<(), MappingLeaseKernelError> {
        let binding = self.binding.ok_or(MappingLeaseKernelError::Busy)?;
        if !closure.closure_is_current_exact()
            || self.generation_identity != closure.generation_identity()
            || mappings.generation_identity() != self.generation_identity
            || *mappings.regions() != binding.regions
            || !mappings.terminal_receipt_is_exact(terminal)
            || terminal.mapping_count() != binding.receipt.page_count
            || !initial_image_export_closure_identity_matches(
                binding,
                closure.generation_identity(),
                closure.address_identity(),
                closure.mapping_receipt(),
            )
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        if !closure.closure_is_current_exact()
            || !registry.remove_initial_image_export_lease_after_terminal_exact(binding)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        self.binding = None;
        Ok(())
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for InitialImageExportMappingLeaseOwnerV1 {
    fn drop(&mut self) {
        if self.binding.is_some() {
            mapping_lease_terminal_fail_stop();
        }
    }
}

/// The existing MappingLease mirror writer and preallocated empty retirement
/// slot are obtained before unmapping. Dropping this pre-effect owner merely
/// releases the writer; no identity or registry membership has changed.
#[cfg(target_arch = "aarch64")]
#[must_use = "prepared export teardown must survive unmap through exact detach"]
pub(crate) struct PreparedInitialImageExportTeardownV1 {
    binding: registry::InitialImageExportMappingLeaseBindingV1,
    identity_writer: ExecutionAddressIdentityWriterV1,
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn begin_initial_image_export_teardown<'a>(
    lifecycle: &'a AddressSpaceLifecycleGuard,
    mut prepared: PreparedInitialImageExportTeardownV1,
) -> Result<
    AddressSpaceTeardownGuard<'a>,
    (
        MappingLeaseKernelError,
        PreparedInitialImageExportTeardownV1,
    ),
> {
    let binding = prepared.binding;
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    if !prepared.identity_writer.is_bound_exact(
        binding.pid,
        binding.identity.root,
        binding.receipt.address_space_incarnation,
    ) {
        drop(registry);
        return Err((MappingLeaseKernelError::Busy, prepared));
    }
    if let Err(error) = registry.detach_initial_image_export_teardown_exact(binding) {
        drop(registry);
        return Err((error, prepared));
    }
    clear_execution_address_identity(&mut prepared.identity_writer, binding.pid);
    Ok(AddressSpaceTeardownGuard {
        _lifecycle: lifecycle,
        registry,
        root: binding.identity.root,
        exclusive: true,
    })
}

/// Allocation-complete, mutation-zero preparation for the MappingLease half
/// of one exact unpublished execution generation. Only a fresh registry
/// identity can enter this type; legacy Noop/Join results are rejected by the
/// registry before the mirror writer is retained.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains prepared unpublished MappingLease custody; the Phase 6 lifecycle origin is not connected"
    )
)]
#[must_use = "prepared unpublished MappingLease custody must commit hidden or roll back"]
pub(crate) struct PreparedUnpublishedPidAttachV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    address_identity: AddressSpaceIdentity,
    prepared: Option<registry::PreparedMappingLeaseUnpublishedPidAttachV1>,
    identity_writer: Option<ExecutionAddressIdentityWriterV1>,
    _not_sync: PhantomData<Cell<()>>,
}

/// Non-decomposable allocation-complete custody for the two MappingLease
/// identities of the AArch64 initial-generation pair.
#[must_use = "prepared unpublished MappingLease pair must commit hidden or roll back"]
#[cfg(any(test, target_arch = "aarch64"))]
struct PreparedUnpublishedPidAttachPairV1 {
    generation_identities:
        [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    address_identities: [AddressSpaceIdentity; 2],
    prepared: Option<registry::PreparedMappingLeaseUnpublishedPidAttachPairV1>,
    identity_writers: [Option<ExecutionAddressIdentityWriterV1>; 2],
    _not_sync: PhantomData<Cell<()>>,
}

/// One continuous lifecycle exclusion paired with the exact allocation-
/// complete unpublished attach preparation created under that exclusion.
///
/// Field order is intentional: rollback drops the prepared registry/mirror
/// custody before releasing the global lifecycle guard.  The owner is the
/// only production origin for a prepared-pair read witness, preventing a
/// caller from combining an unrelated guard and preparation.
#[must_use = "retained lifecycle preparation must commit hidden or roll back"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RetainedLifecyclePreparedUnpublishedPidAttachPairV1 {
    prepared: PreparedUnpublishedPidAttachPairV1,
    lifecycle: AddressSpaceLifecycleGuard,
    _not_sync: PhantomData<Cell<()>>,
}

/// Borrow-scoped, read-only proof that the exact unpublished pair remains in
/// its allocation-complete prepared state while the caller retains the one
/// lifecycle guard.  This is the pre-hidden counterpart of
/// [`HiddenUnpublishedPidAttachPairReadWitnessV1`]: it can inventory already
/// installed architecture mappings, but it cannot commit the pair or mutate
/// any MappingLease state.
#[must_use = "the prepared pair read witness must be consumed inside its owner borrow"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct PreparedUnpublishedPidAttachPairReadWitnessV1<'owners> {
    _lifecycle: &'owners AddressSpaceLifecycleGuard,
    prepared: &'owners PreparedUnpublishedPidAttachPairV1,
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    _not_sync: PhantomData<Cell<()>>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains hidden attach owner phases; the Phase 6 lifecycle origin is not connected"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnpublishedPidAttachOwnerPhaseV1 {
    Hidden,
    VisibleRetained,
    PoisonRetained,
}

/// Exact hidden registry + identity-mirror custody retained through the one
/// common selector CAS. The mirror writer prevents an ordinary lifecycle
/// path from clearing or republishing the same PID before the outcome is
/// known.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains hidden unpublished MappingLease custody; the Phase 6 lifecycle origin is not connected"
    )
)]
#[must_use = "hidden unpublished MappingLease custody must publish, roll back, or remain poison-retained"]
pub(crate) struct HiddenUnpublishedPidAttachOwnerV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    pair_peer_identity:
        Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1>,
    address_identity: AddressSpaceIdentity,
    binding: registry::MappingLeaseUnpublishedPidAttachBindingV1,
    identity_writer: Option<ExecutionAddressIdentityWriterV1>,
    phase: UnpublishedPidAttachOwnerPhaseV1,
    terminal: bool,
    _not_sync: PhantomData<Cell<()>>,
}

/// Borrow-scoped, read-only proof that the exact unpublished pair remains in
/// its selector-hidden MappingLease residency. This witness deliberately does
/// not implement [`MappingMutationAuthority`]: it can inventory already
/// installed architecture state, but cannot authorize descriptor mutation or
/// physical reclaim.
#[must_use = "the hidden pair read witness must be consumed inside its owner borrow"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct HiddenUnpublishedPidAttachPairReadWitnessV1<'owners> {
    _lifecycle: &'owners AddressSpaceLifecycleGuard,
    owners: [&'owners HiddenUnpublishedPidAttachOwnerV1; 2],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    _not_sync: PhantomData<Cell<()>>,
}

/// Armed runtime custody for one MappingLease identity whose retained writer
/// was released only after the common selector made it visible. The binding
/// remains linear until a selector-closed common retirement permit moves it
/// through the exact MappingLease terminal path.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains published MappingLease custody; the Phase 6 lifecycle origin is not connected"
    )
)]
#[must_use = "published MappingLease custody must remain in the runtime aggregate until exact retirement"]
pub(crate) struct PublishedUnpublishedPidAttachV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    address_identity: AddressSpaceIdentity,
    binding: registry::MappingLeaseUnpublishedPidAttachBindingV1,
    address_space_incarnation: u64,
    armed: bool,
    _not_sync: PhantomData<Cell<()>>,
}

/// Short commit-local custody, never held across a broker wait or EL0 return.
/// The caller retains the real new tables and old member exclusion through
/// installation. This owner keeps the actual Registry/mirror writers until
/// after the successor resident has been installed, including after commit.
#[must_use = "image mapping replacement must commit or return its old owner"]
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) struct PreparedImageMappingReplacementV1 {
    old_owner: Option<PublishedUnpublishedPidAttachV1>,
    new_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    new_address: AddressSpaceIdentity,
    prepared: Option<registry::PreparedMappingLeaseImageReplacementV1>,
    registry: Option<MutexGuard<'static, MappingLeaseRegistry>>,
    writer: Option<ExecutionAddressIdentityWriterV1>,
    committed: bool,
    retired_mutation_borrowed: Cell<bool>,
    _not_sync: PhantomData<Cell<()>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Only the old image's MappingLease state. The new Published owner and its
/// active registry binding are separate and may never enter generic PID
/// terminal teardown through this type.
#[must_use = "retired mapping custody must retain the old root until memory terminal"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RetiredImageMappingCustodyV1 {
    old_owner: Option<PublishedUnpublishedPidAttachV1>,
    state: Option<registry::RetiredMappingLeaseImageStateV1>,
    new_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    finished: bool,
    _not_sync: PhantomData<Cell<()>>,
}

#[cfg(kagiroi_linux_personality_active)]
enum ImageMappingOldStateBorrowV1<'owner> {
    Prepared(&'owner registry::PreparedMappingLeaseImageReplacementV1),
    Retired(&'owner registry::RetiredMappingLeaseImageStateV1),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Borrow-only old-root authority, tied to the real quiesced user-access
/// writer and held registry. It never authorizes the successor's descriptors.
#[cfg(target_arch = "aarch64")]
struct ImageMappingOldMutationAuthorityV1<'owner> {
    registry: &'owner MappingLeaseRegistry,
    state: ImageMappingOldStateBorrowV1<'owner>,
    old: registry::MappingLeaseUnpublishedPidAttachBindingV1,
    exclusive: &'owner crate::sched::PreparedExecutionUserAccessExclusiveV1,
    old_address_revision: u64,
}

#[cfg(kagiroi_linux_personality_active)]
impl ImageMappingOldMutationAuthorityV1<'_> {
    fn exclusive_is_exact(&self) -> bool {
        self.old_address_revision != 0
            && self.exclusive.matches_exact(
                self.old.full_pid,
                self.old.generation_root,
                self.old.address_space_incarnation,
                self.old_address_revision,
            )
    }

    fn state_is_exact(&self) -> bool {
        match self.state {
            ImageMappingOldStateBorrowV1::Prepared(prepared) => self
                .registry
                .prepared_image_mapping_old_matches_exact(prepared),
            ImageMappingOldStateBorrowV1::Retired(retired) => self
                .registry
                .retired_image_mapping_old_matches_exact(retired),
        }
    }
}

#[cfg(kagiroi_linux_personality_active)]
impl MappingMutationAuthority for ImageMappingOldMutationAuthorityV1<'_> {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        self.exclusive_is_exact()
            && match self.state {
                ImageMappingOldStateBorrowV1::Prepared(prepared) => self
                    .registry
                    .prepared_image_mapping_old_mutation_allowed_exact(prepared, root, start, len),
                ImageMappingOldStateBorrowV1::Retired(retired) => self
                    .registry
                    .retired_image_mapping_old_mutation_allowed_exact(retired, root, start, len),
            }
    }

    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        self.exclusive_is_exact()
            && self.state_is_exact()
            && self
                .registry
                .physical_reclaim_allowed(physical_start, byte_len)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedImageMappingReplacementV1 {
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.new_identity
    }

    pub(crate) fn address_space_incarnation(&self) -> u64 {
        self.prepared
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop())
            .new_binding()
            .address_space_incarnation
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn with_old_image_mutation_authority<T>(
        &self,
        exclusive: &crate::sched::PreparedExecutionUserAccessExclusiveV1,
        old_address_revision: u64,
        callback: impl FnOnce(&dyn MappingMutationAuthority) -> T,
    ) -> Result<T, MappingLeaseKernelError> {
        if self.committed {
            return Err(MappingLeaseKernelError::PermissionDenied);
        }
        let old = self
            .old_owner
            .as_ref()
            .ok_or(MappingLeaseKernelError::PermissionDenied)?;
        let registry = self
            .registry
            .as_ref()
            .ok_or(MappingLeaseKernelError::PermissionDenied)?;
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(MappingLeaseKernelError::PermissionDenied)?;
        if !old.armed
            || old_address_revision == 0
            || !exclusive.matches_exact(
                old.binding.full_pid,
                old.binding.generation_root,
                old.binding.address_space_incarnation,
                old_address_revision,
            )
            || !registry.prepared_image_mapping_old_matches_exact(prepared)
        {
            return Err(MappingLeaseKernelError::PermissionDenied);
        }
        let permit = ImageMappingOldMutationAuthorityV1 {
            registry,
            state: ImageMappingOldStateBorrowV1::Prepared(prepared),
            old: old.binding,
            exclusive,
            old_address_revision,
        };
        Ok(callback(&permit))
    }

    /// Reuse the already-held Registry after CAS: acquiring it under the old
    /// mapping-resource dependency writer would reverse the canonical order.
    /// This borrow is one-shot so the old authority cannot be used again after
    /// descriptor detach/TLBI and the caller's typed allocator return.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn with_retired_old_image_mutation_authority_infallible<T>(
        &self,
        old_image: &RetiredImageMappingCustodyV1,
        retired: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
        exclusive: &crate::sched::PreparedExecutionUserAccessExclusiveV1,
        old_address_revision: u64,
        callback: impl FnOnce(&dyn MappingMutationAuthority) -> T,
    ) -> T {
        let old = old_image
            .old_owner
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let state = old_image
            .state
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let prepared = self
            .prepared
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let registry = self
            .registry
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let new = prepared.new_binding();
        if !self.committed
            || self.old_owner.is_some()
            || old_image.finished
            || !old.armed
            || old_image.new_identity != self.new_identity
            || state.new_binding() != new
            || state.old_binding() != old.binding
            || old_address_revision == 0
            || !retired.validates_old_tuple(old.generation_identity)
            || retired.successor().identity() != self.new_identity
            || !exclusive.matches_exact(
                old.binding.full_pid,
                old.binding.generation_root,
                old.binding.address_space_incarnation,
                old_address_revision,
            )
            || !registry.retired_image_mapping_old_matches_exact(state)
            || !self.writer.as_ref().is_some_and(|writer| {
                writer.is_bound_exact(
                    new.full_pid,
                    new.generation_root,
                    new.address_space_incarnation,
                )
            })
            || self.retired_mutation_borrowed.replace(true)
        {
            mapping_lease_terminal_fail_stop();
        }
        let permit = ImageMappingOldMutationAuthorityV1 {
            registry,
            state: ImageMappingOldStateBorrowV1::Retired(state),
            old: old.binding,
            exclusive,
            old_address_revision,
        };
        callback(&permit)
    }

    /// Finish the retired old image under the Registry retained since
    /// preparation, then release it through the ordinary Drop checks. The
    /// image frontier still holds its CapTable/context domain writers here;
    /// re-locking the Registry would acquire MappingLease after CAP_TABLES and
    /// reverse `MappingLease -> execution-address/page-table pin -> RES pins ->
    /// CAP_TABLES` against user-copy custody that then captures capabilities.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn finish_retired_old_image_and_release(
        mut self,
        old_image: RetiredImageMappingCustodyV1,
        retired: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
        memory_terminal: &crate::memory::proc_mem::AarchRetiredImageMemoryTerminalV1,
    ) -> Result<(), (MappingLeaseKernelError, RetiredImageMappingCustodyV1)> {
        if !self.committed
            || self.old_owner.is_some()
            || old_image.new_identity != self.new_identity
        {
            return Err((MappingLeaseKernelError::PermissionDenied, old_image));
        }
        let Some(registry) = self.registry.as_mut() else {
            return Err((MappingLeaseKernelError::PermissionDenied, old_image));
        };
        let finished = old_image.finish_under_retained_registry(registry, retired, memory_terminal);
        drop(self);
        finished
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        if self.committed {
            mapping_lease_terminal_fail_stop();
        }
        let old = self
            .old_owner
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let prepared = self
            .prepared
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let registry = self
            .registry
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let writer = self
            .writer
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if prepared.is_materialized()
            || !writer.is_bound_exact(
                old.binding.full_pid,
                old.binding.generation_root,
                old.binding.address_space_incarnation,
            )
            || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(old.binding.full_pid)
                != Ok(Some(unpublished_mapping_attach_visibility_binding(
                    old.binding,
                )))
        {
            mapping_lease_terminal_fail_stop();
        }
        registry.materialize_image_mapping_replacement_infallible(prepared);
        let new = prepared.new_binding();
        // Install the hidden new gate before publishing the new mirror. A
        // gate=None window may expose only the still-valid old mirror.
        if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
            .clear_exact(unpublished_mapping_attach_visibility_binding(old.binding))
            || !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
                .publish_hidden_exact(unpublished_mapping_attach_visibility_binding(new))
        {
            mapping_lease_terminal_fail_stop();
        }
        clear_execution_address_identity(writer, old.binding.full_pid);
        publish_execution_address_identity(
            writer,
            new.full_pid,
            new.generation_root,
            new.address_space_incarnation,
        );
    }

    /// The selector has already changed. Only owner-local moves are allowed
    /// here; Registry/mirror checks and writer release happen in later Drop.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> (
        PublishedUnpublishedPidAttachV1,
        RetiredImageMappingCustodyV1,
    ) {
        if self.committed
            || !self
                .prepared
                .as_ref()
                .is_some_and(|prepared| prepared.is_materialized())
        {
            mapping_lease_terminal_fail_stop();
        }
        let old_owner = self
            .old_owner
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let prepared = self
            .prepared
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let new_binding = prepared.new_binding();
        let state = prepared.commit_owner_after_selector_infallible();
        let new_owner = PublishedUnpublishedPidAttachV1 {
            generation_identity: self.new_identity,
            address_identity: self.new_address,
            binding: new_binding,
            address_space_incarnation: new_binding.address_space_incarnation,
            armed: true,
            _not_sync: PhantomData,
        };
        let retired = RetiredImageMappingCustodyV1 {
            old_owner: Some(old_owner),
            state: Some(state),
            new_identity: self.new_identity,
            finished: false,
            _not_sync: PhantomData,
        };
        self.committed = true;
        (new_owner, retired)
    }

    pub(crate) fn rollback_before_selector(mut self) -> PublishedUnpublishedPidAttachV1 {
        if self.committed {
            mapping_lease_terminal_fail_stop();
        }
        let old = self
            .old_owner
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let prepared = self
            .prepared
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let registry = self
            .registry
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let writer = self
            .writer
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if prepared.is_materialized() {
            let new = prepared.new_binding();
            if !writer.is_bound_exact(
                new.full_pid,
                new.generation_root,
                new.address_space_incarnation,
            ) || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(new.full_pid)
                != Ok(Some(unpublished_mapping_attach_visibility_binding(new)))
            {
                mapping_lease_terminal_fail_stop();
            }
            // Restore the old mirror first. The old gate is then restored,
            // so no None-gate interval ever exposes the unpublished new root.
            clear_execution_address_identity(writer, new.full_pid);
            publish_execution_address_identity(
                writer,
                old.binding.full_pid,
                old.binding.generation_root,
                old.binding.address_space_incarnation,
            );
            if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
                .clear_exact(unpublished_mapping_attach_visibility_binding(new))
                || !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.publish_hidden_exact(
                    unpublished_mapping_attach_visibility_binding(old.binding),
                )
            {
                mapping_lease_terminal_fail_stop();
            }
        }
        registry.rollback_image_mapping_replacement_infallible(prepared);
        if !registry.unpublished_pid_attach_resident_exact(old.binding)
            || !writer.is_bound_exact(
                old.binding.full_pid,
                old.binding.generation_root,
                old.binding.address_space_incarnation,
            )
        {
            mapping_lease_terminal_fail_stop();
        }
        let old = self
            .old_owner
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        self.committed = true;
        // The new metadata and hidden registration are gone before the caller
        // may roll back its actual unpublished new memory/tables.
        drop(self.prepared.take());
        drop(self.writer.take());
        drop(self.registry.take());
        old
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedImageMappingReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            if let Some(old) = self.old_owner.take() {
                core::mem::forget(old);
            }
            if let Some(prepared) = self.prepared.take() {
                core::mem::forget(prepared);
            }
            if let Some(writer) = self.writer.take() {
                core::mem::forget(writer);
            }
            if let Some(registry) = self.registry.take() {
                core::mem::forget(registry);
            }
            mapping_lease_terminal_fail_stop();
        }
        if let Some(prepared) = self.prepared.as_ref() {
            let new = prepared.new_binding();
            if !self
                .registry
                .as_ref()
                .is_some_and(|registry| registry.unpublished_pid_attach_resident_exact(new))
                || !self.writer.as_ref().is_some_and(|writer| {
                    writer.is_bound_exact(
                        new.full_pid,
                        new.generation_root,
                        new.address_space_incarnation,
                    )
                })
                || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(new.full_pid)
                    != Ok(Some(unpublished_mapping_attach_visibility_binding(new)))
            {
                if let Some(writer) = self.writer.take() {
                    core::mem::forget(writer);
                }
                if let Some(registry) = self.registry.take() {
                    core::mem::forget(registry);
                }
                mapping_lease_terminal_fail_stop();
            }
        }
        // Explicit caller Drop is after newresident install, outside CAS.
        drop(self.writer.take());
        drop(self.registry.take());
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl RetiredImageMappingCustodyV1 {
    pub(crate) fn old_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.old_owner
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop())
            .generation_identity
    }

    /// Only through `PreparedImageMappingReplacementV1::
    /// finish_retired_old_image_and_release`, whose retained Registry guard
    /// this borrows; this owner never locks MappingLease itself.
    #[cfg(target_arch = "aarch64")]
    fn finish_under_retained_registry(
        mut self,
        registry: &mut MappingLeaseRegistry,
        retired: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
        memory_terminal: &crate::memory::proc_mem::AarchRetiredImageMemoryTerminalV1,
    ) -> Result<(), (MappingLeaseKernelError, Self)> {
        let old = self
            .old_owner
            .as_ref()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if self.finished
            || !old.armed
            || !retired.validates_old_tuple(old.generation_identity)
            || retired.successor().identity() != self.new_identity
            || !self.state.as_ref().is_some_and(|state| {
                let new = state.new_binding();
                state.old_binding() == old.binding
                    && new.full_pid == self.new_identity.full_pid()
                    && new.generation_root == self.new_identity.root()
                    && new.root_generation == self.new_identity.root_generation()
                    && new.cap_table_owner_generation
                        == self.new_identity.cap_table_owner_generation()
            })
            || !memory_terminal.retains_terminal_old_image_exact(
                old.generation_identity,
                old.address_space_incarnation,
            )
        {
            return Err((MappingLeaseKernelError::PermissionDenied, self));
        }
        if !self
            .state
            .as_ref()
            .is_some_and(|state| registry.retired_image_mapping_finish_matches_exact(state))
        {
            return Err((MappingLeaseKernelError::Busy, self));
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        registry.finish_retired_image_mapping_infallible(state);
        self.old_owner
            .as_mut()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop())
            .armed = false;
        self.finished = true;
        Ok(())
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for RetiredImageMappingCustodyV1 {
    fn drop(&mut self) {
        if !self.finished {
            if let Some(old) = self.old_owner.take() {
                core::mem::forget(old);
            }
            if let Some(state) = self.state.take() {
                core::mem::forget(state);
            }
            mapping_lease_terminal_fail_stop();
        }
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains exact unpublished MappingLease preparation; the Phase 6 lifecycle origin is not connected"
    )
)]
impl PreparedUnpublishedPidAttachV1 {
    pub(crate) fn address_space_incarnation(&self) -> u64 {
        self.prepared
            .as_ref()
            .map(|prepared| prepared.binding().address_space_incarnation)
            .unwrap_or(0)
    }

    pub(crate) fn commit_hidden_infallible(mut self) -> HiddenUnpublishedPidAttachOwnerV1 {
        let prepared = self
            .prepared
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let expected_binding = prepared.binding();
        let mut identity_writer = self
            .identity_writer
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if expected_binding.full_pid != self.generation_identity.full_pid()
            || expected_binding.generation_root != self.generation_identity.root()
            || expected_binding.root_generation != self.generation_identity.root_generation()
            || expected_binding.cap_table_owner_generation
                != self.generation_identity.cap_table_owner_generation()
            || expected_binding.address_identity != self.address_identity
            || expected_binding.address_space_incarnation == 0
            || !identity_writer.is_bound_empty()
        {
            core::mem::forget(identity_writer);
            mapping_lease_terminal_fail_stop();
        }
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        let binding = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
        if !binding.matches_preparation(expected_binding) {
            core::mem::forget(identity_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        let visibility_binding = unpublished_mapping_attach_visibility_binding(binding);
        if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.publish_hidden_exact(visibility_binding)
        {
            core::mem::forget(identity_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        publish_execution_address_identity(
            &mut identity_writer,
            binding.full_pid,
            binding.generation_root,
            binding.address_space_incarnation,
        );
        if !registry.unpublished_pid_attach_resident_exact(binding)
            || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(binding.full_pid)
                != Ok(Some(visibility_binding))
            || !identity_writer.is_bound_exact(
                binding.full_pid,
                binding.generation_root,
                binding.address_space_incarnation,
            )
        {
            core::mem::forget(identity_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        drop(registry);
        HiddenUnpublishedPidAttachOwnerV1 {
            generation_identity: self.generation_identity,
            pair_peer_identity: None,
            address_identity: self.address_identity,
            binding,
            identity_writer: Some(identity_writer),
            phase: UnpublishedPidAttachOwnerPhaseV1::Hidden,
            terminal: false,
            _not_sync: PhantomData,
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl PreparedUnpublishedPidAttachPairV1 {
    fn prepared_pair_retained_exact(
        &self,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    ) -> bool {
        let Some(prepared) = self.prepared.as_ref() else {
            return false;
        };
        let bindings = prepared.bindings();
        self.generation_identities == identities
            && identities[0] != identities[1]
            && identities[0].full_pid() != identities[1].full_pid()
            && crate::proc::pid_index(identities[0].full_pid())
                != crate::proc::pid_index(identities[1].full_pid())
            && identities[0].root() != identities[1].root()
            && bindings[0].binding_slot != bindings[1].binding_slot
            && bindings[0].address_space_incarnation != 0
            && bindings[1].address_space_incarnation != 0
            && bindings[0].address_space_incarnation != bindings[1].address_space_incarnation
            && bindings.iter().enumerate().all(|(ordinal, binding)| {
                let identity = identities[ordinal];
                binding.full_pid == identity.full_pid()
                    && binding.generation_root == identity.root()
                    && binding.root_generation == identity.root_generation()
                    && binding.cap_table_owner_generation == identity.cap_table_owner_generation()
                    && binding.address_identity == self.address_identities[ordinal]
                    && self.address_identities[ordinal].root == identity.root()
                    && self.address_identities[ordinal].is_complete()
                    && self.identity_writers[ordinal]
                        .as_ref()
                        .is_some_and(ExecutionAddressIdentityWriterV1::is_bound_empty)
                    && UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(identity.full_pid())
                        == Ok(None)
            })
    }

    fn address_space_incarnations(&self) -> [u64; 2] {
        self.prepared
            .as_ref()
            .map(|prepared| {
                prepared
                    .bindings()
                    .map(|binding| binding.address_space_incarnation)
            })
            .unwrap_or([0; 2])
    }

    fn commit_hidden_infallible(mut self) -> [HiddenUnpublishedPidAttachOwnerV1; 2] {
        let prepared = self
            .prepared
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let expected_bindings = prepared.bindings();
        let [first_writer, second_writer] = &mut self.identity_writers;
        let mut first_writer = first_writer
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let mut second_writer = second_writer
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if expected_bindings[0].full_pid == expected_bindings[1].full_pid
            || expected_bindings[0].generation_root == expected_bindings[1].generation_root
            || expected_bindings[0].binding_slot == expected_bindings[1].binding_slot
            || expected_bindings
                .iter()
                .enumerate()
                .any(|(ordinal, binding)| {
                    binding.full_pid != self.generation_identities[ordinal].full_pid()
                        || binding.generation_root != self.generation_identities[ordinal].root()
                        || binding.root_generation
                            != self.generation_identities[ordinal].root_generation()
                        || binding.cap_table_owner_generation
                            != self.generation_identities[ordinal].cap_table_owner_generation()
                        || binding.address_identity != self.address_identities[ordinal]
                        || binding.address_space_incarnation == 0
                })
            || !first_writer.is_bound_empty()
            || !second_writer.is_bound_empty()
        {
            core::mem::forget(first_writer);
            core::mem::forget(second_writer);
            mapping_lease_terminal_fail_stop();
        }
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        let bindings = registry.commit_unpublished_pid_attach_pair_hidden_infallible(prepared);
        if bindings[0].binding_slot == bindings[1].binding_slot
            || !bindings[0].matches_preparation(expected_bindings[0])
            || !bindings[1].matches_preparation(expected_bindings[1])
        {
            core::mem::forget(first_writer);
            core::mem::forget(second_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        let visibility_bindings = bindings.map(unpublished_mapping_attach_visibility_binding);
        if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
            .publish_hidden_pair_exact(visibility_bindings)
        {
            core::mem::forget(first_writer);
            core::mem::forget(second_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        publish_execution_address_identity(
            &mut first_writer,
            bindings[0].full_pid,
            bindings[0].generation_root,
            bindings[0].address_space_incarnation,
        );
        publish_execution_address_identity(
            &mut second_writer,
            bindings[1].full_pid,
            bindings[1].generation_root,
            bindings[1].address_space_incarnation,
        );
        if bindings.iter().enumerate().any(|(ordinal, binding)| {
            !registry.unpublished_pid_attach_resident_exact(*binding)
                || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(binding.full_pid)
                    != Ok(Some(visibility_bindings[ordinal]))
        }) || !first_writer.is_bound_exact(
            bindings[0].full_pid,
            bindings[0].generation_root,
            bindings[0].address_space_incarnation,
        ) || !second_writer.is_bound_exact(
            bindings[1].full_pid,
            bindings[1].generation_root,
            bindings[1].address_space_incarnation,
        ) {
            core::mem::forget(first_writer);
            core::mem::forget(second_writer);
            core::mem::forget(registry);
            mapping_lease_terminal_fail_stop();
        }
        drop(registry);
        [
            HiddenUnpublishedPidAttachOwnerV1 {
                generation_identity: self.generation_identities[0],
                pair_peer_identity: Some(self.generation_identities[1]),
                address_identity: self.address_identities[0],
                binding: bindings[0],
                identity_writer: Some(first_writer),
                phase: UnpublishedPidAttachOwnerPhaseV1::Hidden,
                terminal: false,
                _not_sync: PhantomData,
            },
            HiddenUnpublishedPidAttachOwnerV1 {
                generation_identity: self.generation_identities[1],
                pair_peer_identity: Some(self.generation_identities[0]),
                address_identity: self.address_identities[1],
                binding: bindings[1],
                identity_writer: Some(second_writer),
                phase: UnpublishedPidAttachOwnerPhaseV1::Hidden,
                terminal: false,
                _not_sync: PhantomData,
            },
        ]
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl RetainedLifecyclePreparedUnpublishedPidAttachPairV1 {
    pub(crate) fn retained_exact(
        &self,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    ) -> bool {
        self.prepared.prepared_pair_retained_exact(identities)
    }

    pub(crate) fn address_space_incarnations(&self) -> [u64; 2] {
        self.prepared.address_space_incarnations()
    }

    pub(crate) fn with_read_witness_exact<Result>(
        &self,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
        apply: impl for<'witness> FnOnce(
            PreparedUnpublishedPidAttachPairReadWitnessV1<'witness>,
        ) -> Result,
    ) -> Option<Result> {
        let witness = PreparedUnpublishedPidAttachPairReadWitnessV1::mint_exact(
            &self.lifecycle,
            &self.prepared,
            identities,
        )?;
        let result = apply(witness);
        self.prepared
            .prepared_pair_retained_exact(identities)
            .then_some(result)
    }

    pub(crate) fn commit_hidden_infallible(
        self,
    ) -> (
        AddressSpaceLifecycleGuard,
        [HiddenUnpublishedPidAttachOwnerV1; 2],
    ) {
        let Self {
            prepared,
            lifecycle,
            _not_sync: _,
        } = self;
        let hidden = prepared.commit_hidden_infallible();
        (lifecycle, hidden)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<'owners> PreparedUnpublishedPidAttachPairReadWitnessV1<'owners> {
    fn mint_exact(
        lifecycle: &'owners AddressSpaceLifecycleGuard,
        prepared: &'owners PreparedUnpublishedPidAttachPairV1,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    ) -> Option<Self> {
        let witness = Self {
            _lifecycle: lifecycle,
            prepared,
            identities,
            _not_sync: PhantomData,
        };
        witness.prepared_pair_retained_exact().then_some(witness)
    }

    fn prepared_pair_retained_exact(&self) -> bool {
        self.prepared.prepared_pair_retained_exact(self.identities)
    }

    pub(crate) fn target_prepared_exact(
        &self,
        target: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.identities.contains(&target) && self.prepared_pair_retained_exact()
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains the exact unpublished MappingLease entry; the Phase 6 lifecycle origin is not connected"
    )
)]
pub(crate) fn prepare_unpublished_pid_attach_exact(
    _lifecycle: &AddressSpaceLifecycleGuard,
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    address_identity: AddressSpaceIdentity,
) -> Result<PreparedUnpublishedPidAttachV1, MappingLeaseKernelError> {
    if address_identity.root != generation_identity.root()
        || !address_identity.is_complete()
        || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(generation_identity.full_pid())
            != Ok(None)
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    let prepared = registry.prepare_unpublished_pid_attach_exact(
        generation_identity.full_pid(),
        generation_identity.root(),
        generation_identity.root_generation(),
        generation_identity.cap_table_owner_generation(),
        address_identity,
    )?;
    let binding = prepared.binding();
    let identity_writer = claim_empty_execution_address_identity_writer(binding.full_pid)?;
    if binding.address_space_incarnation == 0
        || binding.address_identity != address_identity
        || !identity_writer.is_bound_empty()
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    drop(registry);
    Ok(PreparedUnpublishedPidAttachV1 {
        generation_identity,
        address_identity,
        prepared: Some(prepared),
        identity_writer: Some(identity_writer),
        _not_sync: PhantomData,
    })
}

#[cfg(any(test, target_arch = "aarch64"))]
fn prepare_unpublished_pid_attach_pair_exact(
    _lifecycle: &AddressSpaceLifecycleGuard,
    generation_identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        2],
    address_identities: [AddressSpaceIdentity; 2],
) -> Result<PreparedUnpublishedPidAttachPairV1, MappingLeaseKernelError> {
    if generation_identities[0].full_pid() == generation_identities[1].full_pid()
        || generation_identities[0].root() == generation_identities[1].root()
        || crate::proc::pid_index(generation_identities[0].full_pid())
            == crate::proc::pid_index(generation_identities[1].full_pid())
        || generation_identities
            .iter()
            .enumerate()
            .any(|(ordinal, identity)| {
                address_identities[ordinal].root != identity.root()
                    || !address_identities[ordinal].is_complete()
                    || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(identity.full_pid())
                        != Ok(None)
            })
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    let prepared =
        registry.prepare_unpublished_pid_attach_pair_exact(core::array::from_fn(|ordinal| {
            let identity = generation_identities[ordinal];
            (
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
                address_identities[ordinal],
            )
        }))?;
    let bindings = prepared.bindings();
    let first_writer = claim_empty_execution_address_identity_writer(bindings[0].full_pid)?;
    let second_writer = claim_empty_execution_address_identity_writer(bindings[1].full_pid)?;
    if bindings.iter().enumerate().any(|(ordinal, binding)| {
        binding.address_space_incarnation == 0
            || binding.address_identity != address_identities[ordinal]
    }) || !first_writer.is_bound_empty()
        || !second_writer.is_bound_empty()
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    drop(registry);
    Ok(PreparedUnpublishedPidAttachPairV1 {
        generation_identities,
        address_identities,
        prepared: Some(prepared),
        identity_writers: [Some(first_writer), Some(second_writer)],
        _not_sync: PhantomData,
    })
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn prepare_retained_lifecycle_unpublished_pid_attach_pair_exact(
    lifecycle: AddressSpaceLifecycleGuard,
    generation_identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        2],
    address_identities: [AddressSpaceIdentity; 2],
) -> Result<RetainedLifecyclePreparedUnpublishedPidAttachPairV1, MappingLeaseKernelError> {
    let prepared = prepare_unpublished_pid_attach_pair_exact(
        &lifecycle,
        generation_identities,
        address_identities,
    )?;
    Ok(RetainedLifecyclePreparedUnpublishedPidAttachPairV1 {
        prepared,
        lifecycle,
        _not_sync: PhantomData,
    })
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains hidden attach transition custody; the Phase 6 lifecycle origin is not connected"
    )
)]
impl HiddenUnpublishedPidAttachOwnerV1 {
    pub(crate) const fn generation_identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.generation_identity
    }

    pub(crate) const fn address_space_incarnation(&self) -> u64 {
        self.binding.address_space_incarnation
    }

    fn identity_matches_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.generation_identity == identity
            && self.binding.full_pid == identity.full_pid()
            && self.binding.generation_root == identity.root()
            && self.binding.root_generation == identity.root_generation()
            && self.binding.cap_table_owner_generation == identity.cap_table_owner_generation()
            && self.binding.address_identity == self.address_identity
            && self.address_identity.root == identity.root()
    }

    fn resident_exact(&self, registry: &MappingLeaseRegistry) -> bool {
        self.identity_writer.as_ref().is_some_and(|writer| {
            registry.unpublished_pid_attach_resident_exact(self.binding)
                && UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(self.binding.full_pid)
                    == Ok(Some(unpublished_mapping_attach_visibility_binding(
                        self.binding,
                    )))
                && EXECUTION_ADDRESS_IDENTITIES.observe_exact(
                    crate::proc::pid_index(self.binding.full_pid),
                    self.binding.full_pid,
                ) == Some((
                    self.binding.generation_root,
                    self.binding.address_space_incarnation,
                ))
                && writer.is_bound_exact(
                    self.binding.full_pid,
                    self.binding.generation_root,
                    self.binding.address_space_incarnation,
                )
        })
    }

    fn current_selector_identity_is_exact(&self) -> bool {
        crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
            self.binding.full_pid,
        )
        .is_some_and(|admission| admission.identity() == self.generation_identity)
    }

    fn rollback_hidden_in_place(&mut self) -> bool {
        if self.terminal || self.phase != UnpublishedPidAttachOwnerPhaseV1::Hidden {
            return false;
        }
        let Some(mut writer) = self.identity_writer.take() else {
            return false;
        };
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        if !registry.unpublished_pid_attach_resident_exact(self.binding)
            || !writer.is_bound_exact(
                self.binding.full_pid,
                self.binding.generation_root,
                self.binding.address_space_incarnation,
            )
            || EXECUTION_ADDRESS_IDENTITIES.observe_exact(
                crate::proc::pid_index(self.binding.full_pid),
                self.binding.full_pid,
            ) != Some((
                self.binding.generation_root,
                self.binding.address_space_incarnation,
            ))
        {
            self.identity_writer = Some(writer);
            return false;
        }
        if !EXECUTION_ADDRESS_IDENTITIES.clear_claimed(&mut writer, self.binding.full_pid) {
            self.identity_writer = Some(writer);
            return false;
        }
        if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
            .clear_exact(unpublished_mapping_attach_visibility_binding(self.binding))
        {
            core::mem::forget(writer);
            core::mem::forget(registry);
            self.terminal = true;
            mapping_lease_terminal_fail_stop();
        }
        if !registry.rollback_unpublished_pid_attach_hidden_exact(self.binding) {
            core::mem::forget(writer);
            core::mem::forget(registry);
            self.terminal = true;
            mapping_lease_terminal_fail_stop();
        }
        drop(registry);
        drop(writer);
        self.terminal = true;
        true
    }

    pub(crate) fn rollback_before_selector_infallible(mut self) {
        if !self.rollback_hidden_in_place() {
            if let Some(writer) = self.identity_writer.take() {
                core::mem::forget(writer);
            }
            self.terminal = true;
            mapping_lease_terminal_fail_stop();
        }
    }

    pub(crate) fn finish_runtime_handoff_infallible(mut self) -> PublishedUnpublishedPidAttachV1 {
        let registry = MAPPING_LEASE_REGISTRY.lock();
        if self.terminal
            || self.phase != UnpublishedPidAttachOwnerPhaseV1::VisibleRetained
            || !self.current_selector_identity_is_exact()
            || !self.resident_exact(&registry)
        {
            if let Some(writer) = self.identity_writer.take() {
                core::mem::forget(writer);
            }
            core::mem::forget(registry);
            self.terminal = true;
            mapping_lease_terminal_fail_stop();
        }
        let writer = self
            .identity_writer
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        let published = PublishedUnpublishedPidAttachV1 {
            generation_identity: self.generation_identity,
            address_identity: self.address_identity,
            binding: self.binding,
            address_space_incarnation: self.binding.address_space_incarnation,
            armed: true,
            _not_sync: PhantomData,
        };
        self.terminal = true;
        drop(writer);
        drop(registry);
        published
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<'owners> HiddenUnpublishedPidAttachPairReadWitnessV1<'owners> {
    pub(crate) fn mint_exact(
        lifecycle: &'owners AddressSpaceLifecycleGuard,
        owners: [&'owners HiddenUnpublishedPidAttachOwnerV1; 2],
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    ) -> Option<Self> {
        let witness = Self {
            _lifecycle: lifecycle,
            owners,
            identities,
            _not_sync: PhantomData,
        };
        witness.hidden_pair_resident_exact().then_some(witness)
    }

    fn hidden_pair_resident_exact(&self) -> bool {
        let [first, second] = self.owners;
        if core::ptr::eq(first, second)
            || self.identities[0] == self.identities[1]
            || self.identities[0].full_pid() == self.identities[1].full_pid()
            || crate::proc::pid_index(self.identities[0].full_pid())
                == crate::proc::pid_index(self.identities[1].full_pid())
            || self.identities[0].root() == self.identities[1].root()
            || first.pair_peer_identity != Some(self.identities[1])
            || second.pair_peer_identity != Some(self.identities[0])
            || first.binding.binding_slot == second.binding.binding_slot
            || first.binding.address_space_incarnation == second.binding.address_space_incarnation
        {
            return false;
        }
        let registry = MAPPING_LEASE_REGISTRY.lock();
        self.owners
            .iter()
            .zip(self.identities)
            .all(|(owner, identity)| {
                !owner.terminal
                    && owner.phase == UnpublishedPidAttachOwnerPhaseV1::Hidden
                    && owner.identity_matches_exact(identity)
                    && owner.resident_exact(&registry)
            })
    }

    pub(crate) fn target_hidden_resident_exact(
        &self,
        target: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.identities.contains(&target) && self.hidden_pair_resident_exact()
    }
}

impl<const N: usize>
    crate::proc::unpublished_generation::ExecutionGenerationVisibleRetainedOwnerV1<N>
    for HiddenUnpublishedPidAttachOwnerV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        _commit_identity:
            crate::proc::unpublished_generation::
                ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        let registry = MAPPING_LEASE_REGISTRY.lock();
        if self.terminal
            || self.phase != UnpublishedPidAttachOwnerPhaseV1::Hidden
            || !self.identity_matches_exact(identity)
            || !self.current_selector_identity_is_exact()
            || !self.resident_exact(&registry)
        {
            if let Some(writer) = self.identity_writer.take() {
                core::mem::forget(writer);
            }
            core::mem::forget(registry);
            self.terminal = true;
            mapping_lease_terminal_fail_stop();
        }
        drop(registry);
        self.phase = UnpublishedPidAttachOwnerPhaseV1::VisibleRetained;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageMappingPrepareError {
    RegistryContended,
    IdentityReadersActive,
    Rejected(MappingLeaseKernelError),
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains published attach retirement custody; the Phase 6 lifecycle origin is not connected"
    )
)]
impl PublishedUnpublishedPidAttachV1 {
    /// Dedicated same-PID replacement only. The proof is comparison-only;
    /// real old custody, new allocator ownership and member exclusion are
    /// all mandatory. The caller keeps the finished new tables and split
    /// BootInfo seal alive and unchanged through selector commit and
    /// newresident installation.
    #[cfg(kagiroi_linux_personality_active)]
    pub(crate) fn prepare_image_replacement(
        self,
        predecessor: &crate::proc::unpublished_generation::ImageReplacementPredecessorBindingV1<'_>,
        tables_owner: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
        bootinfo_owner: &crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
        exclusion: &RootMemberExclusionV1,
        address: AddressSpaceIdentity,
    ) -> Result<PreparedImageMappingReplacementV1, (ImageMappingPrepareError, Self)> {
        let Some((old, new)) = predecessor.identities_exact() else {
            return Err((
                ImageMappingPrepareError::Rejected(MappingLeaseKernelError::PermissionDenied),
                self,
            ));
        };
        let tables = tables_owner.tables();
        if tables_owner.root_generation_with_detached_bootinfo_exact(bootinfo_owner, new)
            != Some(new.root_generation())
            || tables.l0_phys != new.root()
            || address.root != tables.l0_phys
            || address.arch_context
                != AddressSpaceIdentity::aarch_context(
                    tables.l2_low_phys,
                    tables.l2_userhi_phys,
                    tables.l2_userhi13_phys,
                    tables.l2_private_phys,
                )
            || address.arch_context.iter().any(|root| *root == 0)
        {
            return Err((
                ImageMappingPrepareError::Rejected(MappingLeaseKernelError::PermissionDenied),
                self,
            ));
        }
        let prepared = self.prepare_image_replacement_bound(old, new, exclusion, address)?;
        if predecessor.identities_exact() != Some((old, new)) {
            return Err((
                ImageMappingPrepareError::Rejected(MappingLeaseKernelError::Busy),
                prepared.rollback_before_selector(),
            ));
        }
        Ok(prepared)
    }

    // Native fixtures exercise this same Registry/mirror backend, not binding
    // minting, allocator-table authority, selector CAS or actual TTBR state.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        new: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        exclusion: &RootMemberExclusionV1,
        address: AddressSpaceIdentity,
    ) -> Result<PreparedImageMappingReplacementV1, (ImageMappingPrepareError, Self)> {
        if !self.armed
            || self.generation_identity != old
            || old.full_pid() != new.full_pid()
            || old.root() == new.root()
            || old.cap_table_owner_generation() != new.cap_table_owner_generation()
            || self.address_identity.root != old.root()
            || self.binding.full_pid != old.full_pid()
            || self.binding.generation_root != old.root()
            || self.binding.root_generation != old.root_generation()
            || self.binding.cap_table_owner_generation != old.cap_table_owner_generation()
            || self.binding.address_identity != self.address_identity
            || self.binding.address_space_incarnation != self.address_space_incarnation
            || address.root != new.root()
            || !address.is_complete()
        {
            return Err((
                ImageMappingPrepareError::Rejected(MappingLeaseKernelError::PermissionDenied),
                self,
            ));
        }
        let Some(mut registry) = MAPPING_LEASE_REGISTRY.try_lock() else {
            return Err((ImageMappingPrepareError::RegistryContended, self));
        };
        if !registry.unpublished_pid_attach_resident_exact(self.binding)
            || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(old.full_pid())
                != Ok(Some(unpublished_mapping_attach_visibility_binding(
                    self.binding,
                )))
        {
            drop(registry);
            return Err((
                ImageMappingPrepareError::Rejected(MappingLeaseKernelError::Busy),
                self,
            ));
        }
        let writer = match EXECUTION_ADDRESS_IDENTITIES.try_claim_write_exact(
            crate::proc::pid_index(old.full_pid()),
            old.full_pid(),
            old.root(),
            self.address_space_incarnation,
        ) {
            Ok(writer) => writer,
            Err(error) => {
                use crate::memory::execution_address_identity_core::ExactWriteRefusal;
                let reason = match error {
                    ExactWriteRefusal::ReadersActive => {
                        ImageMappingPrepareError::IdentityReadersActive
                    }
                    ExactWriteRefusal::IdentityChanged | ExactWriteRefusal::WriterActive => {
                        ImageMappingPrepareError::Rejected(MappingLeaseKernelError::Busy)
                    }
                };
                return Err((reason, self));
            }
        };
        let prepared = match registry.prepare_image_mapping_replacement_exact(
            self.binding,
            new.root(),
            new.root_generation(),
            address,
            exclusion,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                drop(writer);
                drop(registry);
                return Err((ImageMappingPrepareError::Rejected(error), self));
            }
        };
        Ok(PreparedImageMappingReplacementV1 {
            old_owner: Some(self),
            new_identity: new,
            new_address: address,
            prepared: Some(prepared),
            registry: Some(registry),
            writer: Some(writer),
            committed: false,
            retired_mutation_borrowed: Cell::new(false),
            _not_sync: PhantomData,
        })
    }

    pub(crate) const fn generation_identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.generation_identity
    }

    fn resident_exact(&self) -> bool {
        self.binding_fields_exact()
            && MAPPING_LEASE_REGISTRY
                .lock()
                .unpublished_pid_attach_resident_exact(self.binding)
            && self.published_mirrors_exact()
    }

    /// `resident_exact` under a registry exclusion the caller already holds.
    fn resident_exact_in(&self, registry: &MappingLeaseRegistry) -> bool {
        self.binding_fields_exact()
            && registry.unpublished_pid_attach_resident_exact(self.binding)
            && self.published_mirrors_exact()
    }

    fn binding_fields_exact(&self) -> bool {
        self.armed
            && self.address_identity.root == self.generation_identity.root()
            && self.binding.full_pid == self.generation_identity.full_pid()
            && self.binding.generation_root == self.generation_identity.root()
            && self.binding.root_generation == self.generation_identity.root_generation()
            && self.binding.cap_table_owner_generation
                == self.generation_identity.cap_table_owner_generation()
            && self.binding.address_identity == self.address_identity
            && self.binding.address_space_incarnation == self.address_space_incarnation
    }

    fn published_mirrors_exact(&self) -> bool {
        UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(self.binding.full_pid)
            == Ok(Some(unpublished_mapping_attach_visibility_binding(
                self.binding,
            )))
            && EXECUTION_ADDRESS_IDENTITIES.observe_exact(
                crate::proc::pid_index(self.binding.full_pid),
                self.binding.full_pid,
            ) == Some((
                self.binding.generation_root,
                self.binding.address_space_incarnation,
            ))
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    /// Selector-closed, permit-bound terminal entry for the hidden-attach
    /// generation path. Every fallible check precedes the exact registry and
    /// mirror removal. On rejection the armed owner is returned unchanged.
    pub(crate) fn begin_selector_closed_teardown_exact<'a>(
        mut self,
        lifecycle: &'a AddressSpaceLifecycleGuard,
        permit: &crate::proc::unpublished_generation::ExecutionGenerationRetirementPermitV1,
        reason: u32,
        retire_root: bool,
    ) -> Result<AddressSpaceTeardownGuard<'a>, (MappingLeaseKernelError, Self)> {
        if !self.armed
            || permit.identity() != self.generation_identity
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(
                    self.binding.full_pid,
                )
                .is_some()
        {
            return Err((MappingLeaseKernelError::PermissionDenied, self));
        }
        let mut registry = MAPPING_LEASE_REGISTRY.lock();
        if !registry.unpublished_pid_attach_resident_exact(self.binding)
            || EXECUTION_ADDRESS_IDENTITIES.observe_exact(
                crate::proc::pid_index(self.binding.full_pid),
                self.binding.full_pid,
            ) != Some((
                self.binding.generation_root,
                self.binding.address_space_incarnation,
            ))
        {
            drop(registry);
            return Err((MappingLeaseKernelError::Busy, self));
        }
        let mut identity_writer = match claim_exact_execution_address_identity_writer(
            self.binding.full_pid,
            self.binding.generation_root,
            self.binding.address_space_incarnation,
        ) {
            Ok(writer) => writer,
            Err(error) => {
                drop(registry);
                return Err((error, self));
            }
        };
        if let Err(error) = registry.detach_unpublished_pid_attach_for_root_teardown_exact(
            self.binding,
            reason,
            retire_root,
        ) {
            drop(identity_writer);
            drop(registry);
            return Err((error, self));
        }
        clear_execution_address_identity(&mut identity_writer, self.binding.full_pid);
        if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
            .clear_exact(unpublished_mapping_attach_visibility_binding(self.binding))
        {
            core::mem::forget(identity_writer);
            core::mem::forget(registry);
            self.armed = false;
            mapping_lease_terminal_fail_stop();
        }
        if !registry.unpublished_pid_attach_terminal_removed_exact(self.binding)
            || EXECUTION_ADDRESS_IDENTITIES
                .observe_exact(
                    crate::proc::pid_index(self.binding.full_pid),
                    self.binding.full_pid,
                )
                .is_some()
            || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(self.binding.full_pid)
                != Ok(None)
        {
            core::mem::forget(identity_writer);
            core::mem::forget(registry);
            self.armed = false;
            mapping_lease_terminal_fail_stop();
        }
        drop(identity_writer);
        let root = self.binding.generation_root;
        let exclusive =
            retire_root && registry.is_root_retiring(root) && !registry.has_live_root(root);
        self.armed = false;
        drop(self);
        Ok(AddressSpaceTeardownGuard {
            _lifecycle: lifecycle,
            registry,
            root,
            exclusive,
        })
    }
}

impl PublishedUnpublishedPidAttachV1 {
    #[cfg(any(test, target_arch = "aarch64"))]
    fn admission_is_this_generation_exact(&self) -> bool {
        crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
            self.generation_identity.full_pid(),
        )
        .is_some_and(|admission| admission.identity() == self.generation_identity)
    }

    /// Selector-closure identity pin that revalidates this attach under the
    /// registry exclusion the exit retains, instead of re-locking the
    /// registry behind its CAP_TABLES / USER_CONTEXTS terminal guards.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retirement_pin_under<'a>(
        &'a self,
        registry: &'a MappingLeaseRetirementRegistryCustodyV1,
    ) -> RegistryRetainedRetirementPinV1<'a> {
        RegistryRetainedRetirementPinV1 {
            owner: self,
            registry,
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl crate::proc::unpublished_generation::ExecutionGenerationRetirementIdentityPinV1
    for PublishedUnpublishedPidAttachV1
{
    fn revalidate_execution_generation_identity(&self) -> bool {
        self.resident_exact() && self.admission_is_this_generation_exact()
    }

    fn execution_generation_full_pid(&self) -> u32 {
        self.generation_identity.full_pid()
    }

    fn execution_generation_root(&self) -> u64 {
        self.generation_identity.root()
    }

    fn execution_generation_root_generation(&self) -> u64 {
        self.generation_identity.root_generation()
    }
}

impl Drop for PublishedUnpublishedPidAttachV1 {
    fn drop(&mut self) {
        if self.armed {
            mapping_lease_terminal_fail_stop();
        }
    }
}

impl Drop for HiddenUnpublishedPidAttachOwnerV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        if self.phase == UnpublishedPidAttachOwnerPhaseV1::Hidden && self.rollback_hidden_in_place()
        {
            return;
        }
        if let Some(writer) = self.identity_writer.take() {
            core::mem::forget(writer);
        }
        self.terminal = true;
        mapping_lease_terminal_fail_stop();
    }
}

pub struct AddressSpaceMutationGuard {
    _lifecycle: MutexGuard<'static, ()>,
    registry: MutexGuard<'static, MappingLeaseRegistry>,
    root: u64,
}

/// The same exclusion as `AddressSpaceMutationGuard` for a holder that only
/// reads the registry: every lease, retirement, group-exit and generation
/// writer still waits for it, while holders for other address spaces proceed
/// together. It cannot bind or change a registry row. Only a caller that also
/// holds the root's ExecutionUserAccess claim (the exclusive writer for a
/// page-table mutation, a reader for a copy) may use it, because that claim,
/// not this guard, excludes another mutator of the same address space.
pub struct AddressSpaceSharedMutationGuard {
    _lifecycle: SharedMutexReadGuard<'static, ()>,
    registry: SharedMutexReadGuard<'static, MappingLeaseRegistry>,
    root: u64,
}

#[cold]
#[track_caller]
fn mapping_lease_terminal_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MappingLeaseStopReason::Terminal,
        &[],
    )
}

pub trait MappingMutationAuthority {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool;
    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool;
}

impl MappingMutationAuthority for AddressSpaceMutationGuard {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        root == self.root && self.registry.mutation_allowed_for_root(root, start, len)
    }

    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        self.registry
            .physical_reclaim_allowed(physical_start, byte_len)
    }
}

#[cfg(target_arch = "aarch64")]
impl AddressSpaceSharedMutationGuard {
    pub(crate) fn allows_existing_copy(&self, root: u64, start: u64, len: u64) -> bool {
        self.permits_virtual_mutation(root, start, len)
    }
}

impl MappingMutationAuthority for AddressSpaceSharedMutationGuard {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        root == self.root && self.registry.mutation_allowed_for_root(root, start, len)
    }

    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        self.registry
            .physical_reclaim_allowed(physical_start, byte_len)
    }
}

impl MappingMutationAuthority for AddressSpaceMutationBatchGuardV1 {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        AddressSpaceMutationBatchGuardV1::permits_virtual_mutation(self, root, start, len)
    }

    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        AddressSpaceMutationBatchGuardV1::permits_physical_reclaim(self, physical_start, byte_len)
    }
}

pub struct AddressSpaceTeardownGuard<'a> {
    _lifecycle: &'a AddressSpaceLifecycleGuard,
    registry: MutexGuard<'static, MappingLeaseRegistry>,
    root: u64,
    exclusive: bool,
}

impl AddressSpaceTeardownGuard<'_> {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn reclaimable_incarnation(&self) -> Option<u64> {
        if !self.exclusive {
            return None;
        }
        self.registry.completable_retirement_incarnation(self.root)
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) const fn root(&self) -> u64 {
        self.root
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) const fn is_exclusive(&self) -> bool {
        self.exclusive
    }
}

impl MappingMutationAuthority for AddressSpaceTeardownGuard<'_> {
    fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        self.exclusive && root == self.root && len != 0 && start.checked_add(len).is_some()
    }

    fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        self.exclusive
            && self
                .registry
                .physical_reclaim_allowed(physical_start, byte_len)
    }
}

pub fn acquire_lifecycle_guard() -> AddressSpaceLifecycleGuard {
    AddressSpaceLifecycleGuard {
        _lifecycle: MAPPING_LEASE_LIFECYCLE.lock(),
    }
}

pub fn begin_address_space_teardown<'a>(
    lifecycle: &'a AddressSpaceLifecycleGuard,
    pid: u32,
    root: u64,
    reason: u32,
    retire_root: bool,
) -> Result<AddressSpaceTeardownGuard<'a>, MappingLeaseKernelError> {
    if pid == 0 || root == 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    if let Some(tracked_root) = registry.root_for_pid(pid) {
        if tracked_root != root {
            return Err(MappingLeaseKernelError::Busy);
        }
        let incarnation = registry
            .incarnation_for_pid(pid)
            .ok_or(MappingLeaseKernelError::Busy)?;
        let mut identity_writer =
            claim_exact_execution_address_identity_writer(pid, root, incarnation)?;
        registry.detach_pid_for_root_teardown(pid, reason, retire_root)?;
        clear_execution_address_identity(&mut identity_writer, pid);
    } else if retire_root {
        registry.ensure_untracked_root_retiring(root)?;
    }
    let exclusive = retire_root && registry.is_root_retiring(root) && !registry.has_live_root(root);
    Ok(AddressSpaceTeardownGuard {
        _lifecycle: lifecycle,
        registry,
        root,
        exclusive,
    })
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn prepare_root_member_introduction(
    pid: u32,
    root: u64,
) -> Result<Option<RootMemberIntroductionV1>, MappingLeaseKernelError> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .prepare_root_member_introduction(pid, root)
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn prepare_root_member_publication(
    ticket: RootMemberIntroductionV1,
    pid: u32,
    root: u64,
) -> Result<PreparedRootMemberPublicationV1, (MappingLeaseKernelError, RootMemberIntroductionV1)> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .prepare_root_member_publication(ticket, pid, root)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) use registry::{
    PreparedMappingLeaseUnpublishedPidAttachV1 as SharedMemberNewMappingV1, SharedMemberDepartureV1,
};

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn reserve_shared_member_image(
    child: u32,
    survivor: u32,
    root: u64,
    incarnation: u64,
) -> Result<SharedMemberDepartureV1, MappingLeaseKernelError> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .prepare_shared_member_departure(child, survivor, root, incarnation)
}

#[cfg(kagiroi_linux_personality_active)]
impl SharedMemberDepartureV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn is_current(&self) -> bool {
        self.member_index(&MAPPING_LEASE_REGISTRY.lock_shared())
            .is_ok()
    }

    // The exchange may already hold the resident task and membership
    // writers. A registry reader can be waiting for either of them. Never
    // wait here, even for a read guard behind an announced writer.
    pub(crate) fn poll_current(&self) -> core::task::Poll<bool> {
        self.poll_current_in(&MAPPING_LEASE_REGISTRY)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn prepare_new_mapping(
        &self,
        tables: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<registry::PreparedMappingLeaseUnpublishedPidAttachV1, MappingLeaseKernelError> {
        let t = tables.tables();
        if identity.root() != t.l0_phys
            || tables.root_generation() != Some(identity.root_generation())
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let address = AddressSpaceIdentity {
            root: t.l0_phys,
            arch_context: AddressSpaceIdentity::aarch_context(
                t.l2_low_phys,
                t.l2_userhi_phys,
                t.l2_userhi13_phys,
                t.l2_private_phys,
            ),
        };
        let prepared = MAPPING_LEASE_REGISTRY.lock().prepare_shared_member_image(
            self,
            address,
            identity.root_generation(),
        )?;
        let binding = prepared.binding();
        if binding.full_pid != identity.full_pid()
            || binding.cap_table_owner_generation != identity.cap_table_owner_generation()
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        Ok(prepared)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Holds the registry and the child's own mirror writer across the first
/// selector publication. The parent root has no retirement owner in this path.
#[cfg(target_arch = "aarch64")]
pub(crate) struct SharedMemberMappingPublicationV1 {
    registry: MutexGuard<'static, MappingLeaseRegistry>,
    writer: ExecutionAddressIdentityWriterV1,
    prepared: Option<SharedMemberNewMappingV1>,
    binding: registry::MappingLeaseUnpublishedPidAttachBindingV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    source_index: usize,
    old_root: u64,
    old_incarnation: u64,
    terminal: bool,
}
#[cfg(kagiroi_linux_personality_active)]
impl SharedMemberMappingPublicationV1 {
    pub(crate) fn prepare(
        member: &SharedMemberDepartureV1,
        mut prepared: SharedMemberNewMappingV1,
        old_root: u64,
        old_incarnation: u64,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<Self, SharedMemberNewMappingV1> {
        let binding = prepared.binding();
        if binding.full_pid != identity.full_pid()
            || binding.generation_root != identity.root()
            || binding.root_generation != identity.root_generation()
            || binding.cap_table_owner_generation != identity.cap_table_owner_generation()
            || UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1.observe(binding.full_pid) != Ok(None)
        {
            return Err(prepared);
        }
        let Some(registry) = MAPPING_LEASE_REGISTRY.try_lock() else {
            return Err(prepared);
        };
        // Refresh placement under the retained writer. Preparing a second
        // reservation could fail at capacity and would change incarnation.
        let Ok(source_index) = registry.validate_shared_member_image(member, &mut prepared) else {
            return Err(prepared);
        };
        let binding = prepared.binding();
        let Ok(writer) = EXECUTION_ADDRESS_IDENTITIES.try_claim_write_exact(
            crate::proc::pid_index(binding.full_pid),
            binding.full_pid,
            old_root,
            old_incarnation,
        ) else {
            return Err(prepared);
        };
        Ok(Self {
            registry,
            writer,
            prepared: Some(prepared),
            binding,
            identity,
            source_index,
            old_root,
            old_incarnation,
            terminal: false,
        })
    }
    pub(crate) fn incarnation(&self) -> u64 {
        self.binding.address_space_incarnation
    }

    pub(crate) fn materialize(&mut self, member: &SharedMemberDepartureV1) {
        let b = self.binding;
        let prepared = self
            .prepared
            .take()
            .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
        if !self
            .writer
            .is_bound_exact(b.full_pid, self.old_root, self.old_incarnation)
            || self.registry.materialize_validated_shared_member_image(
                member,
                self.source_index,
                prepared,
            ) != b
            || !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
                .publish_hidden_exact(unpublished_mapping_attach_visibility_binding(b))
        {
            mapping_lease_terminal_fail_stop();
        }
        clear_execution_address_identity(&mut self.writer, b.full_pid);
        publish_execution_address_identity(
            &mut self.writer,
            b.full_pid,
            b.generation_root,
            b.address_space_incarnation,
        );
    }
    pub(crate) fn rollback(
        mut self,
        member: &SharedMemberDepartureV1,
    ) -> Option<SharedMemberNewMappingV1> {
        if self.prepared.is_none() {
            let b = self.binding;
            self.registry.restore_shared_member_image(member, b);
            clear_execution_address_identity(&mut self.writer, b.full_pid);
            publish_execution_address_identity(
                &mut self.writer,
                b.full_pid,
                self.old_root,
                self.old_incarnation,
            );
            if !UNPUBLISHED_MAPPING_ATTACH_VISIBILITY_GATES_V1
                .clear_exact(unpublished_mapping_attach_visibility_binding(b))
            {
                mapping_lease_terminal_fail_stop();
            }
        }
        self.terminal = true;
        self.prepared.take()
    }
    pub(crate) fn finish(mut self) -> PublishedUnpublishedPidAttachV1 {
        if self.prepared.is_some() || self.terminal {
            mapping_lease_terminal_fail_stop();
        }
        self.terminal = true;
        PublishedUnpublishedPidAttachV1 {
            generation_identity: self.identity,
            address_identity: self.binding.address_identity,
            binding: self.binding,
            address_space_incarnation: self.binding.address_space_incarnation,
            armed: true,
            _not_sync: PhantomData,
        }
    }
}
#[cfg(kagiroi_linux_personality_active)]
impl Drop for SharedMemberMappingPublicationV1 {
    fn drop(&mut self) {
        if !self.terminal && self.prepared.is_none() {
            mapping_lease_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn root_shared_with_another_member(pid: u32, root: u64) -> Option<bool> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .root_shared_with_another_member(pid, root)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn root_held_only_by(root: u64, group: &[u32]) -> bool {
    MAPPING_LEASE_REGISTRY.lock().root_held_only_by(root, group)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn prepare_single_root_member_exclusion(
    pid: u32,
    root: u64,
    incarnation: u64,
) -> Result<RootMemberExclusionV1, MappingLeaseKernelError> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .prepare_single_root_member_exclusion(pid, root, incarnation)
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn prepare_root_member_retirement(
    pid: u32,
    root: u64,
) -> Result<RootMemberRetirementV1, MappingLeaseKernelError> {
    MAPPING_LEASE_REGISTRY
        .lock()
        .prepare_root_member_retirement(pid, root)
}

/// MappingLease registry exclusion that a selector-closing exit takes under
/// its lifecycle guard (lifecycle -> registry) before any context/capability
/// terminal guard, and retains through the selector closure. Root-member
/// retirement and the closure identity pin borrow it; nothing behind those
/// terminal guards re-locks the registry.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "the retained registry exclusion must cover the selector closure"]
pub(crate) struct MappingLeaseRetirementRegistryCustodyV1 {
    registry: MutexGuard<'static, MappingLeaseRegistry>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl MappingLeaseRetirementRegistryCustodyV1 {
    pub(crate) fn acquire(_lifecycle: &AddressSpaceLifecycleGuard) -> Self {
        Self {
            registry: MAPPING_LEASE_REGISTRY.lock(),
        }
    }

    pub(crate) fn prepare_root_member_retirement(
        &self,
        pid: u32,
        root: u64,
    ) -> Result<RootMemberRetirementV1, MappingLeaseKernelError> {
        self.registry.prepare_root_member_retirement(pid, root)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RegistryRetainedRetirementPinV1<'a> {
    owner: &'a PublishedUnpublishedPidAttachV1,
    registry: &'a MappingLeaseRetirementRegistryCustodyV1,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl crate::proc::unpublished_generation::ExecutionGenerationRetirementIdentityPinV1
    for RegistryRetainedRetirementPinV1<'_>
{
    fn revalidate_execution_generation_identity(&self) -> bool {
        self.owner.resident_exact_in(&self.registry.registry)
            && self.owner.admission_is_this_generation_exact()
    }

    fn execution_generation_full_pid(&self) -> u32 {
        self.owner.generation_identity.full_pid()
    }

    fn execution_generation_root(&self) -> u64 {
        self.owner.generation_identity.root()
    }

    fn execution_generation_root_generation(&self) -> u64 {
        self.owner.generation_identity.root_generation()
    }
}

pub fn attach_pid(
    _lifecycle: &AddressSpaceLifecycleGuard,
    pid: u32,
    identity: AddressSpaceIdentity,
) -> Result<u64, MappingLeaseKernelError> {
    attach_pid_with_gate(pid, identity, |expected_incarnation| {
        #[cfg(target_arch = "aarch64")]
        let gate_registration = crate::sched::prepare_execution_user_access_root_registration(
            identity.root,
            expected_incarnation,
        )
        .map_err(|_| MappingLeaseKernelError::Busy)?;
        Ok(move || {
            #[cfg(target_arch = "aarch64")]
            gate_registration.commit_infallible();
            #[cfg(not(target_arch = "aarch64"))]
            let _ = expected_incarnation;
        })
    })
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn attach_shared_clone_pid(
    _lifecycle: &AddressSpaceLifecycleGuard,
    pid: u32,
    identity: AddressSpaceIdentity,
    source: &crate::sched::SharedCloneRoot,
) -> Result<u64, MappingLeaseKernelError> {
    attach_pid_with_gate(pid, identity, |incarnation| {
        source
            .permits_attach(pid, identity.root, incarnation)
            .then_some(|| ())
            .ok_or(MappingLeaseKernelError::Busy)
    })
}

fn attach_pid_with_gate<Commit: FnOnce()>(
    pid: u32,
    identity: AddressSpaceIdentity,
    prepare_gate: impl FnOnce(u64) -> Result<Commit, MappingLeaseKernelError>,
) -> Result<u64, MappingLeaseKernelError> {
    let mut registry = MAPPING_LEASE_REGISTRY.lock();
    let prepared = registry.prepare_attach_pid_identity(pid, identity)?;
    let expected_incarnation = prepared
        .expected_incarnation()
        .ok_or(MappingLeaseKernelError::Busy)?;
    let commit_gate = prepare_gate(expected_incarnation)?;
    let mut identity_writer = if prepared.requires_empty_identity_writer() {
        claim_empty_execution_address_identity_writer(pid)?
    } else {
        claim_exact_execution_address_identity_writer(pid, identity.root, expected_incarnation)?
    };
    let receipt = registry.commit_prepared_attach_identity_infallible(prepared);
    let incarnation = receipt
        .incarnation()
        .unwrap_or_else(|| mapping_lease_terminal_fail_stop());
    if incarnation != expected_incarnation {
        mapping_lease_terminal_fail_stop();
    }
    if receipt.joined() {
        publish_execution_address_identity(&mut identity_writer, pid, identity.root, incarnation);
    }
    commit_gate();
    Ok(incarnation)
}

#[cfg(target_arch = "aarch64")]
impl AddressSpaceMutationGuard {
    /// Sys605 publication under the already-held lifecycle and registry locks.
    /// The copy callback must retain its prepared output/page-table custody and
    /// must not reacquire MappingLease or fault in user pages.
    pub(crate) fn bind_and_publish<F, P>(
        &mut self,
        pid: u32,
        request: MappingLeaseBindRequestV1,
        ranges: &[MappingLeaseRangeV1],
        span_capacity: usize,
        observe: F,
        publish: P,
    ) -> Result<(), MappingLeaseKernelError>
    where
        F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
        P: FnMut(
            &abi::mapping_lease::MappingLeaseReceiptV1,
            &[abi::mapping_lease::MappingLeasePhysicalSpanV1],
        ) -> Result<(), ()>,
    {
        bind_publication::bind_and_publish(
            &mut self.registry,
            self.root,
            pid,
            request,
            ranges,
            span_capacity,
            observe,
            publish,
        )
    }
}

pub fn acquire_mutation_guard_for_root(
    root: u64,
    ranges: &[(u64, u64)],
) -> Result<AddressSpaceMutationGuard, MappingLeaseKernelError> {
    if ranges.is_empty() {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let guard = acquire_deferred_mutation_guard_for_root(root)?;
    for (start, len) in ranges {
        if !guard.permits_virtual_mutation(root, *start, *len) {
            return Err(MappingLeaseKernelError::Busy);
        }
    }
    Ok(guard)
}

/// Acquire the lifecycle and registry authority before a higher-level memory
/// transaction takes `PROC_MEM` and determines its exact mutation ranges.
///
/// Callers must pass the returned authority to guarded page-table and reclaim
/// helpers. Those helpers still validate every exact virtual and physical
/// mutation; this entry point only establishes the global lock order without
/// weakening lease exclusion.
pub(crate) fn acquire_deferred_mutation_guard_for_root(
    root: u64,
) -> Result<AddressSpaceMutationGuard, MappingLeaseKernelError> {
    if root == 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let lifecycle = MAPPING_LEASE_LIFECYCLE.lock();
    let registry = MAPPING_LEASE_REGISTRY.lock();
    if registry.is_root_retiring(root) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(AddressSpaceMutationGuard {
        _lifecycle: lifecycle,
        registry,
        root,
    })
}

/// Shared form of `acquire_deferred_mutation_guard_for_root`, with the same
/// root admission. See `AddressSpaceSharedMutationGuard` for who may call it.
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "only the AArch64 exact page-table authority and immediate user copies share the locks"
    )
)]
pub(crate) fn acquire_shared_mutation_guard_for_root(
    root: u64,
) -> Result<AddressSpaceSharedMutationGuard, MappingLeaseKernelError> {
    if root == 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let lifecycle = MAPPING_LEASE_LIFECYCLE.lock_shared();
    let registry = MAPPING_LEASE_REGISTRY.lock_shared();
    if registry.is_root_retiring(root) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(AddressSpaceSharedMutationGuard {
        _lifecycle: lifecycle,
        registry,
        root,
    })
}

pub fn with_physical_reclaim_guard<T, F>(
    physical_start: u64,
    byte_len: u64,
    reclaim: F,
) -> Result<T, MappingLeaseKernelError>
where
    F: FnOnce() -> T,
{
    // A reclaim only reads the registry, and each pool serializes its own
    // returns. It shares the locks with faults and copies; a lease bind takes
    // them exclusively, so no lease appears over the range meanwhile.
    let _lifecycle = MAPPING_LEASE_LIFECYCLE.lock_shared();
    let registry = MAPPING_LEASE_REGISTRY.lock_shared();
    if !registry.physical_reclaim_allowed(physical_start, byte_len) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(reclaim())
}

pub fn with_physical_reclaim_batch_guard<T, F>(
    physical_ranges: &[(u64, u64)],
    reclaim: F,
) -> Result<T, MappingLeaseKernelError>
where
    F: FnOnce() -> T,
{
    for (index, (physical_start, byte_len)) in physical_ranges.iter().copied().enumerate() {
        let Some(physical_end) = physical_start.checked_add(byte_len) else {
            return Err(MappingLeaseKernelError::Invalid);
        };
        if physical_start == 0
            || byte_len == 0
            || physical_ranges[..index]
                .iter()
                .any(|(prior_start, prior_len)| {
                    prior_start.checked_add(*prior_len).is_none_or(|prior_end| {
                        *prior_start < physical_end && physical_start < prior_end
                    })
                })
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
    }
    // Shared for the same reason as the single-range guard above.
    let _lifecycle = MAPPING_LEASE_LIFECYCLE.lock_shared();
    let registry = MAPPING_LEASE_REGISTRY.lock_shared();
    if physical_ranges.iter().any(|(physical_start, byte_len)| {
        *physical_start == 0
            || *byte_len == 0
            || !registry.physical_reclaim_allowed(*physical_start, *byte_len)
    }) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(reclaim())
}

#[cfg(target_arch = "aarch64")]
#[must_use]
pub(crate) struct AddressSpaceRetirementCompletedV1 {
    root: u64,
    incarnation: u64,
}

#[cfg(target_arch = "aarch64")]
impl AddressSpaceRetirementCompletedV1 {
    pub(crate) fn matches_exact(&self, root: u64, incarnation: u64) -> bool {
        root != 0 && incarnation != 0 && self.root == root && self.incarnation == incarnation
    }

    pub(crate) fn incarnation(&self) -> u64 {
        self.incarnation
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn complete_address_space_retirement_guarded(
    mut teardown: AddressSpaceTeardownGuard<'_>,
) -> Option<AddressSpaceRetirementCompletedV1> {
    let incarnation = teardown
        .registry
        .completable_retirement_incarnation(teardown.root)?;
    let completed = teardown.registry.complete_retirement(teardown.root);
    if completed != Some(incarnation) {
        mapping_lease_terminal_fail_stop();
    }
    // Consuming `teardown` releases registry custody. The outer compositor
    // then releases its borrowed lifecycle guard before it reopens and
    // unregisters the execution gate.
    Some(AddressSpaceRetirementCompletedV1 {
        root: teardown.root,
        incarnation,
    })
}

pub fn root_install_allowed(_lifecycle: &AddressSpaceLifecycleGuard, root: u64) -> bool {
    let registry = MAPPING_LEASE_REGISTRY.lock();
    root != 0
        && registry.root_member_install_allowed(root)
        && registry.unpublished_root_attach_is_current_exact(root)
        && !registry.is_root_retiring(root)
}

/// Fresh allocator custody may only enter Proc when the physical root has no
/// pre-existing MappingLease identity. Joining here would convert allocator
/// reuse/stale-registry corruption into shared address-space authority.
#[cfg(target_arch = "aarch64")]
pub(crate) fn unpublished_root_install_allowed(
    _lifecycle: &AddressSpaceLifecycleGuard,
    root: u64,
) -> bool {
    let registry = MAPPING_LEASE_REGISTRY.lock();
    root != 0
        && !registry.root_identity_occupied_for_fresh_install(root)
        && !registry.is_root_retiring(root)
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn observe_alloc_and_map_failure(record: abi::alloc_and_map_failure::Record) {
    alloc_and_map_observation::record(record);
}

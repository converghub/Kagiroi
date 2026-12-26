//! Shared exact-N=2 deferred MappingLease mutation guard.
//!
//! The production kernel module and the host mechanism harness compile this
//! same file. The harness supplies only the same lifecycle/registry mutex
//! shape, so tests exercise the production acquisition, revalidation, permit,
//! and drop code rather than a copied model.

use crate::sync::SharedMutexGuard as MutexGuard;
use core::marker::PhantomData;

use super::{
    MAPPING_LEASE_LIFECYCLE, MAPPING_LEASE_REGISTRY, MappingLeaseKernelError, MappingLeaseRegistry,
    mapping_lease_terminal_fail_stop,
};

const DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1: usize = 2;

fn deferred_mutation_batch_roots_are_canonical_exact_v1(
    roots: [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1],
) -> bool {
    roots[0] != 0 && roots[1] != 0 && roots[0] != roots[1]
}

pub(crate) fn deferred_mutation_batch_roots_are_current_exact_v1(
    registry: &MappingLeaseRegistry,
    roots: [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1],
) -> bool {
    deferred_mutation_batch_roots_are_canonical_exact_v1(roots)
        && roots.iter().copied().all(|root| {
            registry.unpublished_root_attach_is_current_exact(root)
                && !registry.is_root_retiring(root)
        })
}

/// One exact-N=2 MappingLease exclusion domain for architecture compositors.
///
/// Two scalar guards cannot be composed because each retains the same
/// lifecycle and registry mutexes. This owner acquires both mutexes once,
/// validates both distinct roots before returning, and keeps the complete pair
/// unavailable to retirement until it is dropped.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the x86 exact N=2 BootInfo compositor will consume this caller-zero foundation"
    )
)]
#[must_use = "both exact roots must remain under one batch mutation exclusion domain"]
pub(crate) struct AddressSpaceMutationBatchGuardV1 {
    roots: [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1],
    registry: Option<MutexGuard<'static, MappingLeaseRegistry>>,
    lifecycle: Option<MutexGuard<'static, ()>>,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the x86 exact N=2 BootInfo compositor will consume this caller-zero foundation"
    )
)]
impl AddressSpaceMutationBatchGuardV1 {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(crate) fn retains_initial_export_owner_exact(
        &self,
        owner: &super::InitialImageExportMappingLeaseOwnerV1,
    ) -> bool {
        self.revalidate_exact(self.roots)
            && self.roots.contains(&owner.generation_identity.root())
            && owner.binding.is_some_and(|binding| {
                self.registry.as_ref().is_some_and(|registry| {
                    registry.initial_image_export_lease_is_resident_exact(binding)
                })
            })
    }
    pub(crate) const fn roots_exact(&self) -> [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1] {
        self.roots
    }

    pub(crate) fn revalidate_exact(
        &self,
        expected: [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1],
    ) -> bool {
        self.lifecycle.is_some()
            && self.roots == expected
            && self.registry.as_ref().is_some_and(|registry| {
                deferred_mutation_batch_roots_are_current_exact_v1(registry, self.roots)
            })
    }

    pub(crate) fn permits_virtual_mutation(&self, root: u64, start: u64, len: u64) -> bool {
        self.revalidate_exact(self.roots)
            && self.roots.contains(&root)
            && self
                .registry
                .as_ref()
                .is_some_and(|registry| registry.mutation_allowed_for_root(root, start, len))
    }

    pub(crate) fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        self.revalidate_exact(self.roots)
            && self
                .registry
                .as_ref()
                .is_some_and(|registry| registry.physical_reclaim_allowed(physical_start, byte_len))
    }
}

impl Drop for AddressSpaceMutationBatchGuardV1 {
    fn drop(&mut self) {
        drop(
            self.registry
                .take()
                .unwrap_or_else(|| mapping_lease_terminal_fail_stop()),
        );
        drop(
            self.lifecycle
                .take()
                .unwrap_or_else(|| mapping_lease_terminal_fail_stop()),
        );
    }
}

/// Acquire one deferred mutation domain for two exact roots.
///
/// Structural rejection occurs before lock acquisition. Once the input is
/// canonical, both global mutexes are acquired exactly once and every root is
/// revalidated before an owner is returned. A rejected second participant
/// therefore cannot leave a first-participant reservation or registry write.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the x86 exact N=2 BootInfo compositor will consume this caller-zero foundation"
    )
)]
pub(crate) fn acquire_deferred_mutation_batch_guard_for_roots_exact_v1(
    roots: [u64; DEFERRED_MUTATION_BATCH_ROOT_COUNT_V1],
) -> Result<AddressSpaceMutationBatchGuardV1, MappingLeaseKernelError> {
    if !deferred_mutation_batch_roots_are_canonical_exact_v1(roots) {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let lifecycle = MAPPING_LEASE_LIFECYCLE.lock();
    let registry = MAPPING_LEASE_REGISTRY.lock();
    if !deferred_mutation_batch_roots_are_current_exact_v1(&registry, roots) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(AddressSpaceMutationBatchGuardV1 {
        roots,
        registry: Some(registry),
        lifecycle: Some(lifecycle),
        _not_send_sync: PhantomData,
    })
}

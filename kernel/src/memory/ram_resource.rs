//! Exact allocator ownership behind resident RAM capabilities.
//!
//! RES remains the owner authority. A retained dependency prevents unadapted
//! release/exit paths from dropping an unmapped backing allocation. The entry
//! binds the allocator generation to the RES incarnation; a PFN alone is never
//! sufficient to return a page. Architecture adapters own physical quiescence.

use super::allocator_provenance_core::AllocationIdentityV1;
#[cfg(any(test, target_arch = "aarch64"))]
use super::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};
use crate::cap::res_table::{ResAuthoritySnapshotV1, ResDependencyPinV1};
#[cfg(any(test, target_arch = "aarch64"))]
use crate::cap::res_table::{
    ResClaimPublicationCustodyV1, ResGroupExitDependencyWitnessV1, ResGroupExitReservation,
    ResGroupExitResourceWitness, ResGroupExitTerminalAction, ResTable,
};
use crate::cap::resid::ResId;
use crate::sync::Mutex;
#[cfg(any(test, target_arch = "aarch64"))]
use crate::sync::MutexGuard;
use alloc::vec::Vec;

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) const RAM_ALLOCATION_MAX_PAGES_V1: usize =
    abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1;

/// The syscall result is a non-authority ResId returned in a register. There
/// is no user-output mapping guard to deadlock with physical rollback. The
/// runtime operation excludes generation retirement through both commit and
/// allocator return; the batch reservation releases CAP_TABLES before any
/// fallible path can drop `backing` and acquire physical-reclaim custody.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn allocate_unmapped_ram_v1<A: RamPageAllocatorV1>(
    allocator: &mut A,
    registry: &Mutex<RamBackingRegistryV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>>,
    owner: u32,
    count: usize,
    mode: abi::syscall::UnmappedRamModeV1,
) -> Result<ResId, ()> {
    if !(1..=RAM_ALLOCATION_MAX_PAGES_V1).contains(&count) {
        return Err(());
    }
    let _generation = crate::sched::config::begin_runtime_generation_operation(owner).ok_or(())?;
    let namespace = crate::namespace::binding(owner).ok_or(())?.fs;
    if namespace.is_unbound() {
        return Err(());
    }
    // Reserve token memory before obtaining the physical pages. No fallible
    // capacity growth is performed after CapTable publication begins.
    let mut caps = Vec::new();
    caps.try_reserve_exact(count).map_err(|_| ())?;
    let backing =
        RamBackingPublicationV1::prepare(allocator, &crate::RES_TABLE, registry, owner, count)?;
    for ordinal in 0..count {
        let (resource, authority) = backing.resource_authority(ordinal).ok_or(())?;
        let rights = mode.rights();
        let cap = crate::cap::Capability {
            res_id: resource.0,
            rights,
            mac: crate::cap::make_mac(resource.0, rights),
        };
        if !crate::cap::verify_with_authority(&cap, authority) {
            return Err(());
        }
        caps.push(cap);
    }
    let first_resource = ResId::new(caps.first().ok_or(())?.res_id);
    let reservation = crate::cap::table::reserve_hidden_ram_batch_publication(
        owner,
        &caps,
        namespace,
        abi::capability::CapabilityDomain::GENERIC,
    )
    .map_err(|_| ())?;
    reservation.commit_with_ram_backing(backing);
    Ok(first_resource)
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) trait RamPageAllocatorV1 {
    /// Return a complete, ordered, contiguous batch of live UserData pages;
    /// an error must already have returned every partial allocation.
    fn allocate_contiguous(&mut self, count: usize) -> Result<Vec<AllocationIdentityV1>, ()>;
    fn return_unpublished_infallible(&mut self, identity: AllocationIdentityV1);
}

pub(crate) struct RamBackingRegistryV1<'a, const N: usize> {
    slots: Vec<Option<RamBackingEntryV1<'a, N>>>,
}

struct RamBackingEntryV1<'a, const N: usize> {
    allocation: AllocationIdentityV1,
    resource: ResId,
    incarnation: u64,
    dependency: ResDependencyPinV1<'a, N>,
}

impl<const N: usize> RamBackingRegistryV1<'_, N> {
    pub(crate) const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    /// An actual captured dependency is required; numeric resource/PFN data
    /// cannot construct the allocator backing observation for a fence.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn owned_backing_for_dependency(
        &self,
        resources: &ResTable<N>,
        parent: u32,
        resource: ResId,
        authority: ResAuthoritySnapshotV1,
        pin: &ResDependencyPinV1<'_, N>,
    ) -> Option<AllocationIdentityV1> {
        if parent == 0
            || resource.ty() != 0
            || authority.meta.owner != parent
            || !pin.belongs_to_table(resources)
            || !pin.matches_authority_exact(resource, authority)
        {
            return None;
        }
        let mut matching = self
            .slots
            .iter()
            .flatten()
            .filter(|entry| entry.resource == resource);
        let entry = matching.next()?;
        if matching.next().is_some()
            || entry.incarnation != authority.incarnation
            || !entry.dependency.belongs_to_table(resources)
            || !entry
                .dependency
                .matches_authority_exact(resource, authority)
            || entry.allocation.domain() != AllocatorDomainV1::UserPage4K
            || entry.allocation.class() != AllocationClassV1::UserData
            || entry.allocation.byte_len() != 4096
            || entry.allocation.physical_start() != u64::from(resource.payload()) << 12
        {
            return None;
        }
        Some(entry.allocation)
    }
}

impl<const N: usize> Drop for RamBackingRegistryV1<'_, N> {
    fn drop(&mut self) {
        if self.slots.iter().any(Option::is_some) {
            // Losing the lifetime owner must not silently unpin a published
            // allocation. Preserve the exact entries even during unwinding.
            core::mem::forget(core::mem::take(&mut self.slots));
            ram_backing_invariant_fail_stop();
        }
    }
}

/// Drop first retires every hidden RES claim, then releases the registry lock,
/// then returns the exact unpublished allocations. It never frees a published
/// page. CAP_TABLES must be released before an enclosing operation drops this
/// owner because the architecture return acquires physical-reclaim custody.
#[must_use = "RAM allocation must publish into the backing registry or roll back exactly"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RamBackingPublicationV1<
    'registry,
    'allocator,
    'res,
    A: RamPageAllocatorV1,
    const N: usize,
> {
    allocator: &'allocator mut A,
    pages: Vec<AllocationIdentityV1>,
    claims: Vec<ResClaimPublicationCustodyV1<'res, N>>,
    registry: Option<MutexGuard<'registry, RamBackingRegistryV1<'res, N>>>,
    slots: Vec<usize>,
    owner: u32,
    committed: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<'registry, 'allocator, 'res, A: RamPageAllocatorV1, const N: usize>
    RamBackingPublicationV1<'registry, 'allocator, 'res, A, N>
{
    pub(crate) fn prepare(
        allocator: &'allocator mut A,
        resources: &'res ResTable<N>,
        registry: &'registry Mutex<RamBackingRegistryV1<'res, N>>,
        owner: u32,
        count: usize,
    ) -> Result<Self, ()> {
        if !(1..=RAM_ALLOCATION_MAX_PAGES_V1.min(N)).contains(&count)
            || owner == 0
            || owner == u32::MAX
        {
            return Err(());
        }
        let mut claims = Vec::new();
        claims.try_reserve_exact(count).map_err(|_| ())?;
        let mut slots = Vec::new();
        slots.try_reserve_exact(count).map_err(|_| ())?;
        let pages = allocator.allocate_contiguous(count)?;
        let mut publication = Self {
            allocator,
            pages,
            claims,
            registry: None,
            slots,
            owner,
            committed: false,
        };
        if publication.pages.len() != count {
            return Err(());
        }
        let base = publication.pages[0].physical_start();
        let end = base
            .checked_add((count as u64).checked_mul(4096).ok_or(())?)
            .ok_or(())?;
        if base == 0 || base & 4095 != 0 || end > (1u64 << 40) {
            return Err(());
        }
        for (ordinal, allocation) in publication.pages.iter().enumerate() {
            if allocation.domain() != AllocatorDomainV1::UserPage4K
                || allocation.class() != AllocationClassV1::UserData
                || allocation.byte_len() != 4096
                || allocation.physical_start() != base + ordinal as u64 * 4096
            {
                return Err(());
            }
        }
        // A contended registry is a reversible Busy result. Never wait for it
        // while another lifetime transaction might hold MappingLease custody.
        publication.registry = Some(registry.try_lock().ok_or(())?);
        let state = publication.registry.as_mut().ok_or(())?;
        if state.slots.iter().flatten().any(|entry| {
            let physical = entry.allocation.physical_start();
            (base..end).contains(&physical)
        }) {
            return Err(());
        }
        for (index, slot) in state.slots.iter().enumerate() {
            if slot.is_none() && publication.slots.len() < count {
                publication.slots.push(index);
            }
        }
        let missing = count - publication.slots.len();
        let required_len = state.slots.len().checked_add(missing).ok_or(())?;
        if required_len > N {
            return Err(());
        }
        state.slots.try_reserve_exact(missing).map_err(|_| ())?;
        publication.slots.extend(state.slots.len()..required_len);
        for allocation in &publication.pages {
            let resource = ResId::try_make(
                0,
                u32::try_from(allocation.physical_start() >> 12).map_err(|_| ())?,
            )
            .ok_or(())?;
            let claim = resources
                .claim_with_publication_custody(resource, owner)
                .map_err(|_| ())?;
            if claim
                .newly_acquired_authority_exact(resource, owner)
                .is_none()
            {
                return Err(());
            }
            publication.claims.push(claim);
        }
        Ok(publication)
    }

    pub(crate) fn len(&self) -> usize {
        self.pages.len()
    }

    pub(crate) fn resource_authority(
        &self,
        ordinal: usize,
    ) -> Option<(ResId, ResAuthoritySnapshotV1)> {
        let page = self.pages.get(ordinal)?;
        let resource = ResId::try_make(0, u32::try_from(page.physical_start() >> 12).ok()?)?;
        let authority = self
            .claims
            .get(ordinal)?
            .newly_acquired_authority_exact(resource, self.owner)?;
        Some((resource, authority))
    }

    pub(crate) fn matches_resource(&self, ordinal: usize, owner: u32, resource: ResId) -> bool {
        self.owner == owner
            && self
                .resource_authority(ordinal)
                .is_some_and(|(actual, _)| actual == resource)
    }

    /// Infallible suffix called while the complete resident RAM batch remains
    /// hidden behind CAP_TABLES. Capacity and exact claim identities were fixed
    /// before any CapSlot/RES publication; this performs no new allocation.
    pub(crate) fn commit_with_resident_batch(mut self) {
        if self.pages.len() != self.claims.len() || self.pages.len() != self.slots.len() {
            ram_backing_invariant_fail_stop();
        }
        let state = self
            .registry
            .as_mut()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        let required_len = self
            .slots
            .iter()
            .copied()
            .max()
            .map(|i| i + 1)
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        if required_len > state.slots.capacity() || required_len > N {
            ram_backing_invariant_fail_stop();
        }
        for (ordinal, claim) in self.claims.iter().enumerate() {
            let resource = ResId::new((self.pages[ordinal].physical_start() >> 12) as u32);
            if claim
                .newly_acquired_authority_exact(resource, self.owner)
                .is_none()
                || state
                    .slots
                    .get(self.slots[ordinal])
                    .is_some_and(Option::is_some)
            {
                ram_backing_invariant_fail_stop();
            }
        }
        if state.slots.len() < required_len {
            state.slots.resize_with(required_len, || None);
        }
        for (ordinal, claim) in self.claims.drain(..).enumerate() {
            let allocation = self.pages[ordinal];
            let resource = ResId::new((allocation.physical_start() >> 12) as u32);
            let authority = claim
                .newly_acquired_authority_exact(resource, self.owner)
                .unwrap_or_else(|| ram_backing_invariant_fail_stop());
            let dependency = claim.complete_publication_with_dependency_pin();
            state.slots[self.slots[ordinal]] = Some(RamBackingEntryV1 {
                allocation,
                resource,
                incarnation: authority.incarnation,
                dependency,
            });
        }
        self.committed = true;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<A: RamPageAllocatorV1, const N: usize> Drop for RamBackingPublicationV1<'_, '_, '_, A, N> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        self.claims.clear();
        self.registry.take();
        for allocation in self.pages.drain(..).rev() {
            self.allocator.return_unpublished_infallible(allocation);
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
struct RamGroupExitEntryV1 {
    index: usize,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    allocation: AllocationIdentityV1,
    action: ResGroupExitTerminalAction,
}

/// Full backing census, including RAM that has never been mapped. The mapping
/// registry independently contributes its pins; RES compares the combined
/// count with the actual slot and rejects unaccounted DMA/delegation pins.
/// Aborting preparation changes neither pins nor allocator ownership.
#[must_use = "RAM exit custody must survive until exact physical returns complete"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RamBackingGroupExitV1<'registry, 'res, const N: usize> {
    resources: &'res ResTable<N>,
    registry: Option<MutexGuard<'registry, RamBackingRegistryV1<'res, N>>>,
    entries: Vec<RamGroupExitEntryV1>,
    dependencies: Vec<ResGroupExitDependencyWitnessV1>,
    release_allocations: Vec<AllocationIdentityV1>,
    committed: bool,
    completed: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<'registry, 'res, const N: usize> RamBackingGroupExitV1<'registry, 'res, N> {
    pub(crate) fn prepare(
        resources: &'res ResTable<N>,
        registry: &'registry Mutex<RamBackingRegistryV1<'res, N>>,
        root_members: &[u32],
        retiring_members: &[u32],
        actions: &[ResGroupExitResourceWitness],
        mapping_dependencies: &[ResGroupExitDependencyWitnessV1],
    ) -> Result<Self, ()> {
        let valid_members = |members: &[u32]| {
            !members.is_empty()
                && members.len() <= N
                && members.iter().all(|pid| *pid != 0 && *pid != u32::MAX)
                && members.windows(2).all(|pair| pair[0] < pair[1])
        };
        if !valid_members(root_members)
            || !valid_members(retiring_members)
            || retiring_members
                .iter()
                .any(|pid| root_members.binary_search(pid).is_err())
            || actions.len() > N
            || actions
                .windows(2)
                .any(|pair| pair[0].res.0 >= pair[1].res.0)
            || actions.iter().any(|action| {
                action.res.0 == 0
                    || action.owner == 0
                    || action.owner == u32::MAX
                    || action.generation == 0
            })
            || mapping_dependencies.len() > N
            || mapping_dependencies
                .windows(2)
                .any(|pair| pair[0].res.0 >= pair[1].res.0)
            || mapping_dependencies.iter().any(|witness| {
                witness.res.0 == 0
                    || witness.authority.incarnation == 0
                    || witness.authority.meta.owner == 0
                    || witness.authority.meta.owner == u32::MAX
                    || witness.authority.meta.generation == 0
                    || witness.armed_count == 0
                    || witness.terminal_count > witness.armed_count
            })
        {
            return Err(());
        }
        let registry = registry.try_lock().ok_or(())?;
        if registry.slots.len() > N {
            return Err(());
        }
        let mut entries = Vec::new();
        let mut dependencies = Vec::new();
        dependencies
            .try_reserve_exact(mapping_dependencies.len())
            .map_err(|_| ())?;
        dependencies.extend_from_slice(mapping_dependencies);

        for (index, entry) in registry.slots.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            let authority = resources.authority_snapshot_of(entry.resource).ok_or(())?;
            if entry.resource.ty() != 0
                || entry.resource.payload() == 0
                || entry.allocation.domain() != AllocatorDomainV1::UserPage4K
                || entry.allocation.class() != AllocationClassV1::UserData
                || entry.allocation.byte_len() != 4096
                || entry.allocation.physical_start() != u64::from(entry.resource.payload()) << 12
                || entry.incarnation != authority.incarnation
                || !entry.dependency.belongs_to_table(resources)
                || !entry
                    .dependency
                    .matches_authority_exact(entry.resource, authority)
            {
                return Err(());
            }
            let required = actions
                .binary_search_by_key(&entry.resource.0, |action| action.res.0)
                .ok()
                .map(|index| actions[index]);
            let in_root = root_members.binary_search(&authority.meta.owner).is_ok();
            let retiring = retiring_members
                .binary_search(&authority.meta.owner)
                .is_ok();
            if !in_root && required.is_none() {
                continue;
            }
            let action = if let Some(required) = required {
                if required.owner != authority.meta.owner
                    || required.generation != authority.meta.generation
                {
                    return Err(());
                }
                match required.action {
                    ResGroupExitTerminalAction::Release if retiring => {}
                    ResGroupExitTerminalAction::RetainLocked if !retiring => {}
                    _ => return Err(()),
                }
                required.action
            } else if retiring {
                ResGroupExitTerminalAction::Release
            } else {
                ResGroupExitTerminalAction::RetainLocked
            };
            let releases = action == ResGroupExitTerminalAction::Release;
            if let Some(witness) = dependencies
                .iter_mut()
                .find(|witness| witness.res == entry.resource)
            {
                if witness.authority != authority || (releases && witness.terminal_count != 0) {
                    return Err(());
                }
                witness.armed_count = witness.armed_count.checked_add(1).ok_or(())?;
                if !releases {
                    witness.terminal_count = witness.terminal_count.checked_add(1).ok_or(())?;
                }
            } else {
                if dependencies.len() == N {
                    return Err(());
                }
                dependencies.try_reserve(1).map_err(|_| ())?;
                dependencies.push(ResGroupExitDependencyWitnessV1 {
                    res: entry.resource,
                    authority,
                    armed_count: 1,
                    terminal_count: if releases { 0 } else { 1 },
                });
            }
            // The registry covers all processes. Only a backing selected by
            // this retirement needs journal space, even in a large guest.
            entries.try_reserve(1).map_err(|_| ())?;
            entries.push(RamGroupExitEntryV1 {
                index,
                resource: entry.resource,
                authority,
                allocation: entry.allocation,
                action,
            });
        }
        entries.sort_unstable_by_key(|entry| entry.resource.0);
        dependencies.sort_unstable_by_key(|witness| witness.res.0);
        if entries
            .windows(2)
            .any(|pair| pair[0].resource == pair[1].resource)
            || dependencies
                .windows(2)
                .any(|pair| pair[0].res == pair[1].res)
        {
            return Err(());
        }
        let released = entries
            .iter()
            .filter(|entry| entry.action == ResGroupExitTerminalAction::Release);
        let mut release_allocations = Vec::new();
        release_allocations
            .try_reserve_exact(released.clone().count())
            .map_err(|_| ())?;
        release_allocations.extend(released.map(|entry| entry.allocation));
        Ok(Self {
            resources,
            registry: Some(registry),
            entries,
            dependencies,
            release_allocations,
            committed: false,
            completed: false,
        })
    }

    pub(crate) fn dependency_witnesses(&self) -> &[ResGroupExitDependencyWitnessV1] {
        &self.dependencies
    }

    pub(crate) fn release_allocations(&self) -> &[AllocationIdentityV1] {
        &self.release_allocations
    }

    pub(crate) fn matches_reservation(
        &self,
        reservation: &ResGroupExitReservation<'res, N>,
    ) -> bool {
        let Some(registry) = self.registry.as_ref() else {
            return false;
        };
        !self.committed
            && reservation.belongs_to_table(self.resources)
            && self
                .entries
                .iter()
                .filter(|entry| entry.action == ResGroupExitTerminalAction::Release)
                .map(|entry| entry.allocation)
                .eq(self.release_allocations.iter().copied())
            && self.entries.iter().all(|expected| {
                let Some(entry) = registry.slots.get(expected.index).and_then(Option::as_ref)
                else {
                    return false;
                };
                let Ok(index) = self
                    .dependencies
                    .binary_search_by_key(&expected.resource.0, |w| w.res.0)
                else {
                    return false;
                };
                let dependency = self.dependencies[index];
                entry.resource == expected.resource
                    && entry.allocation == expected.allocation
                    && entry.incarnation == expected.authority.incarnation
                    && dependency.authority == expected.authority
                    && entry
                        .dependency
                        .matches_authority_exact(expected.resource, expected.authority)
                    && reservation.matches_dependency_action_exact(
                        expected.resource,
                        expected.authority,
                        expected.action,
                        dependency.armed_count,
                        dependency.terminal_count,
                    )
            })
    }

    /// Caller has detached or transferred every recorded mapping dependency.
    /// This suffix only retires/rebinds backing pins; allocator returns are
    /// still forbidden until the physical adapter consumes its exact ACK.
    pub(crate) fn commit_dependencies_infallible(
        mut self,
        reservation: &ResGroupExitReservation<'res, N>,
    ) -> Self {
        if !self.matches_reservation(reservation) {
            core::mem::forget(self);
            ram_backing_invariant_fail_stop();
        }
        self.committed = true;
        let registry = self
            .registry
            .as_mut()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        for expected in &self.entries {
            match expected.action {
                ResGroupExitTerminalAction::Release => {
                    drop(
                        registry.slots[expected.index]
                            .take()
                            .unwrap_or_else(|| ram_backing_invariant_fail_stop()),
                    );
                }
                ResGroupExitTerminalAction::RetainLocked => {}
            }
        }
        self
    }

    // Kept private: only the physical-return adapter in this module may close
    // post-terminal custody. Host tests use an explicit allocator-ledger fixture.
    fn finish_after_physical_returns(mut self) {
        if !self.committed {
            core::mem::forget(self);
            ram_backing_invariant_fail_stop();
        }
        self.completed = true;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> Drop for RamBackingGroupExitV1<'_, '_, N> {
    fn drop(&mut self) {
        if self.committed && !self.completed {
            core::mem::forget(self.registry.take());
            core::mem::forget(core::mem::take(&mut self.entries));
            core::mem::forget(core::mem::take(&mut self.release_allocations));
            ram_backing_invariant_fail_stop();
        }
    }
}

#[cold]
#[track_caller]
fn ram_backing_invariant_fail_stop() -> ! {
    #[cfg(test)]
    panic!("RAM backing publication custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MemoryStopReason::RamBacking,
        &[],
    );
}

#[cfg(not(test))]
pub(crate) static RAM_BACKINGS: Mutex<
    RamBackingRegistryV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>,
> = Mutex::new(RamBackingRegistryV1::new());

/// Actual allocator reservations, acquired before RES, for every retiring RAM
/// backing (mapped or not). The MappingLease ACK and RES journal are separate
/// requirements; neither a PFN nor a numeric completion report authorizes free.
#[cfg(all(not(test), target_arch = "aarch64"))]
pub(crate) struct RamGroupExitPhysicalV1 {
    core:
        Option<RamBackingGroupExitV1<'static, 'static, { crate::cap::res_table::RES_TABLE_SIZE }>>,
    returns: Option<crate::arch::aarch64::paging::UserAllocatorReturnBatchV1>,
    root: u64,
    incarnation: u64,
    mapping_reservation_id: Option<u64>,
    initial_pair_second_address_space: Option<(u64, u64)>,
    res_epoch: u64,
    terminal: bool,
    finished: bool,
}

#[cfg(all(not(test), target_arch = "aarch64"))]
pub(crate) struct RamBackingReclaimPermitV1<'a> {
    root: u64,
    incarnation: u64,
    allocations: &'a [AllocationIdentityV1],
}

#[cfg(all(not(test), target_arch = "aarch64"))]
impl RamBackingReclaimPermitV1<'_> {
    pub(crate) fn matches_exact(
        &self,
        returns: &crate::arch::aarch64::paging::UserAllocatorReturnBatchV1,
    ) -> bool {
        returns.matches_exact_binding(self.root, self.incarnation, self.allocations, &[])
    }
}

#[cfg(all(not(test), target_arch = "aarch64"))]
impl RamGroupExitPhysicalV1 {
    pub(crate) fn prepare(
        root: u64,
        incarnation: u64,
        mapping_reservation_id: Option<u64>,
        root_members: &[u32],
        retiring_members: &[u32],
        actions: &[ResGroupExitResourceWitness],
        mapping_dependencies: &[ResGroupExitDependencyWitnessV1],
    ) -> Result<Self, ()> {
        if root == 0 || incarnation == 0 || mapping_reservation_id == Some(0) {
            return Err(());
        }
        let core = RamBackingGroupExitV1::prepare(
            &crate::RES_TABLE,
            &RAM_BACKINGS,
            root_members,
            retiring_members,
            actions,
            mapping_dependencies,
        )?;
        let mut allocations = Vec::new();
        allocations
            .try_reserve_exact(core.release_allocations().len())
            .map_err(|_| ())?;
        allocations.extend_from_slice(core.release_allocations());
        let storage =
            crate::arch::aarch64::paging::prepare_user_allocator_return_batch_binding_owned_exact(
                root,
                incarnation,
                allocations,
                Vec::new(),
            )
            .map_err(|_| ())?;
        let returns =
            crate::arch::aarch64::paging::arm_user_allocator_return_batch_bound_exact(storage)
                .map_err(|_| ())?;
        Ok(Self {
            core: Some(core),
            returns: Some(returns),
            root,
            incarnation,
            mapping_reservation_id,
            initial_pair_second_address_space: None,
            res_epoch: 0,
            terminal: false,
            finished: false,
        })
    }

    pub(crate) fn dependency_witnesses(&self) -> &[ResGroupExitDependencyWitnessV1] {
        self.core
            .as_ref()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop())
            .dependency_witnesses()
    }

    fn returns_match_core(&self) -> bool {
        match (&self.core, &self.returns) {
            (Some(core), Some(returns)) => returns.matches_exact_binding(
                self.root,
                self.incarnation,
                core.release_allocations(),
                &[],
            ),
            _ => false,
        }
    }

    pub(crate) fn matches_reservation(
        &self,
        resources: &ResGroupExitReservation<'static, { crate::cap::res_table::RES_TABLE_SIZE }>,
    ) -> bool {
        !self.terminal
            && !self.finished
            && self.res_epoch == 0
            && self.returns_match_core()
            && self
                .core
                .as_ref()
                .is_some_and(|core| core.matches_reservation(resources))
    }

    pub(crate) fn commit_dependencies_infallible(
        mut self,
        resources: &ResGroupExitReservation<'static, { crate::cap::res_table::RES_TABLE_SIZE }>,
    ) -> Self {
        if !self.matches_reservation(resources) {
            core::mem::forget(self);
            ram_backing_invariant_fail_stop();
        }
        self.res_epoch = resources.epoch();
        self.terminal = true;
        let core = self
            .core
            .take()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        self.core = Some(core.commit_dependencies_infallible(resources));
        self
    }

    pub(crate) fn matches_closed_image_terminal(
        &self,
        root: u64,
        incarnation: u64,
        epoch: u64,
    ) -> bool {
        self.terminal
            && !self.finished
            && self.mapping_reservation_id.is_none()
            && self.initial_pair_second_address_space.is_none()
            && epoch != 0
            && self.res_epoch == epoch
            && self.root == root
            && self.incarnation == incarnation
            && self.returns_match_core()
    }

    pub(crate) fn reclaim_after_closed_image_infallible(
        self,
        completion: &crate::memory::mapping_lease::AddressSpaceRetirementCompletedV1,
        resources: &crate::cap::res_table::ResGroupExitRowsFreedV1<
            '_,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) {
        if self.mapping_reservation_id.is_some()
            || self.initial_pair_second_address_space.is_some()
            || !completion.matches_exact(self.root, self.incarnation)
        {
            core::mem::forget(self);
            ram_backing_invariant_fail_stop();
        }
        self.reclaim_after_quiescence_infallible(resources);
    }

    fn reclaim_after_quiescence_infallible(
        mut self,
        resources: &crate::cap::res_table::ResGroupExitRowsFreedV1<
            '_,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) {
        if !self.terminal
            || self.finished
            || !self.returns_match_core()
            || !resources.matches_reclaim_context(&crate::RES_TABLE, self.res_epoch)
        {
            core::mem::forget(self);
            ram_backing_invariant_fail_stop();
        }
        let core = self
            .core
            .as_ref()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        let permit = RamBackingReclaimPermitV1 {
            root: self.root,
            incarnation: self.incarnation,
            allocations: core.release_allocations(),
        };
        let returns = self
            .returns
            .take()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop());
        crate::arch::aarch64::paging::reclaim_ram_return_batch_infallible(returns, permit);
        self.core
            .take()
            .unwrap_or_else(|| ram_backing_invariant_fail_stop())
            .finish_after_physical_returns();
        self.finished = true;
    }
}

#[cfg(all(not(test), target_arch = "aarch64"))]
impl Drop for RamGroupExitPhysicalV1 {
    fn drop(&mut self) {
        if self.terminal && !self.finished {
            core::mem::forget(self.returns.take());
            core::mem::forget(self.core.take());
            ram_backing_invariant_fail_stop();
        }
        // Reversible abort restores allocator tokens before releasing RAM
        // registry custody. No published allocation or pin is retired here.
        drop(self.returns.take());
        drop(self.core.take());
    }
}

/// The exokernel grant caller has already authenticated T and the destination
/// namespace. This path additionally preserves the exact allocator backing pin;
/// absence selects ordinary non-allocator-owned RAM, never an unpinned retry.
#[cfg(not(test))]
pub(crate) fn transfer_owned_backing_if_present(
    from: u32,
    to: u32,
    cap: crate::cap::Capability,
    authority: ResAuthoritySnapshotV1,
    namespace: abi::namespace::NamespaceId,
    domain: abi::capability::CapabilityDomain,
) -> Result<bool, crate::exo::ExoErr> {
    transfer_owned_backing_in_registry(&RAM_BACKINGS, from, to, cap, authority, namespace, domain)
        .map_err(|error| match error {
            RamBackingTransferErrorV1::Busy => crate::exo::ExoErr::Busy,
            RamBackingTransferErrorV1::Permission => crate::exo::ExoErr::Perm,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RamBackingTransferErrorV1 {
    Busy,
    Permission,
}

/// The production transfer transaction also runs against a local registry in
/// host tests. Authentication and T are checked here before any owner mutation;
/// exact resident-token and destination-generation checks remain in CapTable.
pub(crate) fn transfer_owned_backing_in_registry(
    registry: &Mutex<RamBackingRegistryV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>>,
    from: u32,
    to: u32,
    cap: crate::cap::Capability,
    authority: ResAuthoritySnapshotV1,
    namespace: abi::namespace::NamespaceId,
    domain: abi::capability::CapabilityDomain,
) -> Result<bool, RamBackingTransferErrorV1> {
    use RamBackingTransferErrorV1::{Busy, Permission};
    let resource = ResId::new(cap.res_id);
    if resource.ty() != 0 {
        return Ok(false);
    }
    let mut registry = registry.try_lock().ok_or(Busy)?;
    let Some(entry) = registry
        .slots
        .iter_mut()
        .flatten()
        .find(|entry| entry.resource == resource)
    else {
        return Ok(false);
    };
    if authority.meta.owner != from
        || !crate::cap::Rights::from_bits(cap.rights)
            .is_some_and(|rights| rights.contains(crate::cap::Rights::T))
        || !crate::cap::verify_with_authority(&cap, authority)
        || entry.incarnation != authority.incarnation
        || entry.allocation.physical_start() != u64::from(resource.payload()) << 12
    {
        return Err(Permission);
    }
    let transfer = entry
        .dependency
        .reserve_ram_backing_mutation_exact(resource, authority, Some(to))
        .map_err(|_| Busy)?;
    let publication =
        crate::cap::table::prepare_exact_transfer(from, to, cap, namespace, domain, authority)
            .map_err(|_| Busy)?;
    let committed = publication.commit_with_ram_backing_transfer(transfer);
    drop(committed);
    Ok(true)
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) enum RamCapabilityRemovalV1 {
    Current {
        owner: u32,
        capability: crate::cap::Capability,
    },
    Publication(crate::cap::table::CapTablePublicationIdentityV1),
}

#[cfg(all(target_arch = "aarch64", not(test)))]
struct RamPageReturnV1(Option<crate::arch::aarch64::paging::UserPageReturnReservationV1>);

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Drop for RamPageReturnV1 {
    fn drop(&mut self) {
        if let Some(reservation) = self.0.take() {
            crate::arch::aarch64::paging::abort_user_page_return(reservation);
        }
    }
}

/// The physical-reclaim guard is acquired before the backing registry, RES,
/// CapTable and page pool. Every fallible step precedes RES release; a failed
/// preflight retains the allocation, pin, capability and owner exactly.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn revoke_owned_backing_if_present(
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    removal: RamCapabilityRemovalV1,
) -> Result<bool, crate::exo::ExoErr> {
    use crate::exo::ExoErr;
    if resource.ty() != 0 {
        return Ok(false);
    }
    {
        let registry = RAM_BACKINGS.try_lock().ok_or(ExoErr::Busy)?;
        if !registry
            .slots
            .iter()
            .flatten()
            .any(|entry| entry.resource == resource)
        {
            return Ok(false);
        }
    }
    let physical = u64::from(resource.payload()) << 12;
    crate::memory::mapping_lease::with_physical_reclaim_guard(physical, 4096, || {
        let mut registry = RAM_BACKINGS.try_lock().ok_or(ExoErr::Busy)?;
        let index = registry.slots.iter().position(|slot| slot.as_ref().is_some_and(|entry| entry.resource == resource))
            .ok_or(ExoErr::NotFound)?;
        let entry = registry.slots[index].as_mut().ok_or(ExoErr::NotFound)?;
        if entry.incarnation != authority.incarnation || entry.allocation.physical_start() != physical
            || !entry.dependency.matches_authority_exact(resource, authority)
        { return Err(ExoErr::Perm); }
        let mut allocator_return = RamPageReturnV1(Some(
            crate::arch::aarch64::paging::reserve_user_page_return_exact(entry.allocation, AllocationClassV1::UserData)
                .ok_or(ExoErr::Busy)?,
        ));
        let release = entry.dependency.reserve_ram_backing_mutation_exact(resource, authority, None)
            .map_err(|_| ExoErr::Busy)?;
        let capability_removal = match removal {
            RamCapabilityRemovalV1::Current { owner, capability } => {
                if owner != authority.meta.owner || capability.res_id != resource.0 { return Err(ExoErr::Perm); }
                crate::cap::table::prepare_exact_removal(owner, capability)
            }
            RamCapabilityRemovalV1::Publication(identity) => {
                if identity.owner_pid() != authority.meta.owner || identity.capability().res_id != resource.0 { return Err(ExoErr::Perm); }
                crate::cap::table::prepare_exact_publication_removal(identity)
            }
        }.map_err(|_| ExoErr::Perm)?;
        let released = release.commit_release_with_custody();
        capability_removal.commit();
        // The row is free before the page is: whoever takes the page next
        // claims the row at once.
        drop(released);
        crate::arch::aarch64::paging::commit_user_page_return_without_reclaim_notification_infallible(
            allocator_return.0.take().unwrap_or_else(|| ram_backing_invariant_fail_stop()),
        );
        registry.slots[index].take();
        Ok(true)
    }).map_err(|_| ExoErr::Busy)?
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct AarchRamPageAllocatorV1;

#[cfg(all(target_arch = "aarch64", not(test)))]
impl RamPageAllocatorV1 for AarchRamPageAllocatorV1 {
    fn allocate_contiguous(&mut self, count: usize) -> Result<Vec<AllocationIdentityV1>, ()> {
        crate::arch::aarch64::paging::alloc_user_pages_contiguous_typed(count).map_err(|_| ())
    }
    fn return_unpublished_infallible(&mut self, allocation: AllocationIdentityV1) {
        if !crate::arch::aarch64::paging::free_userhi12_page_exact(allocation) {
            ram_backing_invariant_fail_stop();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::allocator_provenance_core::{
        AllocationOriginV1, AllocationProvenanceLedgerV1,
    };
    use super::*;

    pub(crate) struct Allocator {
        ledger: AllocationProvenanceLedgerV1<0x52414d31>,
        issued: Vec<AllocationIdentityV1>,
        returned: Vec<AllocationIdentityV1>,
        calls: usize,
        base: u64,
    }
    impl Allocator {
        fn new() -> Self {
            Self::at(0x5000_0000)
        }
        pub(crate) fn at(base: u64) -> Self {
            Self {
                ledger: AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K),
                issued: Vec::new(),
                returned: Vec::new(),
                calls: 0,
                base,
            }
        }
        pub(crate) fn assert_all_returned(&self) {
            assert_eq!(self.returned.len(), self.issued.len());
            for identity in &self.issued {
                assert_eq!(
                    self.returned
                        .iter()
                        .filter(|returned| *returned == identity)
                        .count(),
                    1
                );
                assert!(
                    self.ledger
                        .observe_live(identity.physical_start())
                        .is_none()
                );
            }
        }
    }
    impl RamPageAllocatorV1 for Allocator {
        fn allocate_contiguous(&mut self, count: usize) -> Result<Vec<AllocationIdentityV1>, ()> {
            self.calls += 1;
            self.ledger.reserve_fresh_issue_capacity(count).unwrap();
            let pages: Vec<_> = (0..count)
                .map(|ordinal| {
                    self.ledger
                        .issue_fresh(
                            self.base + ordinal as u64 * 4096,
                            AllocationClassV1::UserData,
                            AllocationOriginV1::FreshExtent,
                        )
                        .unwrap()
                        .identity()
                })
                .collect();
            self.issued.extend(pages.iter().copied());
            Ok(pages)
        }
        fn return_unpublished_infallible(&mut self, identity: AllocationIdentityV1) {
            let token = self.ledger.reserve_return_identity(identity).unwrap();
            self.ledger.commit_return_infallible(token);
            self.returned.push(identity);
        }
    }

    pub(crate) fn retire_fixture<const N: usize>(
        registry: &Mutex<RamBackingRegistryV1<'_, N>>,
        allocator: &mut Allocator,
        owner: u32,
    ) {
        let mut state = registry.lock();
        for slot in &mut state.slots {
            let Some(mut entry) = slot.take() else {
                continue;
            };
            entry
                .dependency
                .release_owned_resource_exact(entry.resource, owner)
                .unwrap();
            allocator.return_unpublished_infallible(entry.allocation);
        }
    }

    #[test]
    fn frame_fence_backing_observation_requires_real_table_pin_and_incarnation() {
        let resources = ResTable::<16>::new();
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::new();
        let owner = 0x4771;
        RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, owner, 1)
            .unwrap()
            .commit_with_resident_batch();
        let allocation = allocator.issued[0];
        let resource = ResId::make(0, (allocation.physical_start() >> 12) as u32);
        let authority = resources.authority_snapshot_of(resource).unwrap();
        let pin = resources
            .pin_dependency_authority(resource, authority)
            .unwrap();
        assert_eq!(
            registry
                .lock()
                .owned_backing_for_dependency(&resources, owner, resource, authority, &pin),
            Some(allocation)
        );
        assert_eq!(
            registry.lock().owned_backing_for_dependency(
                &resources,
                owner + 1,
                resource,
                authority,
                &pin
            ),
            None
        );
        let mut stale = authority;
        stale.incarnation += 1;
        assert_eq!(
            registry
                .lock()
                .owned_backing_for_dependency(&resources, owner, resource, stale, &pin),
            None
        );
        let other_table = ResTable::<16>::new();
        assert_eq!(
            registry.lock().owned_backing_for_dependency(
                &other_table,
                owner,
                resource,
                authority,
                &pin
            ),
            None
        );
        drop(pin);
        retire_fixture(&registry, &mut allocator, owner);
        allocator.assert_all_returned();
    }

    #[test]
    fn ram_mapped_pair_combines_both_mapping_pins_with_backing_and_retains_foreign_owner() {
        use crate::cap::res_table::ResGroupExitReservationBegin;
        let resources = ResTable::<16>::new();
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::new();
        let owners = [0x4762, 0x4763];
        let foreign_owner = 0x4764;
        RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, owners[0], 1)
            .unwrap()
            .commit_with_resident_batch();
        allocator.base += 0x10000;
        RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, foreign_owner, 1)
            .unwrap()
            .commit_with_resident_batch();
        let owned = ResId::new((allocator.issued[0].physical_start() >> 12) as u32);
        let foreign = ResId::new((allocator.issued[1].physical_start() >> 12) as u32);
        let owned_authority = resources.authority_snapshot_of(owned).unwrap();
        let foreign_authority = resources.authority_snapshot_of(foreign).unwrap();
        // Actual RES pins represent root 0 and root 1 mapping the same owned
        // page, plus root 1 mapping a page owned by a surviving process.
        let first = resources
            .pin_dependency_authority(owned, owned_authority)
            .unwrap();
        let second = resources
            .pin_dependency_authority(owned, owned_authority)
            .unwrap();
        let borrowed = resources
            .pin_dependency_authority(foreign, foreign_authority)
            .unwrap();
        let external_survivor = resources
            .pin_dependency_authority(foreign, foreign_authority)
            .unwrap();
        let actions = [
            ResGroupExitResourceWitness {
                res: owned,
                owner: owners[0],
                generation: owned_authority.meta.generation,
                action: ResGroupExitTerminalAction::Release,
            },
            ResGroupExitResourceWitness {
                res: foreign,
                owner: foreign_owner,
                generation: foreign_authority.meta.generation,
                action: ResGroupExitTerminalAction::RetainLocked,
            },
        ];
        let mapping = [
            ResGroupExitDependencyWitnessV1 {
                res: owned,
                authority: owned_authority,
                armed_count: 2,
                terminal_count: 0,
            },
            ResGroupExitDependencyWitnessV1 {
                res: foreign,
                authority: foreign_authority,
                armed_count: 2,
                terminal_count: 1,
            },
        ];
        // Omitting root 1's owned-page pin cannot produce a RES reservation.
        let mut missing = mapping;
        missing[0].armed_count = 1;
        let incomplete = RamBackingGroupExitV1::prepare(
            &resources, &registry, &owners, &owners, &actions, &missing,
        )
        .unwrap();
        assert!(
            resources
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &owners,
                    &owners,
                    &actions[1..],
                    incomplete.dependency_witnesses(),
                )
                .is_err()
        );
        drop(incomplete);
        assert!(allocator.returned.is_empty());
        let prepared = RamBackingGroupExitV1::prepare(
            &resources, &registry, &owners, &owners, &actions, &mapping,
        )
        .unwrap();
        assert_eq!(prepared.release_allocations(), &allocator.issued[..1]);
        assert_eq!(prepared.dependency_witnesses()[0].armed_count, 3);
        assert_eq!(prepared.dependency_witnesses()[0].terminal_count, 0);
        assert_eq!(prepared.dependency_witnesses()[1].armed_count, 3);
        assert_eq!(prepared.dependency_witnesses()[1].terminal_count, 2);
        let reservation = match resources
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &owners,
                &owners,
                &actions[1..],
                prepared.dependency_witnesses(),
            )
            .unwrap()
        {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            _ => panic!("fresh mapped pair cannot replay"),
        };
        assert!(prepared.matches_reservation(&reservation));
        assert!(reservation.matches_dependency_action_exact(
            owned,
            owned_authority,
            ResGroupExitTerminalAction::Release,
            3,
            0
        ));
        assert!(!reservation.matches_dependency_action_exact(
            owned,
            foreign_authority,
            ResGroupExitTerminalAction::Release,
            3,
            0
        ));
        assert!(!reservation.matches_dependency_action_exact(
            owned,
            owned_authority,
            ResGroupExitTerminalAction::RetainLocked,
            3,
            0
        ));
        assert!(!reservation.belongs_to_table(&ResTable::<16>::new()));
        for field in 0..5 {
            let mut wrong = owned_authority;
            match field {
                0 => wrong.meta.owner ^= 1,
                1 => wrong.meta.generation ^= 1,
                2 => wrong.meta.key_id ^= 1,
                3 => wrong.meta.expiry ^= 1,
                _ => wrong.incarnation ^= 1,
            }
            assert!(!reservation.matches_dependency_action_exact(
                owned,
                wrong,
                ResGroupExitTerminalAction::Release,
                3,
                0
            ));
        }
        // Host core test only: mapping completion is not fabricated here.
        // Model its already-authorized pin retirement with the actual pins.
        drop(first);
        drop(second);
        drop(borrowed);
        let committed = prepared.commit_dependencies_infallible(&reservation);
        let terminal_epoch = reservation.epoch();
        let terminal = reservation.commit_release_terminal_infallible();
        assert!(
            resources
                .claim_with_publication_custody(owned, foreign_owner)
                .is_err()
        );
        let terminal = terminal.free_rows_before_page_return(&resources, terminal_epoch);
        allocator.return_unpublished_infallible(allocator.issued[0]);
        committed.finish_after_physical_returns();
        let receipt = terminal.finish_for_test();
        assert_eq!(receipt.released, 1);
        assert_eq!(
            resources.authority_snapshot_of(foreign),
            Some(foreign_authority)
        );
        assert_eq!(allocator.returned.len(), 1);
        drop(external_survivor);
        retire_fixture(&registry, &mut allocator, foreign_owner);
        allocator.assert_all_returned();
    }

    #[test]
    fn ram_group_exit_unaccounted_dependency_and_wrong_incarnation_leave_backing_live() {
        let resources = ResTable::<16>::new();
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::new();
        let owner = 0x4765;
        RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, owner, 1)
            .unwrap()
            .commit_with_resident_batch();
        let resource = ResId::new(0x50000);
        let authority = resources.authority_snapshot_of(resource).unwrap();
        let extra_dma_pin = resources
            .pin_dependency_authority(resource, authority)
            .unwrap();
        let prepared =
            RamBackingGroupExitV1::prepare(&resources, &registry, &[owner], &[owner], &[], &[])
                .unwrap();
        assert!(
            resources
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[owner],
                    &[owner],
                    &[],
                    prepared.dependency_witnesses()
                )
                .is_err()
        );
        drop(prepared);
        assert_eq!(resources.authority_snapshot_of(resource), Some(authority));
        assert!(allocator.returned.is_empty());
        drop(extra_dma_pin);
        let wrong = ResAuthoritySnapshotV1 {
            incarnation: authority.incarnation + 1,
            ..authority
        };
        let mapping = [ResGroupExitDependencyWitnessV1 {
            res: resource,
            authority: wrong,
            armed_count: 1,
            terminal_count: 0,
        }];
        assert!(
            RamBackingGroupExitV1::prepare(
                &resources,
                &registry,
                &[owner],
                &[owner],
                &[],
                &mapping
            )
            .is_err()
        );
        let foreign_mapping = [ResGroupExitDependencyWitnessV1 {
            res: resource,
            authority,
            armed_count: 1,
            terminal_count: 1,
        }];
        assert!(
            RamBackingGroupExitV1::prepare(
                &resources,
                &registry,
                &[owner],
                &[owner],
                &[],
                &foreign_mapping
            )
            .is_err()
        );
        assert_eq!(resources.authority_snapshot_of(resource), Some(authority));
        retire_fixture(&registry, &mut allocator, owner);
        allocator.assert_all_returned();
    }

    #[test]
    fn ram_group_exit_rejects_self_consistent_foreign_table_and_changed_terminal_journal() {
        use crate::cap::res_table::ResGroupExitReservationBegin;
        let resources = ResTable::<16>::new();
        let foreign = ResTable::<16>::new();
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::new();
        let owner = 0x4766;
        RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, owner, 1)
            .unwrap()
            .commit_with_resident_batch();
        let resource = ResId::new(0x50000);
        foreign.claim(resource, owner).unwrap();
        let authority = foreign.authority_snapshot_of(resource).unwrap();
        assert_eq!(resources.authority_snapshot_of(resource), Some(authority));
        let foreign_pin = foreign
            .pin_dependency_authority(resource, authority)
            .unwrap();
        assert!(
            RamBackingGroupExitV1::prepare(&foreign, &registry, &[owner], &[owner], &[], &[])
                .is_err()
        );
        let mut prepared =
            RamBackingGroupExitV1::prepare(&resources, &registry, &[owner], &[owner], &[], &[])
                .unwrap();
        let foreign_reservation = match foreign
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                prepared.dependency_witnesses(),
            )
            .unwrap()
        {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            _ => panic!("fresh fixture cannot replay"),
        };
        assert!(!prepared.matches_reservation(&foreign_reservation));
        drop(foreign_reservation);
        drop(foreign_pin);
        let reservation = match resources
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                prepared.dependency_witnesses(),
            )
            .unwrap()
        {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            _ => panic!("fresh fixture cannot replay"),
        };
        assert!(prepared.matches_reservation(&reservation));
        for fault in 0..6 {
            match fault {
                0 => prepared.entries[0].authority.incarnation += 1,
                1 => prepared.entries[0].authority.meta.key_id += 1,
                2 => prepared.entries[0].authority.meta.expiry += 1,
                3 => prepared.entries[0].action = ResGroupExitTerminalAction::RetainLocked,
                4 => prepared.dependencies[0].armed_count += 1,
                5 => prepared.dependencies[0].terminal_count += 1,
                _ => unreachable!(),
            }
            assert!(!prepared.matches_reservation(&reservation));
            prepared.entries[0].authority = authority;
            prepared.entries[0].action = ResGroupExitTerminalAction::Release;
            prepared.dependencies[0].armed_count = 1;
            prepared.dependencies[0].terminal_count = 0;
        }
        drop(reservation);
        drop(prepared);
        assert_eq!(resources.authority_snapshot_of(resource), Some(authority));
        assert!(allocator.returned.is_empty());
        retire_fixture(&registry, &mut allocator, owner);
        allocator.assert_all_returned();
    }

    #[test]
    fn ram_backing_batch_partial_claim_failure_preserves_foreign_owner_and_returns_every_page() {
        for conflict_at in [0, 1, 69] {
            let resources = ResTable::<128>::new();
            let registry = Mutex::new(RamBackingRegistryV1::new());
            let conflict = ResId::new(0x50000 + conflict_at);
            resources.claim(conflict, 0x4761).unwrap();
            let before = resources.authority_snapshot_of(conflict).unwrap();
            let mut allocator = Allocator::new();
            assert!(
                RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, 0x4760, 70)
                    .is_err()
            );
            allocator.assert_all_returned();
            assert_eq!(resources.authority_snapshot_of(conflict), Some(before));
            assert!(registry.lock().slots.is_empty());
        }
    }

    #[test]
    fn ram_backing_batch_bounds_and_registry_contention_do_not_leak_allocations() {
        let resources = ResTable::<16>::new();
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::new();
        for (owner, count) in [
            (0x4760, 0),
            (0x4760, 17),
            (0x4760, 4097),
            (0, 1),
            (u32::MAX, 1),
        ] {
            assert!(
                RamBackingPublicationV1::prepare(
                    &mut allocator,
                    &resources,
                    &registry,
                    owner,
                    count
                )
                .is_err()
            );
        }
        assert_eq!(allocator.calls, 0);
        let guard = registry.lock();
        assert!(
            RamBackingPublicationV1::prepare(&mut allocator, &resources, &registry, 0x4760, 2)
                .is_err()
        );
        assert!(guard.slots.is_empty());
        allocator.assert_all_returned();
    }
}

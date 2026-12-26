//! Actual two-root CPU alias scan. Device protocol and hardware arm/retire
//! authority remain outside memory. A successful scan never grants DMA/BME.
use super::*;
use crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1;
use crate::cap::res_table::{ResAuthoritySnapshotV1, ResDependencyPinV1};
use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocationIdentityV1};
use crate::memory::physical_access::{ActivePhysicalFence, PendingPhysicalFence};
use crate::memory::physical_access_core::Span;

type Pin = ResDependencyPinV1<'static, RES_TABLE_SIZE>;

#[allow(
    dead_code,
    reason = "diagnostic probe resource adapter will supply actual captured Frame pins"
)]
pub(crate) struct OwnedPhysicalFenceFrameV1 {
    resource: BackingResourceWitness,
    allocation: AllocationIdentityV1,
    pin: Pin,
}
#[allow(
    dead_code,
    reason = "diagnostic probe resource adapter will supply actual captured Frame pins"
)]
impl OwnedPhysicalFenceFrameV1 {
    pub(crate) fn capture(
        parent: u32,
        resource: ResId,
        authority: ResAuthoritySnapshotV1,
        captured: &Pin,
    ) -> Result<Self, Errno> {
        let allocation = crate::memory::ram_resource::RAM_BACKINGS
            .try_lock()
            .ok_or(EBUSY)?
            .owned_backing_for_dependency(&crate::RES_TABLE, parent, resource, authority, captured)
            .ok_or(EPERM)?;
        if crate::arch::aarch64::paging::observe_user_page_allocation_exact(allocation).is_none() {
            return Err(EBUSY);
        }
        let pin = crate::RES_TABLE
            .pin_dependency_authority(resource, authority)
            .map_err(|_| EBUSY)?;
        if !pin.matches_authority_exact(resource, authority) {
            return Err(EBUSY);
        }
        Ok(Self {
            resource: BackingResourceWitness::from_authority(resource, authority),
            allocation,
            pin,
        })
    }
    fn physical(&self) -> u64 {
        self.allocation.physical_start()
    }
    fn revalidate(&self) -> bool {
        self.pin.belongs_to_table(&crate::RES_TABLE)
            && self
                .pin
                .matches_authority_exact(self.resource.res_id, self.resource.authority())
            && self.allocation.class() == AllocationClassV1::UserData
            && crate::arch::aarch64::paging::observe_user_page_allocation_exact(self.allocation)
                .is_some()
    }
    fn matches_receipt(&self, receipt: PageBackingReceipt) -> bool {
        receipt.physical == self.physical()
            && receipt.resource == Some(self.resource)
            && receipt.allocator_identity.is_none()
            && receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
            && matches!(receipt.provenance, PageBackingProvenanceV1::Frame)
            && self
                .pin
                .matches_authority_exact(self.resource.res_id, self.resource.authority())
    }
}

#[derive(Clone, Copy)]
struct Participant {
    identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    incarnation: u64,
}

#[allow(
    dead_code,
    reason = "diagnostic probe capture must precede CAP/Runtime custody; caller connection is next"
)]
pub(crate) struct ExactFrameFencePairAuthorityV1 {
    contexts: Option<[PinnedAddressSpaceMutationContextV1; 2]>,
    mutation: Option<crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1>,
    writer_pair: Option<crate::sched::PreparedExecutionUserAccessExclusivePairV1>,
    participants: [Participant; 2],
    parent_pid: u32,
}
#[allow(
    dead_code,
    reason = "diagnostic probe capture must precede CAP/Runtime custody; caller connection is next"
)]
impl ExactFrameFencePairAuthorityV1 {
    pub(crate) fn capture(pids: [u32; 2]) -> Result<Self, Errno> {
        if pids[0] == 0 || pids[1] == 0 || pids[0] == pids[1] {
            return Err(EINVAL);
        }
        let participant = |pid| -> Result<Participant, Errno> {
            let identity =
                crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                    pid,
                )
                .ok_or(EPERM)?;
            let (root, incarnation) =
                crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                    .ok_or(EPERM)?;
            if root != crate::arch::aarch64::paging::ttbr_base(identity.root)
                || root == 0
                || incarnation == 0
                || identity.address_revision == 0
            {
                return Err(EBUSY);
            }
            Ok(Participant {
                identity,
                incarnation,
            })
        };
        let mut participants = [participant(pids[0])?, participant(pids[1])?];
        participants.sort_unstable_by_key(|p| p.identity.root);
        let roots = participants.map(|p| crate::arch::aarch64::paging::ttbr_base(p.identity.root));
        if roots[0] == roots[1] {
            return Err(EBUSY);
        }
        let writer_pair = crate::sched::prepare_execution_user_access_quiescent_exclusive_pair(
            core::array::from_fn(|ordinal| {
                let p = participants[ordinal];
                (
                    p.identity.pid,
                    roots[ordinal],
                    p.incarnation,
                    p.identity.address_revision,
                )
            }),
        )
        .map_err(|_| EBUSY)?;
        let mutation =
            crate::memory::mapping_lease::acquire_deferred_mutation_batch_guard_for_roots_exact_v1(
                roots,
            )
            .map_err(|_| EBUSY)?;
        let context = |ordinal: usize| {
            unsafe {
                crate::arch::aarch64::usermode::context::mutation_context_for_pid_matching_root(
                    participants[ordinal].identity.pid,
                    roots[ordinal],
                )
            }
            .ok_or(EBUSY)
        };
        let contexts = [context(0)?, context(1)?];
        let authority = Self {
            contexts: Some(contexts),
            mutation: Some(mutation),
            writer_pair: Some(writer_pair),
            participants,
            parent_pid: pids[0],
        };
        authority.revalidate().then_some(authority).ok_or(EBUSY)
    }
    fn revalidate(&self) -> bool {
        let Some(contexts) = self.contexts.as_ref() else {
            return false;
        };
        let roots = contexts.each_ref().map(|p| p.context().root_phys());
        self.mutation
            .as_ref()
            .is_some_and(|m| m.revalidate_exact(roots))
            && (0..2).all(|index| {
                let p = self.participants[index];
                let c = &contexts[index];
                c.revalidate()
                && c.pid() == p.identity.pid
                && c.address_revision() == p.identity.address_revision
                && c.context().allocation_seal_is_current()
                && c.context().root_phys()
                    == crate::arch::aarch64::paging::ttbr_base(p.identity.root)
                && crate::memory::mapping_lease::execution_address_identity_for_pid(p.identity.pid)
                    == Some((roots[index], p.incarnation))
                && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                    p.identity.pid,
                ) == Some(p.identity)
                && self.writer_pair.as_ref().is_some_and(|w| {
                    w.matches_exact(
                        p.identity.pid,
                        roots[index],
                        p.incarnation,
                        p.identity.address_revision,
                    )
                })
            })
    }
    /// Bind an authenticated ProcCap to a participant already pinned by this
    /// real pair. A copied identity cannot construct the pair or a fence.
    pub(crate) fn matches_participant(
        &self,
        identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) -> bool {
        self.revalidate() && self.participants.iter().any(|p| p.identity == identity)
    }
    pub(super) fn borrow_endpoint_mmio_member(
        &self,
        target: EndpointMmioTargetV1,
    ) -> Result<EndpointMmioPairMutationBorrowV1<'_>, Errno> {
        if !self.revalidate() {
            return Err(EBUSY);
        }
        let ordinal = self
            .participants
            .iter()
            .position(|participant| {
                let identity = participant.identity;
                identity.pid == target.pid
                    && crate::arch::aarch64::paging::ttbr_base(identity.root) == target.root
                    && identity.address_revision == target.address_revision
                    && participant.incarnation == target.address_space_incarnation
            })
            .ok_or(EPERM)?;
        Ok(EndpointMmioPairMutationBorrowV1 {
            pair: self,
            ordinal,
        })
    }
    pub(crate) fn matches_endpoint_mmio_target(&self, target: EndpointMmioTargetV1) -> bool {
        self.borrow_endpoint_mmio_member(target).is_ok()
    }
    /// The PID selects only an actual participant retained by this real pair.
    pub(crate) fn borrow_endpoint_mmio_member_for_pid(
        &self,
        pid: u32,
    ) -> Result<EndpointMmioPairMutationBorrowV1<'_>, Errno> {
        let participant = self
            .participants
            .iter()
            .find(|p| p.identity.pid == pid)
            .ok_or(EPERM)?;
        self.borrow_endpoint_mmio_member(EndpointMmioTargetV1 {
            pid,
            root: crate::arch::aarch64::paging::ttbr_base(participant.identity.root),
            address_revision: participant.identity.address_revision,
            address_space_incarnation: participant.incarnation,
        })
    }
    pub(crate) fn install(
        self,
        mut frames: Vec<OwnedPhysicalFenceFrameV1>,
    ) -> Result<ActiveFrameFenceV1, Errno> {
        if !self.revalidate()
            || frames.is_empty()
            || frames.len() > abi::iommu_control::MAX_MAP_RUN_PAGES_V2
        {
            return Err(EINVAL);
        }
        frames.sort_unstable_by_key(OwnedPhysicalFenceFrameV1::physical);
        if frames
            .windows(2)
            .any(|pair| pair[0].physical() == pair[1].physical())
            || frames
                .iter()
                .any(|frame| frame.resource.owner != self.parent_pid || !frame.revalidate())
        {
            return Err(EBUSY);
        }
        let mut spans = Vec::new();
        spans.try_reserve_exact(frames.len()).map_err(|_| ENOMEM)?;
        for frame in &frames {
            spans.push(Span::checked(frame.physical(), PAGE_SIZE).ok_or(EINVAL)?);
        }
        let mut pending_owner = PendingFrameFenceV1 {
            fence: None,
            frames,
            pair: Some(self),
        };
        pending_owner.fence = Some(PendingPhysicalFence::prepare(spans).map_err(|_| EBUSY)?);
        // Pending already excludes RX and NC. Never hold the physical mutex
        // while acquiring the outer mapping dependency or ProcMem registries.
        let pair = pending_owner.pair.as_ref().expect("Pending pair owner");
        pair.scan(&pending_owner.frames)?;
        if !pair.revalidate() || pending_owner.frames.iter().any(|f| !f.revalidate()) {
            return Err(EBUSY);
        }
        pending_owner.activate()
    }

    fn scan(&self, frames: &[OwnedPhysicalFenceFrameV1]) -> Result<(), Errno> {
        self.scan_with_cpu_mode(frames, false)
    }
    fn scan_with_cpu_mode(
        &self,
        frames: &[OwnedPhysicalFenceFrameV1],
        readonly: bool,
    ) -> Result<(), Errno> {
        let contexts = self.contexts.as_ref().ok_or(EBUSY)?;
        let mutation = self.mutation.as_ref().ok_or(EBUSY)?;
        for context in contexts {
            for frame in frames {
                crate::arch::aarch64::paging::observe_kernel_ram_aliases_nx_in_pair(
                    context,
                    mutation,
                    frame.physical(),
                    PAGE_SIZE,
                )
                .map_err(|error| {
                    crate::util::arch::trace_internal_rejection_v1(100, &error);
                    EBUSY
                })?;
            }
        }
        crate::proc::with_initial_pair_memory_read(
            contexts,
            mutation,
            |protected, protected_extents| {
                crate::protected_endpoint::initial_export::with_initial_export_memory_pair_read(
                    contexts,
                    mutation,
                    |exports| {
                        self.scan_census(frames, exports, protected, protected_extents, readonly)
                            .map_err(|error| {
                                crate::util::arch::trace_internal_rejection_v1(
                                    error.stage,
                                    &error.counts,
                                );
                            })
                    },
                )
            },
        )
        .map_err(|_| EBUSY)
    }

    fn scan_census(
        &self,
        frames: &[OwnedPhysicalFenceFrameV1],
        exports: [Option<
            crate::protected_endpoint::initial_export::InitialImageExportMemoryReadWitnessV1<'_>,
        >; 2],
        protected: [Option<crate::protected_endpoint::ProtectedEndpointMemoryReadWitnessV1<'_>>; 2],
        protected_extents: &[crate::protected_endpoint::ProtectedEndpointExtentReadWitnessV1<'_>],
        readonly: bool,
    ) -> Result<(), CensusFailureV1> {
        let contexts = self.contexts.as_ref().ok_or(CensusFailureV1::at(216))?;
        for export in exports.iter().flatten() {
            if frames
                .iter()
                .any(|frame| export.overlaps_physical(frame.physical(), PAGE_SIZE))
            {
                return Err(CensusFailureV1::at(200));
            }
        }
        if protected_extents.iter().any(|extent| {
            frames
                .iter()
                .any(|frame| extent.overlaps_physical(frame.physical(), PAGE_SIZE))
        }) {
            return Err(CensusFailureV1::at(234));
        }
        for witness in protected.iter().flatten() {
            if witness.leaf_count().is_none()
                || frames
                    .iter()
                    .any(|frame| witness.overlaps_physical(frame.physical(), PAGE_SIZE))
                || exports
                    .iter()
                    .flatten()
                    .any(|export| witness.overlaps_export(export))
            {
                return Err(CensusFailureV1::at(230));
            }
        }
        let dependencies = MAPPING_RESOURCE_DEPENDENCIES.lock();
        let table = PROC_MEM.lock();
        let pids = self.participants.map(|p| p.identity.pid);
        if pids
            .iter()
            .any(|pid| shared_owner_for_pid(*pid) != *pid || has_shared_aliases(*pid))
        {
            return Err(CensusFailureV1::at(201));
        }
        for dependency in dependencies.iter().filter(|d| {
            frames
                .iter()
                .any(|f| f.resource.res_id == d.resource.res_id)
        }) {
            if !pids.contains(&dependency.pid)
                || !frames.iter().any(|frame| {
                    frame.resource == dependency.resource
                        && dependency.pin.belongs_to_table(&crate::RES_TABLE)
                        && dependency.pin.matches_authority_exact(
                            frame.resource.res_id,
                            frame.resource.authority(),
                        )
                })
            {
                return Err(CensusFailureV1::at(202));
            }
            let record = table
                .slots
                .get(crate::proc::pid_index(dependency.pid))
                .and_then(Option::as_ref)
                .ok_or(CensusFailureV1::at(217))?;
            if record
                .page_backings
                .iter()
                .filter(|receipt| {
                    receipt.va == dependency.va
                        && receipt.resource == Some(dependency.resource)
                        && frames.iter().any(|frame| frame.matches_receipt(**receipt))
                })
                .count()
                != 1
            {
                return Err(CensusFailureV1::at(203));
            }
        }
        for (slot, record) in table
            .slots
            .iter()
            .enumerate()
            .filter_map(|(s, r)| r.as_ref().map(|r| (s, r)))
        {
            for receipt in record.page_backings.iter() {
                if let Some(frame) = frames.iter().find(|f| f.physical() == receipt.physical) {
                    let Some(ordinal) = pids
                        .iter()
                        .position(|pid| crate::proc::pid_index(*pid) == slot)
                    else {
                        return Err(CensusFailureV1::at(204));
                    };
                    if !frame.matches_receipt(*receipt)
                        || dependencies
                            .iter()
                            .filter(|d| {
                                d.pid == pids[ordinal]
                                    && d.va == receipt.va
                                    && d.resource == frame.resource
                            })
                            .count()
                            != 1
                    {
                        return Err(CensusFailureV1::at(205));
                    }
                }
            }
            for block in &record.low_blocks {
                let end = block
                    .phys
                    .checked_add(LOW_USER_BLOCK_SIZE)
                    .ok_or(CensusFailureV1::at(218))?;
                if frames
                    .iter()
                    .any(|frame| frame.physical() >= block.phys && frame.physical() < end)
                {
                    return Err(CensusFailureV1::at(206));
                }
            }
        }
        for ordinal in 0..2 {
            let context = contexts[ordinal].context();
            let record = table
                .slots
                .get(crate::proc::pid_index(pids[ordinal]))
                .and_then(Option::as_ref)
                .ok_or(CensusFailureV1::at(219))?;
            let inventory = unsafe {
                crate::arch::aarch64::paging::inventory_reclaim_user_tables_and_bootinfo_in_context(
                    context,
                )
            }
            .map_err(|_| CensusFailureV1::at(226))?;
            let exported = match exports[ordinal].as_ref() {
                Some(export) => export.leaf_count().ok_or(CensusFailureV1::at(220))?,
                None => 0,
            };
            let protected_count = match protected[ordinal].as_ref() {
                Some(witness) => witness.leaf_count().ok_or(CensusFailureV1::at(231))?,
                None => 0,
            };
            let complete_count = record
                .page_backings
                .len()
                .checked_add(exported)
                .and_then(|count| count.checked_add(protected_count))
                .ok_or(CensusFailureV1::at(221))?;
            if inventory.expected_nonzero_leaf_count() != complete_count {
                return Err(CensusFailureV1 {
                    stage: 207,
                    // Role1=parent, role2=target; counts only, no PID/PA/CAP.
                    counts: [
                        if pids[ordinal] == self.parent_pid {
                            1
                        } else {
                            2
                        },
                        inventory.expected_nonzero_leaf_count(),
                        record.page_backings.len(),
                        exported,
                    ],
                });
            }
            for (index, receipt) in record.page_backings.iter().enumerate() {
                if protected[ordinal]
                    .as_ref()
                    .is_some_and(|w| w.overlaps(receipt.va, receipt.physical, PAGE_SIZE))
                {
                    return Err(CensusFailureV1::at(232));
                }
                if exports[ordinal]
                    .as_ref()
                    .is_some_and(|export| export.overlaps(receipt.va, receipt.physical, PAGE_SIZE))
                {
                    return Err(CensusFailureV1::at(208));
                }
                if record
                    .page_backings
                    .iter()
                    .take(index)
                    .any(|other| other.va == receipt.va)
                {
                    return Err(CensusFailureV1::at(209));
                }
                let descriptor = unsafe {
                    crate::arch::aarch64::paging::inventory_user_page_desc_4k_in_context(
                        context, receipt.va,
                    )
                }
                .map_err(|_| CensusFailureV1::at(227))?
                .ok_or(CensusFailureV1::at(222))?;
                if descriptor & 0x0000_FFFF_FFFF_F000 != receipt.physical {
                    return Err(CensusFailureV1::at(210));
                }
                if frames.iter().any(|f| f.physical() == receipt.physical)
                    && descriptor & crate::arch::aarch64::paging::UXN_PXN
                        != crate::arch::aarch64::paging::UXN_PXN
                {
                    return Err(CensusFailureV1::at(211));
                }
                if readonly
                    && frames.iter().any(|f| f.physical() == receipt.physical)
                    && descriptor & (0b11 << 6) != (0b11 << 6)
                {
                    return Err(CensusFailureV1::at(235));
                }
            }
            let mut low_count = 0usize;
            for block in &record.low_blocks {
                if protected[ordinal]
                    .as_ref()
                    .is_some_and(|w| w.overlaps(block.start, block.phys, LOW_USER_BLOCK_SIZE))
                {
                    return Err(CensusFailureV1::at(233));
                }
                if exports[ordinal].as_ref().is_some_and(|export| {
                    export.overlaps(block.start, block.phys, LOW_USER_BLOCK_SIZE)
                }) {
                    return Err(CensusFailureV1::at(212));
                }
            }
            for index in 0..512u64 {
                let va = index * LOW_USER_BLOCK_SIZE;
                let descriptor = unsafe {
                    crate::arch::aarch64::paging::inventory_low_user_block_desc_in_context(
                        context, va,
                    )
                }
                .map_err(|_| CensusFailureV1::at(228))?;
                if descriptor == 0
                    || unsafe {
                        crate::arch::aarch64::paging::low_user_l2_descriptor_is_owned_table(
                            context, va, descriptor,
                        )
                    }
                    .map_err(|_| CensusFailureV1::at(229))?
                {
                    continue;
                }
                let physical =
                    crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
                        .ok_or(CensusFailureV1::at(223))?;
                if record
                    .low_blocks
                    .iter()
                    .filter(|b| b.start == va && b.phys == physical)
                    .count()
                    != 1
                {
                    return Err(CensusFailureV1::at(213));
                }
                let block = record
                    .low_blocks
                    .iter()
                    .find(|block| block.start == va)
                    .ok_or(CensusFailureV1::at(224))?;
                if crate::arch::aarch64::paging::observe_user_block_allocation(physical)
                    .is_none_or(|observed| observed.identity() != block.allocator_identity)
                {
                    return Err(CensusFailureV1::at(214));
                }
                low_count = low_count.checked_add(1).ok_or(CensusFailureV1::at(225))?;
            }
            if low_count != record.low_blocks.len() {
                return Err(CensusFailureV1::at(215));
            }
        }
        Ok(())
    }
}

// Private observation data, never a receipt or an error-code authority.
struct CensusFailureV1 {
    stage: u32,
    counts: [usize; 4],
}
impl CensusFailureV1 {
    const fn at(stage: u32) -> Self {
        Self {
            stage,
            counts: [0; 4],
        }
    }
}

/// A sealed borrow of a real pair member. The numeric target only selects a
/// participant already held by both actual writer and MappingLease custody.
#[derive(Clone, Copy)]
pub(crate) struct EndpointMmioPairMutationBorrowV1<'pair> {
    pair: &'pair ExactFrameFencePairAuthorityV1,
    ordinal: usize,
}
impl EndpointMmioPairMutationBorrowV1<'_> {
    pub(crate) fn target(&self) -> EndpointMmioTargetV1 {
        let p = self.pair.participants[self.ordinal];
        EndpointMmioTargetV1 {
            pid: p.identity.pid,
            root: crate::arch::aarch64::paging::ttbr_base(p.identity.root),
            address_revision: p.identity.address_revision,
            address_space_incarnation: p.incarnation,
        }
    }
    pub(crate) fn pid(&self) -> u32 {
        self.target().pid
    }
    pub(crate) fn root(&self) -> u64 {
        self.target().root
    }
    pub(super) fn context(&self) -> &crate::arch::aarch64::paging::AddressSpaceMutationContext {
        self.pair
            .contexts
            .as_ref()
            .expect("borrowed live pair contexts")[self.ordinal]
            .context()
    }
    pub(super) fn mutation(&self) -> &dyn MappingMutationAuthority {
        self.pair
            .mutation
            .as_ref()
            .expect("borrowed live pair mutation")
    }
    pub(crate) fn revalidate(&self) -> bool {
        self.pair.revalidate()
    }
    pub(super) fn permits(&self, pid: u32, start: u64, len: u64) -> bool {
        let target = self.target();
        pid == target.pid
            && self.revalidate()
            && self
                .mutation()
                .permits_virtual_mutation(target.root, start, len)
    }
}
impl Drop for ExactFrameFencePairAuthorityV1 {
    fn drop(&mut self) {
        drop(self.contexts.take());
        drop(self.mutation.take());
        drop(self.writer_pair.take());
    }
}

/// Pending row, real Frames and exact roots remain indivisible through cancel
/// and activation. Only known cancellation may release any of these pins.
struct PendingFrameFenceV1 {
    fence: Option<PendingPhysicalFence>,
    frames: Vec<OwnedPhysicalFenceFrameV1>,
    pair: Option<ExactFrameFencePairAuthorityV1>,
}
impl PendingFrameFenceV1 {
    fn retain_all_or_fail_stop(&mut self) -> ! {
        core::mem::forget(core::mem::take(&mut self.frames));
        if let Some(pair) = self.pair.take() {
            core::mem::forget(pair);
        }
        if let Some(fence) = self.fence.take() {
            core::mem::forget(fence);
        }
        page_table_mutation_invariant_fail_stop()
    }
    fn activate(mut self) -> Result<ActiveFrameFenceV1, Errno> {
        let mut active = ActiveFrameFenceV1 {
            fence: None,
            contexts: self
                .pair
                .as_mut()
                .expect("Pending aggregate pair")
                .contexts
                .take(),
            frames: core::mem::take(&mut self.frames),
        };
        if active.contexts.is_none() {
            self.retain_all_or_fail_stop();
        }
        let pending = self.fence.take().expect("Pending aggregate fence");
        let fence = match pending.activate_after_memory_scan() {
            Ok(fence) => fence,
            Err((_error, pending)) => {
                self.fence = Some(pending);
                self.retain_all_or_fail_stop()
            }
        };
        // Active already owns every pin before the registry phase changes.
        // Its Drop retains them on any later host unwind or invariant loss.
        active.fence = Some(fence);
        Ok(active)
    }
}
impl Drop for PendingFrameFenceV1 {
    fn drop(&mut self) {
        if let Some(fence) = self.fence.take() {
            if let Err(fence) = fence.cancel_before_arm() {
                self.fence = Some(fence);
                self.retain_all_or_fail_stop();
            }
        }
        // Physical mutex is released before any pin or outer authority Drop.
        self.frames.clear();
        drop(self.pair.take());
    }
}

#[allow(
    dead_code,
    reason = "probe hardware terminal connection is next; no automatic retire API"
)]
pub(crate) struct ActiveFrameFenceV1 {
    fence: Option<ActivePhysicalFence>,
    contexts: Option<[PinnedAddressSpaceMutationContextV1; 2]>,
    frames: Vec<OwnedPhysicalFenceFrameV1>,
}
impl ActiveFrameFenceV1 {
    /// No CAP/Runtime mutex may be held here. Pending blocks every later RW
    /// publication/cache writeback before actual global alias inspection.
    pub(crate) fn exclude_cpu_writes(
        &mut self,
        pair: &ExactFrameFencePairAuthorityV1,
    ) -> Result<(), Errno> {
        let ctr: u64;
        unsafe {
            core::arch::asm!("mrs {}, ctr_el0",out(reg)ctr,options(nomem,nostack,preserves_flags));
        }
        if (4usize << ((ctr >> 16) & 15)) > PAGE_SIZE as usize {
            return Err(EBUSY);
        }
        if !pair.revalidate() || self.frames.iter().any(|f| !f.revalidate()) {
            return Err(EBUSY);
        }
        let held = self.contexts.as_ref().ok_or(EBUSY)?;
        let fresh = pair.contexts.as_ref().ok_or(EBUSY)?;
        if !fresh.iter().all(|n| {
            held.iter().any(|h| {
                n.context().root_phys() == h.context().root_phys()
                    && n.context().root_allocation_generation()
                        == h.context().root_allocation_generation()
                    && h.revalidate()
            })
        }) {
            return Err(EBUSY);
        }
        self.fence
            .as_mut()
            .ok_or(EBUSY)?
            .reserve_cpu_write_exclusion()
            .map_err(|_| EBUSY)?;
        // Drain pre-RO dirty CPU lines before any device-effect window. Actual
        // N=2 user writers are quiesced; no clean/writeback proof bool is used.
        for frame in &self.frames {
            unsafe {
                crate::arch::aarch64::cpu::cache_clean_invalidate_range(
                    crate::arch::aarch64::phys_to_virt(frame.physical()),
                    PAGE_SIZE as usize,
                );
            }
        }
        if pair.scan_with_cpu_mode(&self.frames, true).is_err()
            || !pair.revalidate()
            || self.frames.iter().any(|f| !f.revalidate())
        {
            self.fence
                .as_mut()
                .unwrap()
                .quarantine_cpu_write_exclusion();
            return Err(EBUSY);
        }
        if self
            .fence
            .as_mut()
            .unwrap()
            .activate_cpu_write_exclusion_after_actual_scan()
            .is_err()
        {
            self.fence
                .as_mut()
                .unwrap()
                .quarantine_cpu_write_exclusion();
            return Err(EBUSY);
        }
        Ok(())
    }
    pub(crate) fn cpu_writes_excluded(&self) -> bool {
        self.fence
            .as_ref()
            .is_some_and(|f| f.is_current() && f.cpu_write_exclusion_is_current())
            && self
                .contexts
                .as_ref()
                .is_some_and(|c| c.iter().all(|c| c.revalidate()))
            && self.frames.iter().all(|f| f.revalidate())
    }
    fn retire_after_hardware_terminal(mut self) -> Result<(), Errno> {
        let fence = self.fence.take().ok_or(EBUSY)?;
        match fence.retire_after_hardware_terminal() {
            Ok(()) => {
                // Registry custody ended before releasing actual root/Frame
                // pins. No physical mutex remains during their Drop.
                self.frames.clear();
                drop(self.contexts.take());
                Ok(())
            }
            Err(fence) => {
                self.fence = Some(fence);
                Err(EBUSY)
            }
        }
    }
    /// Observation of a member of this still-owned actual fence. The returned
    /// PA is data; only a borrow of this owner can authorize a resource suffix.
    pub(crate) fn member_physical(
        &self,
        resource: ResId,
        authority: ResAuthoritySnapshotV1,
    ) -> Option<u64> {
        if !self
            .fence
            .as_ref()
            .is_some_and(ActivePhysicalFence::is_current)
            || !self
                .contexts
                .as_ref()
                .is_some_and(|contexts| contexts.iter().all(|c| c.revalidate()))
            || self.frames.iter().any(|frame| !frame.revalidate())
        {
            return None;
        }
        self.frames
            .iter()
            .find(|frame| {
                frame.resource.res_id == resource && frame.resource.authority() == authority
            })
            .map(OwnedPhysicalFenceFrameV1::physical)
    }
}

/// Memory-only constructor; binds the retirement to the same move-only
/// hardware terminal, rather than exposing a caller-supplied success bool.
pub(crate) struct KnownProbeFenceRetiredV1 {
    identity: (
        core::num::NonZeroU64,
        crate::cap::Capability,
        crate::cap::Capability,
    ),
}
impl KnownProbeFenceRetiredV1 {
    pub(crate) fn matches(
        &self,
        identity: (
            core::num::NonZeroU64,
            crate::cap::Capability,
            crate::cap::Capability,
        ),
    ) -> bool {
        self.identity == identity
    }
}
pub(crate) fn retire_probe_frame_fence_v1(
    mut terminal: crate::iommu::authority::KnownProbeHardwareTerminalV1,
) -> Result<crate::iommu::authority::RetiredProbeV1, Errno> {
    let identity = terminal.retirement_identity();
    terminal
        .take_frame_fence()
        .retire_after_hardware_terminal()?;
    terminal.release_after_fence_retired(KnownProbeFenceRetiredV1 { identity })
}
impl Drop for ActiveFrameFenceV1 {
    fn drop(&mut self) {
        // Keep every pin even on host unwind; quarantine before exposing any
        // later operation. Hardware terminal is required for explicit retire.
        core::mem::forget(core::mem::take(&mut self.frames));
        if let Some(contexts) = self.contexts.take() {
            core::mem::forget(contexts);
        }
        drop(self.fence.take());
    }
}

pub(crate) struct KnownActivationDeviceFenceRetiredV2 {
    request: abi::iommu_activation::DeviceRequest,
}
impl KnownActivationDeviceFenceRetiredV2 {
    pub(crate) fn matches(&self, request: abi::iommu_activation::DeviceRequest) -> bool {
        self.request == request
    }
}
pub(crate) fn retire_activation_device_fence_v2(
    mut terminal: crate::iommu::authority::KnownUnarmedDeviceTerminalV2,
) -> Result<crate::iommu::authority::RetiredActivationDeviceV2, Errno> {
    let request = terminal.retirement_identity();
    terminal
        .take_frame_fence()
        .retire_after_hardware_terminal()?;
    terminal.after_fence_retired(KnownActivationDeviceFenceRetiredV2 { request })
}

//! Unpublished image storage. A loader supplies bytes and final permissions;
//! it never obtains a mapping into either the caller's or the broker's root.

use super::*;
use crate::arch::aarch64::paging;
use crate::memory::allocator_provenance_core::AllocationIdentityV1;
use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;

#[cfg(feature = "image-fill-diagnostic")]
#[path = "aarch64_image_fill_diagnostic.rs"]
pub(crate) mod fill_diagnostic;

#[derive(Clone, Copy)]
struct ImagePageV1 {
    va: u64,
    permissions: u32,
    allocation: AllocationIdentityV1,
}

/// Before finish, user bytes are in exact owned physical pages or exclusive
/// lazy ranges. No leaf is installed until the whole image is staged.
#[must_use = "image pages must be transferred to their unpublished root or discarded"]
pub(crate) struct AarchImageReplacementMemoryBuilderV1 {
    identity: UnpublishedGenerationIdentityV1,
    record: Option<ProcMemRecord>,
    pages: Vec<ImagePageV1>,
    initial_stack: InitialExecStackPages,
    allocations: PageMetadataRows<AllocationIdentityV1>,
    /// Immutable files and private zero spans own no page until first touch.
    lazy_ranges: Vec<UnpublishedImageRange>,
    terminal: bool,
}

include!("unpublished_file_range.rs");

impl AarchImageReplacementMemoryBuilderV1 {
    pub(crate) fn new(identity: UnpublishedGenerationIdentityV1) -> Self {
        Self {
            identity,
            record: Some(ProcMemRecord::new()),
            pages: Vec::new(),
            initial_stack: InitialExecStackPages::default(),
            allocations: PageMetadataRows::new(),
            lazy_ranges: Vec::new(),
            terminal: false,
        }
    }

    pub(crate) fn stage_zero_range(&mut self, address: u64, len: u64) -> Result<(), Errno> {
        self.stage_range(UnpublishedImageRange::Zero { address, len })
    }

    /// Retain `file[range.file_offset..][..range.len]` as the read-only or
    /// read-execute content of `range.target`. The caller resolved `file`
    /// from the public boot archive and matched its length and digest.
    pub(crate) fn stage_file_range(
        &mut self,
        range: &abi::rootfs::InitialImageFileRangeV1,
        file: &'static [u8],
    ) -> Result<(), Errno> {
        self.stage_range(UnpublishedImageRange::File(*range, file))
    }

    fn stage_range(&mut self, range: UnpublishedImageRange) -> Result<(), Errno> {
        if self.terminal {
            return Err(EBUSY);
        }
        let record = self.record.as_ref().ok_or(EBUSY)?;
        stage_unpublished_range(
            &mut self.lazy_ranges,
            range,
            |start, end| {
                paging::is_userhi12_uva(start)
                    && paging::is_userhi12_uva(end - 1)
                    && paging::is_canonical_private_mmap_uva(start)
                    && paging::is_canonical_private_mmap_uva(end - 1)
                    && !(start < paging::BOOTINFO_UVA + LOW_USER_BLOCK_SIZE
                        && paging::BOOTINFO_UVA < end)
            },
            |start, end| record.page_backings.has_va_in(start, end),
        )
    }

    fn staged_page(&self, va: u64) -> Option<&ImagePageV1> {
        // Before finish, the private page journal and its backing receipts are
        // append-only in the same order. The slot locates the independent
        // journal entry; its VA and allocation still have to match.
        let slot = self.record.as_ref()?.page_backings.slot(va)?;
        self.pages.get(slot).filter(|page| page.va == va)
    }

    #[cfg(feature = "image-fill-diagnostic")]
    pub(crate) fn stage_page(&mut self, va: u64, permissions: u32) -> Result<(), Errno> {
        self.stage_page_with_prefix(va, permissions, &[])
    }

    pub(crate) fn stage_page_with_prefix(
        &mut self,
        va: u64,
        permissions: u32,
        prefix: &[u8],
    ) -> Result<(), Errno> {
        let stack_page = permissions == abi::image_replacement::INITIAL_STACK_MAP_RW_V1;
        let permissions = if stack_page {
            PERM_R | PERM_W
        } else {
            permissions
        };
        let next_stack = if stack_page {
            self.initial_stack.with_next(va)?
        } else {
            self.initial_stack
        };
        if prefix.len() > PAGE_SIZE as usize
            || self.terminal
            || va & (PAGE_SIZE - 1) != 0
            || permissions == 0
            || permissions & !7 != 0
            || !paging::is_user_leaf_uva(va)
            // A tagged alias must not bypass the range journal's raw VA keys.
            || (va >= LOW_USER_LIMIT && !paging::is_canonical_private_mmap_uva(va))
            || va.checked_add(PAGE_SIZE).is_none()
            || (va < paging::BOOTINFO_UVA + LOW_USER_BLOCK_SIZE
                && paging::BOOTINFO_UVA < va + PAGE_SIZE)
            || self.lazy_ranges.iter().any(|r| r.overlaps(va, va + PAGE_SIZE))
        {
            return Err(EINVAL);
        }
        // Distinct ELF segments may share the boundary page. Their final
        // permissions must agree; the loader cannot silently widen one page.
        let record = self.record.as_mut().ok_or(EBUSY)?;
        if let Some(slot) = record.page_backings.slot(va) {
            let page = self
                .pages
                .get(slot)
                .filter(|page| page.va == va)
                .ok_or(EBUSY)?;
            if stack_page || self.initial_stack.contains(va) || page.permissions != permissions {
                return Err(EINVAL);
            }
            // Overlapping segments preserve the old suffix on a short write.
            if prefix.is_empty() {
                return Ok(());
            }
            return self.fill(va, prefix);
        }
        if record.page_backings.len() != self.pages.len() {
            return Err(EBUSY);
        }
        self.pages.try_reserve(1).map_err(|_| ENOMEM)?;
        self.allocations.reserve_slots(1).map_err(|_| ENOMEM)?;
        record.reserve_page_backings(1)?;
        let allocation = paging::alloc_user_page_typed_with_prefix(prefix).map_err(|_| ENOMEM)?;
        // Journal ownership precedes every subsequent fallible validation.
        self.allocations.push_reserved(allocation);
        let physical = allocation.physical_start();
        if paging::observe_user_page_allocation(physical)
            .is_none_or(|witness| witness.identity() != allocation)
        {
            return Err(EBUSY);
        }
        // The allocator initialized the prefix and zeroed every remaining byte before journaling.
        if record
            .replace_owned_page_backing_exact(
                va,
                allocation,
                backing_resource_witness,
                paging::observe_user_page_allocation_exact,
            )?
            .is_some()
        {
            return Err(EBUSY);
        }
        self.initial_stack = next_stack;
        self.pages.push(ImagePageV1 {
            va,
            permissions,
            allocation,
        });
        Ok(())
    }

    fn check_staged_backing(&self, page: &ImagePageV1) -> Result<(), Errno> {
        if paging::observe_user_page_allocation_exact(page.allocation)
            .is_none_or(|witness| witness.identity() != page.allocation)
            || self
                .record
                .as_ref()
                .and_then(|record| record.page_backing(page.va))
                .is_none_or(|receipt| {
                    receipt.allocator_identity != Some(page.allocation)
                        || receipt.physical != page.allocation.physical_start()
                        || receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
                })
        {
            return Err(EBUSY);
        }
        Ok(())
    }

    /// Validate the complete destination before the first byte store. This
    /// does not require W in the future EL0 descriptor, and never uses TTBR0.
    pub(crate) fn fill(&mut self, address: u64, bytes: &[u8]) -> Result<(), Errno> {
        if self.terminal {
            return Err(EBUSY);
        }
        let end = address.checked_add(bytes.len() as u64).ok_or(EINVAL)?;
        let mut cursor = address;
        while cursor < end {
            let page_va = cursor & !(PAGE_SIZE - 1);
            let page = self.staged_page(page_va).ok_or(EINVAL)?;
            self.check_staged_backing(page)?;
            cursor = end.min(page_va + PAGE_SIZE);
        }
        cursor = address;
        while cursor < end {
            let page_va = cursor & !(PAGE_SIZE - 1);
            let page = self
                .staged_page(page_va)
                .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
            let offset = (cursor - page_va) as usize;
            let count = (end - cursor).min(PAGE_SIZE - offset as u64) as usize;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add((cursor - address) as usize),
                    paging::phys_to_virt(page.allocation.physical_start()).add(offset),
                    count,
                );
            }
            cursor += count as u64;
        }
        Ok(())
    }

    pub(crate) fn validate_entry_stack(&self, entry: u64, stack: u64) -> Result<(), Errno> {
        if self.terminal
            || entry == 0
            || entry & 3 != 0
            || stack == 0
            || stack & 15 != 0
            || !self.initial_stack.permits_entry(stack)
            || self
                .staged_page(entry & !(PAGE_SIZE - 1))
                .is_none_or(|page| page.permissions & PERM_X == 0)
            || self
                .staged_page((stack - 1) & !(PAGE_SIZE - 1))
                .is_none_or(|page| page.permissions & PERM_W == 0)
        {
            return Err(EINVAL);
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        tables: &mut paging::UnpublishedUserPageTablesOwnerV1,
    ) -> Result<AarchUnpublishedForkMemoryV1, Errno> {
        if self.terminal
            || self.pages.is_empty()
            || self.pages.len() != self.allocations.len()
            || tables.tables().l0_phys != self.identity.root()
            || tables.root_generation() != Some(self.identity.root_generation())
        {
            return Err(EBUSY);
        }
        self.pages.sort_unstable_by_key(|page| page.va);
        let record = self.record.as_mut().ok_or(EBUSY)?;
        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(self.pages.len())
            .map_err(|_| ENOMEM)?;
        for page in &self.pages {
            if paging::observe_user_page_allocation(page.allocation.physical_start())
                .is_none_or(|witness| witness.identity() != page.allocation)
            {
                return Err(EBUSY);
            }
            record.append_sorted_image_area(Vma {
                start: page.va,
                len: PAGE_SIZE as usize,
                prot: page.permissions,
                flags: MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED,
                zero_fill_on_discard: false,
                initial_exec_stack: self.initial_stack.contains(page.va),
                backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
            })?;
            ranges.push((page.va, PAGE_SIZE));
        }
        // First touch supplies bytes. The full ranges join the unpublished
        // record before the successor's private data ceiling is checked.
        for range in &self.lazy_ranges {
            match range {
                UnpublishedImageRange::File(source, file) => {
                    record.install_immutable_image_range(source, file)?;
                }
                UnpublishedImageRange::Zero { address, len } => {
                    record.install_zero_image_range(*address, *len)?;
                }
            }
        }
        // Each allocation is still owned by this unpublished builder, and no
        // leaf exists yet. Clean every executable alias before publishing any.
        unsafe {
            crate::arch::aarch64::cpu::cache_clean_invalidate_icache_ranges(
                self.pages
                    .iter()
                    .filter(|page| page.permissions & PERM_X != 0)
                    .map(|page| {
                        (
                            paging::phys_to_virt(page.allocation.physical_start()) as usize,
                            PAGE_SIZE as usize,
                        )
                    }),
            );
        }
        let mut transaction = tables
            .begin_unpublished_initial_image_mapping_transaction(
                self.identity,
                &ranges,
                self.pages.len(),
            )
            .map_err(image_mapping_errno)?;
        for page in &self.pages {
            transaction
                .stage_userhi_page_exact(
                    page.va,
                    page.allocation.physical_start(),
                    page.permissions,
                    Some(page.allocation),
                )
                .map_err(image_mapping_errno)?;
        }
        transaction.apply().map_err(image_mapping_errno)?;
        let mappings = transaction
            .commit_to_closed_proc_exact()
            .map_err(image_mapping_errno)?;
        let memory = AarchUnpublishedForkMemoryV1 {
            identity: self.identity,
            record: self.record.take(),
            mappings: Some(mappings),
            page_allocations: core::mem::replace(&mut self.allocations, PageMetadataRows::new()),
            block_allocations: Vec::new(),
            external_dependencies: None,
            phase: AarchUnpublishedForkMemoryPhaseV1::Prepared,
        };
        self.pages.clear();
        self.terminal = true;
        Ok(memory)
    }
}

impl Drop for AarchImageReplacementMemoryBuilderV1 {
    fn drop(&mut self) {
        if !self.terminal {
            release_aarch_fork_page_allocations_infallible(&mut self.allocations);
            drop(self.record.take());
            self.pages.clear();
            self.terminal = true;
        }
    }
}

fn image_mapping_errno(error: crate::memory::mapping_lease::MappingLeaseKernelError) -> Errno {
    use crate::memory::mapping_lease::MappingLeaseKernelError;
    match error {
        MappingLeaseKernelError::RangeExhausted => abi::errno::ENOSPC,
        MappingLeaseKernelError::NoMemory => ENOMEM,
        _ => EBUSY,
    }
}

/// Old memory is accounted separately from the successor's PID domains. Only
/// exact allocator-owned leaves enter the return batch; ExternalBorrowed leaves
/// are detached and their dependencies retained through the completed TLBI.
#[must_use = "restore old metadata or retire exactly its old root"]
pub(crate) struct AarchPreparedImageMemoryReplacementV1 {
    old_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    incarnation: u64,
    new_memory: Option<AarchUnpublishedForkMemoryV1>,
    table: Option<MutexGuard<'static, ProcMemTable>>,
    previous: Option<ProcMemRecord>,
    old_paging: Option<crate::arch::aarch64::paging::PreparedImagePagingRetirementV1>,
    /// Pages the loader gave the old image have owner rows. They end with it.
    old_rows: Option<
        crate::memory::page_resource_publication::ReplacedPageRowsV1<'static, RES_TABLE_SIZE>,
    >,
    dependencies: Option<MappingResourceGroupExitCustodyV1>,
    materialized: bool,
    committed: bool,
    terminal: bool,
}

/// Minted only from completed old-image paging reclamation. Neither wire
/// metadata nor a boolean can manufacture this terminal.
pub(crate) struct AarchRetiredImageMemoryTerminalV1 {
    paging: crate::arch::aarch64::paging::ImagePagingRetirementCompletedV1,
}
impl AarchRetiredImageMemoryTerminalV1 {
    pub(crate) fn retains_terminal_old_image_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        incarnation: u64,
    ) -> bool {
        self.paging.matches_exact(identity, incarnation)
    }
}

impl AarchPreparedImageMemoryReplacementV1 {
    pub(crate) unsafe fn prepare(
        memory: AarchUnpublishedForkMemoryV1,
        predecessor: &crate::proc::unpublished_generation::ImageReplacementPredecessorBindingV1<'_>,
        context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
        incarnation: u64,
        mutation: &dyn MappingMutationAuthority,
        site: &core::cell::Cell<abi::image_replacement_observer::PreparationSiteV2>,
    ) -> Result<Self, (Errno, AarchUnpublishedForkMemoryV1)> {
        use abi::image_replacement_observer::PreparationSiteV2 as Site;
        let prepare = (|| {
            site.set(Site::OldMemoryIdentity);
            let (old, successor) = predecessor.identities_exact().ok_or(EBUSY)?;
            let ceiling = private_data_ceiling(old.full_pid());
            if ceiling != u64::MAX
                && memory
                    .record
                    .as_ref()
                    .ok_or(EBUSY)?
                    .private_writable_bytes()
                    > ceiling
            {
                return Err(ENOMEM);
            }
            if old.root() != context.root_phys()
                || successor != memory.identity
                || !memory.revalidate_prepared_exact()
                || memory.external_dependencies.is_some()
                || memory.record.as_ref().is_none_or(|record| {
                    record.page_backings.iter().any(|receipt| {
                        receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
                            || receipt.resource.is_some()
                    })
                })
            {
                return Err(EBUSY);
            }
            site.set(Site::OldMemoryInventory);
            let inventory =
                inventory_last_root_owner_proc_mem(&[old.full_pid()], &[old.full_pid()], &context)
                    .map_err(|_| EBUSY)?;
            // Endpoint MMIO has separate root-bound custody. This initial
            // image exchange does not terminalize or rebind that authority.
            if inventory.record_snapshot.as_ref().is_some_and(|record| {
                record.page_backings.iter().any(|receipt| {
                    matches!(receipt.provenance, PageBackingProvenanceV1::EndpointBar(_))
                })
            }) {
                return Err(EBUSY);
            }
            let plan = inventory.into_plan(context);
            site.set(Site::OldMemoryDependencies);
            let dependencies =
                prepare_mapping_resource_group_exit_custody(&plan).map_err(|_| EBUSY)?;
            site.set(Site::OldMemoryAllocatorBinding);
            let binding = prepare_last_root_allocator_paging_binding_before_res(
                old.root(),
                incarnation,
                &plan.high_pages,
                &plan.low_blocks,
                plan.paging_inventory,
            )
            .map_err(|_| EBUSY)?;
            site.set(Site::OldMemoryPaging);
            let old_paging = unsafe {
                crate::arch::aarch64::paging::prepare_image_paging_retirement_exact(
                    binding,
                    predecessor,
                    mutation,
                )
            }
            .map_err(|(error, _)| image_mapping_errno(error))?;
            site.set(Site::OldMemoryRecord);
            let table = PROC_MEM.try_lock().ok_or(EBUSY)?;
            let index = crate::proc::pid_index(old.full_pid());
            if table.slots.get(index).and_then(Option::as_ref) != plan.record_snapshot.as_ref()
                || PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire) != old.root()
                || PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                    != old.root_generation()
                || !matches!(PROC_MEM_SHARED_OWNER[index].load(Ordering::Acquire), 0)
                || predecessor.identities_exact() != Some((old, successor))
            {
                return Err(EBUSY);
            }
            // Last, because a locked row no longer answers for its page.
            site.set(Site::OldMemoryDependencies);
            let old_rows = crate::memory::page_resource_publication::ReplacedPageRowsV1::lock(
                dependencies
                    .registry
                    .iter()
                    .filter(|dependency| {
                        dependency.pid == old.full_pid()
                            && plan
                                .record_snapshot
                                .as_ref()
                                .and_then(|record| record.page_backing(dependency.va))
                                .is_some_and(|receipt| {
                                    receipt.backing_ownership
                                        == MappingBackingOwnership::UserPagePoolOwned
                                        && receipt.resource == Some(dependency.resource)
                                })
                    })
                    .map(|dependency| {
                        (
                            dependency.resource.res_id,
                            dependency.resource.authority(),
                            &dependency.pin,
                        )
                    }),
            )
            .map_err(|()| EBUSY)?;
            Ok((old, table, old_paging, old_rows, dependencies))
        })();
        match prepare {
            Ok((old_identity, table, old_paging, old_rows, dependencies)) => Ok(Self {
                old_identity,
                incarnation,
                new_memory: Some(memory),
                table: Some(table),
                previous: None,
                old_paging: Some(old_paging),
                old_rows: Some(old_rows),
                dependencies: Some(dependencies),
                materialized: false,
                committed: false,
                terminal: false,
            }),
            Err(error) => Err((error, memory)),
        }
    }

    pub(crate) fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.new_memory
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
            .identity
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        if self.materialized || self.committed {
            page_table_mutation_invariant_fail_stop();
        }
        let memory = self
            .new_memory
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        let index = crate::proc::pid_index(self.old_identity.full_pid());
        let table = self
            .table
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        if memory.phase != AarchUnpublishedForkMemoryPhaseV1::Prepared
            || PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire) != self.old_identity.root()
            || PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                != self.old_identity.root_generation()
        {
            page_table_mutation_invariant_fail_stop();
        }
        self.previous = table.slots[index].take();
        table.slots[index] = memory.record.take();
        PROC_MEM_COHORT_ROOT_GENERATION[index]
            .store(memory.identity.root_generation(), Ordering::Release);
        PROC_MEM_COHORT_ROOT[index].store(memory.identity.root(), Ordering::Release);
        memory.phase = AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem;
        self.materialized = true;
    }

    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
        tables: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        if !self.materialized || self.committed {
            page_table_mutation_invariant_fail_stop();
        }
        self.new_memory
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
            .enter_visible_retained_ownership_infallible(tables);
        self.committed = true;
    }

    pub(crate) fn release_record_guard_after_selector_infallible(&mut self) {
        if !self.committed || self.table.is_none() {
            page_table_mutation_invariant_fail_stop();
        }
        drop(self.table.take());
    }

    pub(crate) fn rollback_before_selector(mut self) -> AarchUnpublishedForkMemoryV1 {
        if self.committed {
            page_table_mutation_invariant_fail_stop();
        }
        // Return reservations must be cancelled before old metadata is visible
        // again. The actual execution/address writers still exclude readers.
        drop(self.old_paging.take());
        if self.materialized {
            let index = crate::proc::pid_index(self.old_identity.full_pid());
            let memory = self
                .new_memory
                .as_mut()
                .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
            let table = self
                .table
                .as_mut()
                .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
            memory.record = table.slots[index].take();
            table.slots[index] = self.previous.take();
            PROC_MEM_COHORT_ROOT_GENERATION[index]
                .store(self.old_identity.root_generation(), Ordering::Release);
            PROC_MEM_COHORT_ROOT[index].store(self.old_identity.root(), Ordering::Release);
            memory.phase = AarchUnpublishedForkMemoryPhaseV1::Prepared;
        }
        drop(self.old_rows.take());
        drop(self.dependencies.take());
        drop(self.table.take());
        self.terminal = true;
        self.new_memory
            .take()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
    }

    pub(crate) fn retire_old_memory_infallible(
        mut self,
        prepared_mapping: &crate::memory::mapping_lease::PreparedImageMappingReplacementV1,
        mapping: &crate::memory::mapping_lease::RetiredImageMappingCustodyV1,
        retired: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
        exclusive: &crate::sched::PreparedExecutionUserAccessExclusiveV1,
        old_address_revision: u64,
    ) -> AarchRetiredImageMemoryTerminalV1 {
        if !self.committed
            || self.table.is_some()
            || !retired.validates_old_tuple(self.old_identity)
        {
            core::mem::forget(self);
            page_table_mutation_invariant_fail_stop();
        }
        let paging = self
            .old_paging
            .take()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        let detached = prepared_mapping.with_retired_old_image_mutation_authority_infallible(
            mapping,
            retired,
            exclusive,
            old_address_revision,
            |mutation| paging.detach_after_selector_infallible(retired, mutation),
        );
        // The successor contains no external dependency entries and cannot run
        // yet. Remove only the old image's exact retained pins after its TLBI,
        // and the owner rows of the pages that go back below: whoever gets one
        // of them next claims its row at once. Rows of pages the image had
        // from elsewhere, and parent allocations, remain untouched.
        let mut old_rows = self
            .old_rows
            .take()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        let mut dependencies = self
            .dependencies
            .take()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        if dependencies.source_pid != self.old_identity.full_pid() {
            core::mem::forget(dependencies);
            page_table_mutation_invariant_fail_stop();
        }
        let mut index = dependencies.registry.len();
        while index != 0 {
            index -= 1;
            if dependencies.registry[index].pid == self.old_identity.full_pid() {
                let ended = dependencies.registry.swap_remove(index);
                old_rows.end_dependency_infallible(ended.resource.res_id, ended.pin);
            }
        }
        if !old_rows.all_released() {
            core::mem::forget(old_rows);
            page_table_mutation_invariant_fail_stop();
        }
        dependencies.terminal = true;
        drop(dependencies);
        drop(self.previous.take());
        let paging = detached.reclaim_infallible();
        if !paging.matches_exact(self.old_identity, self.incarnation) {
            page_table_mutation_invariant_fail_stop();
        }
        self.new_memory
            .take()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
            .finish_runtime_handoff_infallible();
        self.terminal = true;
        AarchRetiredImageMemoryTerminalV1 { paging }
    }
}

impl Drop for AarchPreparedImageMemoryReplacementV1 {
    fn drop(&mut self) {
        if !self.terminal {
            core::mem::forget(self.new_memory.take());
            core::mem::forget(self.table.take());
            core::mem::forget(self.previous.take());
            core::mem::forget(self.old_paging.take());
            core::mem::forget(self.old_rows.take());
            core::mem::forget(self.dependencies.take());
            page_table_mutation_invariant_fail_stop();
        }
    }
}

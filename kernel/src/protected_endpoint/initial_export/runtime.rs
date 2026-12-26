use super::*;
use crate::arch::aarch64::paging::{self, InitialImageExportMappingsOwnerV1};
use crate::cap::res_table::{
    ResContiguousFreshGroupCustodyV1, ResGroupExitDependencyWitnessV1, ResGroupExitReservation,
};
use crate::cap::table::initial_export::{
    InitialImageExportCapOwnerV1, reserve_initial_image_export_caps_exact,
};
use crate::event::tx::initial_image_pair::{
    InitialImageLocalEventPairOwnerV1, prepare_initial_image_local_event_pair,
};
use crate::memory::allocator_provenance_core::AllocationIdentityV1;
use crate::memory::mapping_lease::{
    AddressSpaceLifecycleGuard, InitialImageExportMappingLeaseOwnerV1,
    PreparedInitialImageExportAttachV1,
};
use crate::proc::execution_address_identity::{
    ProcExecutionAddressIdentityPinV1, ProcExecutionAddressIdentityV1,
    ProcExecutionAddressIdentityWriterV1,
};
use crate::sched::execution_retirement::{
    ProductionExecutionCreationAdmissionReservationV1,
    ProductionExecutionCreationAdmissionRetirementV1,
};
use abi::initial_image_export::{
    INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1, INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1,
    INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1, INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1,
    INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1, INITIAL_IMAGE_EXPORT_AUTHORITY_SCALAR_COUNT_V1,
    INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1, INITIAL_IMAGE_EXPORT_VERSION_V1,
    INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1, InitialImageExportAuthorityAnchorV1,
    InitialImageExportAuthorityPageV1, InitialImageExportBootGrantV1,
    InitialImageExportEventProjectionV1, InitialImageExportRegionProjectionV1,
    InitialImageExportRequestV1, InitialImageExportResourceProjectionV1,
    initial_image_export_authority_anchor_bytes_v1, initial_image_export_authority_page_bytes_v1,
    initial_image_export_authority_page_digest_v1, initial_image_export_extent_digest_v1,
    initial_image_export_identity_digest_v1, initial_image_export_local_projection_digest_v1,
    validate_initial_image_export_request_v1,
};
use abi::mapping_lease::MappingLeaseReceiptV1;
use abi::proof::Digest256;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

/// One publication for one VM lifetime. Its tail and pointed-to authority page
/// are immutable after the release store. Active/closed state remains in the
/// existing admission/Proc cells; this anchor never becomes a second lifecycle.
#[repr(C, align(8))]
struct ExportAuthorityAnchorStorageV1 {
    publication: AtomicU64,
    payload: UnsafeCell<[u8; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 - 8]>,
}
// The sole producer owns RESIDENT's mutex and writes before publication. No
// Kernel reader accesses the tail and no subsequent writer is permitted.
unsafe impl Sync for ExportAuthorityAnchorStorageV1 {}

#[used]
#[unsafe(no_mangle)]
static KAGIROI_INITIAL_IMAGE_EXPORT_ANCHOR_V1: ExportAuthorityAnchorStorageV1 =
    ExportAuthorityAnchorStorageV1 {
        publication: AtomicU64::new(0),
        payload: UnsafeCell::new([0; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 - 8]),
    };
const _: () = assert!(core::mem::size_of::<ExportAuthorityAnchorStorageV1>() == 128);

struct ExportExtentV1 {
    allocations: Vec<AllocationIdentityV1>,
    resource: Option<ResContiguousFreshGroupCustodyV1<'static, RES_TABLE_SIZE>>,
}

impl ExportExtentV1 {
    fn allocate(pid: u32, pages: u32) -> Result<Self, ()> {
        let allocations =
            paging::alloc_user_pages_contiguous_typed(pages as usize).map_err(|_| ())?;
        let mut owner = Self {
            allocations,
            resource: None,
        };
        let first = owner.allocations.first().ok_or(())?.physical_start();
        if owner.allocations.len() != pages as usize
            || owner.allocations.iter().enumerate().any(|(i, page)| {
                page.physical_start() != first + i as u64 * 4096
                    || page.byte_len() != 4096
                    || paging::observe_user_page_allocation(page.physical_start())
                        .is_none_or(|current| current.identity() != *page)
            })
        {
            return Err(());
        }
        let base = crate::cap::resid::checked_res_id_v2(0, first >> 12).ok_or(())?;
        owner.resource = Some(
            RES_TABLE
                .claim_fresh_contiguous_group_dependency_authority(base, pages, pid)
                .map_err(|_| ())?,
        );
        // Initial data contains no caller pointers or uninitialised bytes.
        unsafe {
            core::ptr::write_bytes(
                crate::arch::aarch64::phys_to_virt(first),
                0,
                pages as usize * 4096,
            );
        }
        Ok(owner)
    }
}

impl Drop for ExportExtentV1 {
    fn drop(&mut self) {
        drop(self.resource.take());
        while let Some(page) = self.allocations.pop() {
            if !paging::free_userhi12_page_exact(page) {
                fail_stop();
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BundlePhase {
    Hidden,
    VisibleRetained,
    TerminalRetained,
}

#[must_use = "all initial-export effects must remain in one actual creation owner"]
pub(crate) struct PreparedInitialImageExportBundleV1 {
    identity: UnpublishedGenerationIdentityV1,
    address: ProcExecutionAddressIdentityV1,
    grant: InitialImageExportBootGrantV1,
    mapping: Option<InitialImageExportMappingsOwnerV1>,
    lease: Option<InitialImageExportMappingLeaseOwnerV1>,
    caps: Option<InitialImageExportCapOwnerV1>,
    events: Option<InitialImageLocalEventPairOwnerV1>,
    projection: Option<InitialExportProjectionOwnerV1>,
    extents: Vec<ExportExtentV1>,
    phase: BundlePhase,
}

impl Drop for PreparedInitialImageExportBundleV1 {
    fn drop(&mut self) {
        if self.phase != BundlePhase::Hidden || self.lease.is_some() {
            fail_stop();
        }
        // CapSlot rollback requires the RESERVED target table and the actual
        // resources. Unmap before relinquishing any physical extent.
        drop(self.caps.take());
        drop(self.events.take());
        drop(self.projection.take());
        drop(self.mapping.take());
        while let Some(extent) = self.extents.pop() {
            drop(extent);
        }
    }
}

/// This store owns only materialized resources; no lock guard or thread-local
/// reservation crosses CPUs. Its mutex serializes the unique runtime owner.
struct ResidentSlotV1 {
    identity: Option<UnpublishedGenerationIdentityV1>,
    bundle: Option<ManuallyDrop<PreparedInitialImageExportBundleV1>>,
    retiring: bool,
}
// Raw-pointer PhantomData on leaf owners prevents casual transfer. Only the
// complete, materialized bundle moves under this dedicated store's mutex.
unsafe impl Send for ResidentSlotV1 {}
static RESIDENT: crate::sync::Mutex<ResidentSlotV1> = crate::sync::Mutex::new(ResidentSlotV1 {
    identity: None,
    bundle: None,
    retiring: false,
});

/// A borrowed actual mapping owner, never a numeric exclusion or retirement
/// permit. This witness is valid only inside the resident-store callback.
pub(crate) struct InitialImageExportMemoryReadWitnessV1<'a> {
    mapping: &'a InitialImageExportMappingsOwnerV1,
    pinned: &'a crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
    pair: &'a crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
}
impl InitialImageExportMemoryReadWitnessV1<'_> {
    pub(crate) fn leaf_count(&self) -> Option<usize> {
        self.mapping
            .resident_with_pinned_context_and_pair_exact(self.pinned, self.pair)
            .then(|| self.mapping.leaf_ranges().count())
    }
    pub(crate) fn overlaps(&self, va: u64, physical: u64, len: u64) -> bool {
        let Some(va_end) = va.checked_add(len) else {
            return true;
        };
        let Some(physical_end) = physical.checked_add(len) else {
            return true;
        };
        self.mapping.regions().iter().any(|region| {
            (va < region.start_va + region.byte_len && region.start_va < va_end)
                || (physical < region.physical_base + region.byte_len
                    && region.physical_base < physical_end)
        })
    }
    pub(crate) fn overlaps_physical(&self, physical: u64, len: u64) -> bool {
        let Some(end) = physical.checked_add(len) else {
            return true;
        };
        self.mapping.regions().iter().any(|region| {
            physical < region.physical_base + region.byte_len && region.physical_base < end
        })
    }
}

pub(crate) fn with_initial_export_memory_pair_read<R>(
    contexts: &[crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1; 2],
    pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    callback: impl for<'a> FnOnce(
        [Option<InitialImageExportMemoryReadWitnessV1<'a>>; 2],
    ) -> Result<R, ()>,
) -> Result<R, ()> {
    // One acquisition for the whole pair, before dependency/ProcMem census.
    let slot = RESIDENT.lock();
    let mut witnesses = [None, None];
    if let Some(identity) = slot.identity {
        if let Some(index) = contexts
            .iter()
            .position(|context| context.pid() == identity.full_pid())
        {
            let bundle = slot.bundle.as_ref().ok_or(())?;
            let pinned = &contexts[index];
            let mapping = bundle.mapping.as_ref().ok_or(())?;
            let lease = bundle.lease.as_ref().ok_or(())?;
            let projection = bundle.projection.as_ref().ok_or(())?;
            if slot.retiring
                || bundle.phase != BundlePhase::VisibleRetained
                || bundle.identity != identity
                || mapping.generation_identity() != identity
                || bundle.address.pid != pinned.pid()
                || bundle.address.root != pinned.context().root_phys()
                || bundle.address.address_revision != pinned.address_revision()
                || projection.hidden
                || projection.entry.identity != identity
                || !projection.resource_is_current_exact()
                || !pair.retains_initial_export_owner_exact(lease)
                || !mapping.resident_with_pinned_context_and_pair_exact(pinned, pair)
            {
                return Err(());
            }
            witnesses[index] = Some(InitialImageExportMemoryReadWitnessV1 {
                mapping,
                pinned,
                pair,
            });
        }
    }
    callback(witnesses)
}

impl PreparedInitialImageExportBundleV1 {
    pub(crate) fn prepare(
        registration: &mut crate::proc::ProcInitialImageRegistrationReservationV1,
        attach: &mut PreparedInitialImageExportAttachV1,
        creator_pid: u32,
        abort_claim: &ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
        request: &InitialImageExportRequestV1,
        namespace: abi::namespace::NamespaceId,
        creation_input_digest: Digest256,
        base_cap_count: u32,
    ) -> Result<Self, ()> {
        validate_initial_image_export_request_v1(request).map_err(|_| ())?;
        let address = registration.planned_address_identity().ok_or(())?;
        let root_generation = registration
            .unpublished_user_tables_mut()
            .map_err(|_| ())?
            .root_generation()
            .ok_or(())?;
        let identity = UnpublishedGenerationIdentityV1::try_new(
            address.pid,
            address.root,
            root_generation,
            u64::from(address.pid),
        )
        .ok_or(())?;
        let mut owner = Self {
            identity,
            address,
            grant: InitialImageExportBootGrantV1::default(),
            mapping: None,
            lease: None,
            caps: None,
            events: None,
            projection: None,
            extents: Vec::new(),
            phase: BundlePhase::Hidden,
        };
        owner.extents.try_reserve_exact(7).map_err(|_| ())?;
        let mut regions = [InitialImageExportRegionProjectionV1::default(); 7];
        let mut all_allocations = Vec::new();
        all_allocations.try_reserve_exact(134).map_err(|_| ())?;
        for (index, requested) in request.regions.iter().enumerate() {
            let pages = u32::try_from(requested.byte_len / 4096).map_err(|_| ())?;
            let extent = ExportExtentV1::allocate(address.pid, pages)?;
            let resource = extent.resource.as_ref().ok_or(())?;
            let mut region = InitialImageExportRegionProjectionV1 {
                index: index as u16,
                writer_domain: requested.writer_domain,
                guest_perms: requested.guest_perms,
                start_va: requested.start_va,
                byte_len: requested.byte_len,
                allocation_generation: resource.group_authority_epoch(),
                physical_base: extent.allocations[0].physical_start(),
                page_count: pages,
                reserved0: 0,
                extent_digest: Digest256::zero(),
            };
            region.extent_digest = initial_image_export_extent_digest_v1(&region);
            regions[index] = region;
            all_allocations.extend_from_slice(&extent.allocations);
            owner.extents.push(extent);
        }
        owner.mapping = Some(
            paging::prepare_initial_image_export_mappings_v1(
                registration.unpublished_user_tables_mut().map_err(|_| ())?,
                identity,
                &regions,
                &all_allocations,
            )
            .map_err(|_| ())?,
        );
        drop(all_allocations);
        attach
            .attach_export_mappings(owner.mapping.as_ref().ok_or(())?, registration)
            .map_err(|_| ())?;
        let binding = registration
            .borrow_initial_export_cap_table(identity)
            .map_err(|_| ())?;
        let projection =
            InitialImageExportProjectionReservationV1::prepare(&binding, creator_pid, abort_claim)?;
        let events =
            prepare_initial_image_local_event_pair(&binding, request.events).map_err(|_| ())?;
        let event_projections = events.projections_exact().ok_or(())?;
        let cap_owner =
            reserve_initial_image_export_caps_exact(&binding, &projection, &events, namespace)
                .map_err(|_| ())?
                .commit_hidden_infallible();
        let tokens = cap_owner.capabilities();
        owner.caps = Some(cap_owner);
        owner.events = Some(events.materialize_hidden_infallible());
        owner.projection = Some(projection.materialize_hidden_infallible());
        let range = |offset| abi::bootinfo::BootCapRangeV1 { offset, count: 1 };
        let projection_owner = owner.projection.as_ref().ok_or(())?;
        owner.grant = InitialImageExportBootGrantV1 {
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1,
            creator_pid,
            target_full_pid: address.pid,
            target_root: address.root,
            address_revision: address.address_revision,
            address_space_incarnation: attach.incarnation(),
            export_generation: projection_owner.entry.authority.incarnation,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            projection_cap: range(base_cap_count),
            stream_eventtx: range(base_cap_count.checked_add(1).ok_or(())?),
            ack_eventtx: range(base_cap_count.checked_add(2).ok_or(())?),
            event_generations: event_projections.map(|event| u64::from(event.1)),
            creation_input_digest,
            mapping_request: attach.mapping_request().ok_or(())?,
            mapping_receipt: attach.mapping_receipt().ok_or(())?,
            regions,
            ..InitialImageExportBootGrantV1::default()
        };
        owner.grant.export_identity_digest =
            initial_image_export_identity_digest_v1(&owner.grant, &tokens);
        owner.grant.local_projection_digest =
            initial_image_export_local_projection_digest_v1(&owner.grant, &tokens);
        Ok(owner)
    }

    pub(crate) fn grant(&self) -> &InitialImageExportBootGrantV1 {
        &self.grant
    }
    pub(crate) fn capabilities(&self) -> [Capability; 3] {
        self.caps
            .as_ref()
            .unwrap_or_else(|| fail_stop())
            .capabilities()
    }
    pub(crate) fn mappings(&self) -> &InitialImageExportMappingsOwnerV1 {
        self.mapping.as_ref().unwrap_or_else(|| fail_stop())
    }
    pub(crate) fn retain_committed_lease(&mut self, lease: InitialImageExportMappingLeaseOwnerV1) {
        if self.phase != BundlePhase::Hidden || self.lease.is_some() {
            core::mem::forget(lease);
            fail_stop();
        }
        self.lease = Some(lease);
    }

    /// Materialize only immutable ownership facts. Actual tokens remain local
    /// to BootInfo/CapTable; none of their MACs or local projection digest is
    /// present in this page. The final anchor publication happens only after
    /// this bundle has moved into permanent resident custody.
    fn prepare_authority_anchor(
        &self,
        pin: &ProcExecutionAddressIdentityPinV1,
        admission: &ProductionExecutionCreationAdmissionReservationV1,
    ) -> Result<[u8; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1], ()> {
        let grant = &self.grant;
        if self.phase != BundlePhase::Hidden
            || pin.pid() != self.address.pid
            || pin.root() != self.address.root
            || pin.address_revision() != self.address.address_revision
            || !pin.revalidate()
            || !admission.matches_reserved_closed_exact(self.address.pid)
        {
            return Err(());
        }
        let mut kernel_regions =
            grant.regions.iter().enumerate().filter(|(_, region)| {
                region.writer_domain == INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1
            });
        let (index, region) = kernel_regions.next().ok_or(())?;
        let extent = self.extents.get(index).ok_or(())?;
        if kernel_regions.next().is_some()
            || region.byte_len != INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u64
            || extent.allocations.len() != 1
            || extent.allocations[0].physical_start() != region.physical_base
            || extent.resource.is_none()
        {
            return Err(());
        }
        let caps = self.capabilities();
        let page = InitialImageExportAuthorityPageV1 {
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1,
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u16,
            creator_pid: grant.creator_pid,
            target_full_pid: grant.target_full_pid,
            target_root: grant.target_root,
            root_generation: self.identity.root_generation(),
            address_revision: grant.address_revision,
            address_space_incarnation: grant.address_space_incarnation,
            export_generation: grant.export_generation,
            creation_input_digest: grant.creation_input_digest,
            export_identity_digest: grant.export_identity_digest,
            region_count: grant.region_count,
            event_count: grant.event_count,
            scalar_count: INITIAL_IMAGE_EXPORT_AUTHORITY_SCALAR_COUNT_V1,
            projection: InitialImageExportResourceProjectionV1 {
                resource_id: caps[0].res_id,
                rights: caps[0].rights,
            },
            events: core::array::from_fn(|i| InitialImageExportEventProjectionV1 {
                resource_id: caps[i + 1].res_id,
                rights: caps[i + 1].rights,
                generation: grant.event_generations[i],
            }),
            scalar_cells: paging::initial_image_export_observation_addresses_v1(pin, admission)
                .ok_or(())?,
            mapping_request: grant.mapping_request,
            mapping_receipt: grant.mapping_receipt,
            regions: grant.regions,
            ..InitialImageExportAuthorityPageV1::default()
        };
        let bytes = initial_image_export_authority_page_bytes_v1(&page).map_err(|_| ())?;
        let anchor = InitialImageExportAuthorityAnchorV1 {
            publication: INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1,
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1,
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 as u16,
            authority_page_pa: region.physical_base,
            authority_page_len: region.byte_len,
            export_generation: grant.export_generation,
            export_identity_digest: grant.export_identity_digest,
            authority_page_digest: initial_image_export_authority_page_digest_v1(&page)
                .map_err(|_| ())?,
            ..InitialImageExportAuthorityAnchorV1::default()
        };
        let encoded_anchor =
            initial_image_export_authority_anchor_bytes_v1(&anchor).map_err(|_| ())?;
        // The extent is still hidden, Kernel-writer-only, allocator/RES-owned
        // and retained in this bundle. The later anchor release orders this
        // whole immutable page before the host's publication acquire.
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                crate::arch::aarch64::phys_to_virt(region.physical_base),
                bytes.len(),
            );
        }
        Ok(encoded_anchor)
    }

    pub(crate) fn publish_creating_infallible(
        mut self,
        pin: &ProcExecutionAddressIdentityPinV1,
        admission: &ProductionExecutionCreationAdmissionReservationV1,
    ) {
        if self.phase != BundlePhase::Hidden {
            core::mem::forget(self);
            fail_stop();
        }
        let authority_anchor = self
            .prepare_authority_anchor(pin, admission)
            .unwrap_or_else(|_| fail_stop());
        let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
        let permit = InitialImageExportPublicationPermitV1 {
            projection: self.projection.as_ref().unwrap_or_else(|| fail_stop()),
            pin,
            admission,
            identity: self.identity,
            address: self.address,
            receipt: self.grant.mapping_receipt,
        };
        let lease = self.lease.as_ref().unwrap_or_else(|| fail_stop());
        let mutation = lease
            .publication_permit(&lifecycle, &permit)
            .unwrap_or_else(|_| fail_stop());
        self.mapping
            .as_mut()
            .unwrap_or_else(|| fail_stop())
            .mark_visible_retained(pin, &mutation)
            .unwrap_or_else(|_| fail_stop());
        drop(mutation);
        drop(lifecycle);
        self.caps
            .as_mut()
            .unwrap_or_else(|| fail_stop())
            .mark_visible_retained(self.identity)
            .unwrap_or_else(|_| fail_stop());
        self.events
            .as_mut()
            .unwrap_or_else(|| fail_stop())
            .mark_visible_retained(self.identity)
            .unwrap_or_else(|_| fail_stop());
        self.projection
            .as_mut()
            .unwrap_or_else(|| fail_stop())
            .hidden = false;
        self.phase = BundlePhase::VisibleRetained;
        let mut slot = RESIDENT.lock();
        if slot.identity.is_some() || slot.bundle.is_some() || slot.retiring {
            core::mem::forget(self);
            fail_stop();
        }
        slot.identity = Some(self.identity);
        slot.bundle = Some(ManuallyDrop::new(self));
        let anchor = &KAGIROI_INITIAL_IMAGE_EXPORT_ANCHOR_V1;
        if anchor.publication.load(Ordering::Acquire) != 0 {
            fail_stop();
        }
        // RESIDENT retains the complete visible owner before the first
        // publication. No rollback, retirement or second bundle clears or
        // repoints this anchor; existing admission closes host observation.
        unsafe {
            (*anchor.payload.get()).copy_from_slice(&authority_anchor[8..]);
        }
        anchor.publication.store(
            INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1,
            Ordering::Release,
        );
    }
}

pub(crate) struct InitialImageExportPublicationPermitV1<'a> {
    projection: &'a InitialExportProjectionOwnerV1,
    pin: &'a ProcExecutionAddressIdentityPinV1,
    admission: &'a ProductionExecutionCreationAdmissionReservationV1,
    identity: UnpublishedGenerationIdentityV1,
    address: ProcExecutionAddressIdentityV1,
    receipt: MappingLeaseReceiptV1,
}
impl InitialImageExportPublicationPermitV1<'_> {
    pub(crate) fn generation_identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }
    pub(crate) fn address_identity(&self) -> ProcExecutionAddressIdentityV1 {
        self.address
    }
    pub(crate) fn mapping_receipt(&self) -> MappingLeaseReceiptV1 {
        self.receipt
    }
    pub(crate) fn closure_is_current_exact(&self) -> bool {
        self.projection.hidden
            && self.projection.entry.identity == self.identity
            && self.projection.resource_is_current_exact()
            && self.pin.pid() == self.address.pid
            && self.pin.root() == self.address.root
            && self.pin.address_revision() == self.address.address_revision
            && self.pin.revalidate()
            && self
                .admission
                .matches_reserved_closed_exact(self.address.pid)
    }
}

pub(crate) struct InitialImageExportRetirementPermitV1<'a> {
    projection: &'a InitialExportProjectionOwnerV1,
    writer: &'a ProcExecutionAddressIdentityWriterV1,
    admission: &'a ProductionExecutionCreationAdmissionRetirementV1,
    identity: UnpublishedGenerationIdentityV1,
    address: ProcExecutionAddressIdentityV1,
    receipt: MappingLeaseReceiptV1,
    caps: [Capability; 3],
}
impl InitialImageExportRetirementPermitV1<'_> {
    pub(crate) fn generation_identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.identity
    }
    pub(crate) fn address_identity(&self) -> ProcExecutionAddressIdentityV1 {
        self.address
    }
    pub(crate) fn mapping_receipt(&self) -> MappingLeaseReceiptV1 {
        self.receipt
    }
    pub(crate) fn projection_capability(&self) -> Capability {
        self.caps[0]
    }
    pub(crate) fn event_capabilities(&self) -> [Capability; 2] {
        [self.caps[1], self.caps[2]]
    }
    pub(crate) fn closure_is_current_exact(&self) -> bool {
        !self.projection.hidden
            && self.projection.entry.identity == self.identity
            && self.projection.resource_is_current_exact()
            && self
                .writer
                .is_release_writer_bound_identity_exact(self.address)
            && self.admission.matches_closed_exact(self.address.pid)
    }
}

pub(crate) struct InitialImageExportMemoryExclusionV1<'a> {
    mapping: &'a InitialImageExportMappingsOwnerV1,
    permit: InitialImageExportRetirementPermitV1<'a>,
}
impl InitialImageExportMemoryExclusionV1<'_> {
    pub(crate) fn excluded_leaf_count_exact(
        &self,
        context: &paging::AddressSpaceMutationContext,
    ) -> Option<usize> {
        if context.root_phys() != self.permit.address.root
            || !self.permit.closure_is_current_exact()
            || !self
                .mapping
                .resident_with_release_writer_exact(self.permit.writer, context)
        {
            return None;
        }
        Some(self.mapping.leaf_ranges().count())
    }
    pub(crate) fn overlaps_recorded_page(&self, va: u64, physical: u64) -> bool {
        self.mapping.regions().iter().any(|region| {
            (va >= region.start_va && va < region.start_va + region.byte_len)
                || (physical >= region.physical_base
                    && physical < region.physical_base + region.byte_len)
        })
    }
}

#[must_use = "an export retirement must restore the resident owner or retain its backing terminally"]
pub(crate) struct InitialImageExportRuntimeRetirementV1 {
    bundle: Option<ManuallyDrop<PreparedInitialImageExportBundleV1>>,
}

pub(crate) fn begin_initial_export_retirement(
    pid: u32,
    writer: &ProcExecutionAddressIdentityWriterV1,
    admission: &ProductionExecutionCreationAdmissionRetirementV1,
) -> Result<Option<InitialImageExportRuntimeRetirementV1>, ()> {
    let mut slot = RESIDENT.lock();
    if slot
        .identity
        .is_none_or(|identity| identity.full_pid() != pid)
    {
        return Ok(None);
    }
    if slot.retiring {
        return Err(());
    }
    let bundle = slot.bundle.as_ref().ok_or(())?;
    if bundle.phase != BundlePhase::VisibleRetained
        || !writer.is_release_writer_bound_identity_exact(bundle.address)
        || !admission.matches_closed_exact(pid)
    {
        return Err(());
    }
    slot.retiring = true;
    Ok(Some(InitialImageExportRuntimeRetirementV1 {
        bundle: slot.bundle.take(),
    }))
}

impl InitialImageExportRuntimeRetirementV1 {
    fn bundle(&self) -> &PreparedInitialImageExportBundleV1 {
        self.bundle.as_ref().unwrap_or_else(|| fail_stop())
    }
    fn permit<'a>(
        &'a self,
        writer: &'a ProcExecutionAddressIdentityWriterV1,
        admission: &'a ProductionExecutionCreationAdmissionRetirementV1,
    ) -> InitialImageExportRetirementPermitV1<'a> {
        let bundle = self.bundle();
        InitialImageExportRetirementPermitV1 {
            projection: bundle.projection.as_ref().unwrap_or_else(|| fail_stop()),
            writer,
            admission,
            identity: bundle.identity,
            address: bundle.address,
            receipt: bundle.grant.mapping_receipt,
            caps: bundle.capabilities(),
        }
    }
    pub(crate) fn memory_exclusion<'a>(
        &'a self,
        writer: &'a ProcExecutionAddressIdentityWriterV1,
        admission: &'a ProductionExecutionCreationAdmissionRetirementV1,
    ) -> InitialImageExportMemoryExclusionV1<'a> {
        InitialImageExportMemoryExclusionV1 {
            mapping: self.bundle().mappings(),
            permit: self.permit(writer, admission),
        }
    }
    pub(crate) fn append_release_dependencies(
        &self,
        output: &mut Vec<ResGroupExitDependencyWitnessV1>,
    ) -> bool {
        let bundle = self.bundle();
        if !bundle
            .events
            .as_ref()
            .unwrap_or_else(|| fail_stop())
            .append_release_dependencies_exact(bundle.identity, output)
        {
            return false;
        }
        let projection = bundle.projection.as_ref().unwrap_or_else(|| fail_stop());
        let Some(dependency) = projection.pin.sole_release_dependency_exact() else {
            return false;
        };
        if output.try_reserve(1).is_err() {
            return false;
        }
        output.push(dependency);
        for extent in &bundle.extents {
            if !extent
                .resource
                .as_ref()
                .unwrap_or_else(|| fail_stop())
                .append_release_dependencies_exact(output)
            {
                return false;
            }
        }
        true
    }
    pub(crate) fn prepare_cap_terminal(
        &self,
        writer: &ProcExecutionAddressIdentityWriterV1,
        admission: &ProductionExecutionCreationAdmissionRetirementV1,
    ) -> Result<
        crate::cap::table::CapTableGenerationTerminalSealV1<1>,
        crate::cap::table::CapTableError,
    > {
        self.bundle()
            .caps
            .as_ref()
            .unwrap_or_else(|| fail_stop())
            .prepare_generation_terminal_exact(&self.permit(writer, admission))
    }

    /// Called only after all fallible terminal reservations succeed and before
    /// ordinary root teardown. No export PFN enters the root return journal.
    pub(crate) fn unmap_for_root_teardown(
        &mut self,
        lifecycle: &AddressSpaceLifecycleGuard,
        writer: &ProcExecutionAddressIdentityWriterV1,
        admission: &ProductionExecutionCreationAdmissionRetirementV1,
        resources: &ResGroupExitReservation<'static, RES_TABLE_SIZE>,
        events: &crate::event::tx::EventTxGroupTerminalSealV1<1>,
    ) -> Result<crate::memory::mapping_lease::PreparedInitialImageExportTeardownV1, ()> {
        let bundle = self.bundle.as_mut().unwrap_or_else(|| fail_stop());
        let bundle: &mut PreparedInitialImageExportBundleV1 = bundle;
        let caps = bundle.capabilities();
        let projection = bundle.projection.as_ref().unwrap_or_else(|| fail_stop());
        let permit = InitialImageExportRetirementPermitV1 {
            projection,
            writer,
            admission,
            identity: bundle.identity,
            address: bundle.address,
            receipt: bundle.grant.mapping_receipt,
            caps,
        };
        if !permit.closure_is_current_exact()
            || !bundle
                .events
                .as_ref()
                .unwrap_or_else(|| fail_stop())
                .resident_in_group_exact(bundle.identity, resources, events)
            || !projection
                .pin
                .sole_release_reservation_matches_exact(resources)
            || bundle.extents.iter().any(|extent| {
                !extent
                    .resource
                    .as_ref()
                    .unwrap_or_else(|| fail_stop())
                    .for_each_reserved_authority_tuple_exact(resources, |_| {})
            })
        {
            return Err(());
        }
        let lease = bundle.lease.as_mut().unwrap_or_else(|| fail_stop());
        let prepared_teardown = lease.prepare_teardown(lifecycle, &permit).map_err(|_| ())?;
        let mapping = bundle.mapping.as_mut().unwrap_or_else(|| fail_stop());
        let mutation = lease
            .retirement_permit(lifecycle, &permit)
            .map_err(|_| ())?;
        let completion = mapping.retire_with_release_writer(writer, &mutation);
        drop(mutation);
        lease
            .finish_retirement(lifecycle, &permit, mapping, completion)
            .unwrap_or_else(|_| fail_stop());
        bundle
            .events
            .take()
            .unwrap_or_else(|| fail_stop())
            .retire_in_group_infallible(bundle.identity, resources, events);
        let mut projection = bundle.projection.take().unwrap_or_else(|| fail_stop());
        let pin = unsafe { ManuallyDrop::take(&mut projection.pin) };
        pin.retire_dependency_in_group_infallible(resources);
        core::mem::forget(projection);
        for extent in &mut bundle.extents {
            let mut resource = extent.resource.take().unwrap_or_else(|| fail_stop());
            resource.retire_dependencies_in_group_infallible(resources);
            core::mem::forget(resource);
        }
        bundle.phase = BundlePhase::TerminalRetained;
        Ok(prepared_teardown)
    }

    pub(crate) fn retain_terminal_infallible(mut self) {
        let bundle = self.bundle.take().unwrap_or_else(|| fail_stop());
        if bundle.phase != BundlePhase::TerminalRetained {
            core::mem::forget(bundle);
            fail_stop();
        }
        let mut slot = RESIDENT.lock();
        if slot.identity != Some(bundle.identity) || slot.bundle.is_some() || !slot.retiring {
            core::mem::forget(bundle);
            fail_stop();
        }
        slot.bundle = Some(bundle);
        slot.retiring = false;
        // Both successful terminal and quarantine retain the actual physical
        // allocations until VM destruction. No host acknowledgement frees them.
    }
}

impl Drop for InitialImageExportRuntimeRetirementV1 {
    fn drop(&mut self) {
        let Some(bundle) = self.bundle.take() else {
            return;
        };
        if bundle.phase != BundlePhase::VisibleRetained {
            core::mem::forget(bundle);
            fail_stop();
        }
        let mut slot = RESIDENT.lock();
        if slot.identity != Some(bundle.identity) || slot.bundle.is_some() || !slot.retiring {
            core::mem::forget(bundle);
            fail_stop();
        }
        slot.bundle = Some(bundle);
        slot.retiring = false;
    }
}

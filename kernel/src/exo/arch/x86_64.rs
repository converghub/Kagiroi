use crate::cap::res_table::{
    ClaimDispositionV1, ClaimExistingErrorV1, RES_TABLE, ResClaimPublicationCustodyV1,
};
use crate::cap::resid::ResId;
use crate::cap::table::{self, CapSnapshot};
use crate::cap::{Capability, Rights, make_mac};
use crate::storage::{DISPLAYOS_PID, NETWORKOS_PID, ORCHESTRATOROS_PID, STORAGEOS_PID};
use crate::sync::Mutex;
use abi::capability::CapabilityDomain;
use bitflags::bitflags;
use x86_64::instructions::port::Port;
use x86_64::structures::paging::{Page, PageSize, PageTableFlags, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

// Mapper trace: expands to nothing.
macro_rules! map_trace {
    ($($arg:tt)*) => {};
}

pub(crate) use map_trace;

macro_rules! fb_trace {
    ($($arg:tt)*) => {};
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExoErr {
    Busy,
    Perm,
    Access,
    NotFound,
}

bitflags! {
    #[derive(Default, Copy, Clone)]
    pub struct Perm: u32 {
        const R = 1 << 0;
        const W = 1 << 1;
        const X = 1 << 2;
        /// Uncacheable (UC) mapping hint; set PCD|PWT on the mapped leaf.
        const UC = 1 << 3;
    }
}

impl Perm {
    pub(crate) fn to_rights(self) -> Rights {
        let mut r = Rights::empty();
        if self.contains(Perm::R) {
            r |= Rights::R;
        }
        if self.contains(Perm::W) {
            r |= Rights::W;
        }
        if self.contains(Perm::X) {
            r |= Rights::X;
        }
        r
    }
}

#[must_use = "claim publication must remain hidden until user copyout succeeds"]
pub(crate) struct ExoClaimPublicationV1 {
    capability: Capability,
    disposition: ClaimDispositionV1,
    custody: ExoClaimPublicationCustodyV1,
}

enum ExoClaimPublicationCustodyV1 {
    Fresh {
        // Hidden CapTable reservation drops before RES custody, so every abort
        // is CapTable mutation-zero followed by exact RES owner restoration.
        publication: crate::cap::table::CapTableHiddenPublicationReservationV1,
        resource: ResClaimPublicationCustodyV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>,
    },
    AlreadyOwned {
        // Field order releases CAP_TABLES before the RES read pin.
        observation: crate::cap::table::CapTableExactClaimObservationV1,
        resource: crate::cap::res_table::ResOwnerReadPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    },
}

impl ExoClaimPublicationV1 {
    pub(crate) const fn receipt(&self) -> abi::capability::ClaimReceiptV1 {
        let disposition = match self.disposition {
            ClaimDispositionV1::NewlyAcquired => abi::capability::ClaimDispositionV1::NewlyAcquired,
            ClaimDispositionV1::AlreadyOwnedByCaller => {
                abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller
            }
        };
        abi::capability::ClaimReceiptV1::new(self.capability, disposition)
    }

    pub(crate) fn commit(self) {
        match self.custody {
            ExoClaimPublicationCustodyV1::Fresh {
                publication,
                resource,
            } => publication.commit_infallible_with_resource_claim(resource),
            ExoClaimPublicationCustodyV1::AlreadyOwned {
                observation,
                resource,
            } => {
                // Observation is mutation-zero. Releasing both pins after a
                // successful copyout is the complete commit operation.
                drop(observation);
                drop(resource);
            }
        }
    }
}

pub(crate) fn prepare_exo_claim_publication(
    res: ResId,
    pid: u32,
    rights: Rights,
) -> Result<ExoClaimPublicationV1, ExoErr> {
    let binding = crate::namespace::binding_or_unbound(pid);
    let (expected_namespace, expected_domain) =
        match abi::capability::claim_scope_class_v1(res.ty()) {
            abi::capability::ClaimScopeClassV1::GenericFs => {
                (binding.fs, CapabilityDomain::GENERIC)
            }
            abi::capability::ClaimScopeClassV1::Pid => (binding.pid, CapabilityDomain::PID),
            abi::capability::ClaimScopeClassV1::NotObservable => return Err(ExoErr::Perm),
        };

    // Observation precedes the generic-mint deny boundary. Kernel-minted
    // resources may be observed only when their exact token already resides in
    // this process; absence never reopens their typed allocator namespace.
    if let Some(authority) = RES_TABLE.authority_snapshot_of(res) {
        if authority.meta.owner != pid {
            return Err(ExoErr::Perm);
        }
        let resource = RES_TABLE
            .pin_authority(res, authority)
            .map_err(|_| ExoErr::Busy)?;
        let observation = table::pin_exact_claim_observation(
            pid,
            res,
            rights.bits(),
            expected_namespace,
            expected_domain,
            authority,
        )
        .ok_or(ExoErr::Perm)?;
        let capability = observation.capability();
        return Ok(ExoClaimPublicationV1 {
            capability,
            disposition: ClaimDispositionV1::AlreadyOwnedByCaller,
            custody: ExoClaimPublicationCustodyV1::AlreadyOwned {
                observation,
                resource,
            },
        });
    }

    if crate::cap::resid::generic_claim_is_unconditionally_denied(res) {
        return Err(ExoErr::Perm);
    }
    // Fresh claims require their rollback authority before any RES or CapTable
    // mutation. Already-owned observation above never needs revoke.
    if !rights.contains(Rights::S) {
        return Err(ExoErr::Perm);
    }
    let custody = if res.ty() <= 3 {
        RES_TABLE
            .claim_existing_with_publication_custody(res, pid)
            .map_err(|error| match error {
                ClaimExistingErrorV1::NotFound | ClaimExistingErrorV1::Conflict(_) => ExoErr::Perm,
                ClaimExistingErrorV1::Unavailable => ExoErr::Busy,
            })?
    } else {
        RES_TABLE
            .claim_with_publication_custody(res, pid)
            .map_err(|error| match error {
                crate::cap::res_table::ClaimError::Conflict(_) => ExoErr::Perm,
                crate::cap::res_table::ClaimError::TableFull
                | crate::cap::res_table::ClaimError::Fenced => ExoErr::Busy,
            })?
    };
    if custody.disposition() != ClaimDispositionV1::NewlyAcquired {
        // Same-owner claims were handled by exact resident observation. A RES
        // owner without the requested resident CapSlot is an inconsistent
        // state, never permission to repair or replace it implicitly.
        return Err(ExoErr::Perm);
    }
    let mac = make_mac(res.0, rights.bits());
    let cap = Capability {
        res_id: res.0,
        rights: rights.bits(),
        mac,
    };
    let publication = crate::cap::table::reserve_hidden_publication(
        pid,
        cap,
        expected_namespace,
        expected_domain,
        true,
    )
    .map_err(|_| ExoErr::Busy)?;
    Ok(ExoClaimPublicationV1 {
        capability: cap,
        disposition: ClaimDispositionV1::NewlyAcquired,
        custody: ExoClaimPublicationCustodyV1::Fresh {
            publication,
            resource: custody,
        },
    })
}

pub fn exo_grant(
    to_pid: u32,
    cap: &Capability,
    from_pid: u32,
    domain: CapabilityDomain,
) -> Result<(), ExoErr> {
    let publication = exo_grant_with_publication_custody(to_pid, cap, from_pid, domain, false)?;
    if let Some(publication) = publication {
        publication.commit().map_err(|_| ExoErr::Busy)?;
    }
    Ok(())
}

pub(crate) fn exo_grant_with_publication_custody(
    to_pid: u32,
    cap: &Capability,
    from_pid: u32,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<Option<crate::cap::table::CapDelegationPublicationCustodyV1>, ExoErr> {
    let res = ResId::new(cap.res_id);
    if abi::capability::typed_resource_generic_operation_denied_v2(res.ty()) {
        return Err(ExoErr::Perm);
    }
    let resource_authority = RES_TABLE.authority_snapshot_of(res).ok_or(ExoErr::Perm)?;
    let resource_meta = resource_authority.meta;
    if !crate::cap::verify_with_authority(cap, resource_authority) {
        return Err(ExoErr::Perm);
    }
    let Some(rights) = Rights::from_bits(cap.rights) else {
        return Err(ExoErr::Perm);
    };
    if !(rights.contains(Rights::T) || rights.contains(Rights::D)) {
        return Err(ExoErr::Perm);
    }
    let binding = crate::namespace::binding_or_unbound(to_pid);
    use abi::namespace::NamespaceId;
    let namespace = if let Some(libos_id) = domain.libos_id() {
        let ns = NamespaceId::new(libos_id as u32);
        if binding.fs != ns {
            return Err(ExoErr::Perm);
        }
        ns
    } else {
        match domain {
            CapabilityDomain::GENERIC | CapabilityDomain::FS => binding.fs,
            CapabilityDomain::NET => binding.net,
            CapabilityDomain::PID => binding.pid,
            _ => return Err(ExoErr::Perm),
        }
    };
    if rights.contains(Rights::T) {
        if resource_meta.owner != from_pid {
            return Err(ExoErr::Perm);
        }
        if crate::memory::ram_resource::transfer_owned_backing_if_present(
            from_pid,
            to_pid,
            *cap,
            resource_authority,
            namespace,
            domain,
        )? {
            return Ok(None);
        }
        let resource_transfer = RES_TABLE
            .reserve_authority_transfer(res, resource_authority, to_pid)
            .map_err(|_| ExoErr::Busy)?;
        if !resource_transfer.matches_authority_exact(res, resource_authority) {
            return Err(ExoErr::Perm);
        }
        let capability_transfer = crate::cap::table::prepare_exact_transfer(
            from_pid,
            to_pid,
            *cap,
            namespace,
            domain,
            resource_authority,
        )
        .map_err(|_| ExoErr::Busy)?;
        let committed = capability_transfer.commit_with_resource_transfer(resource_transfer);
        drop(committed);
        Ok(None)
    } else if rights.contains(Rights::D) {
        let resource_pin = RES_TABLE
            .pin_authority(res, resource_authority)
            .map_err(|_| ExoErr::Busy)?;
        if !resource_pin.matches_authority_exact(res, resource_authority) {
            return Err(ExoErr::Perm);
        }
        let publication = crate::cap::table::delegate_exact_with_publication_custody(
            from_pid,
            to_pid,
            *cap,
            namespace,
            domain,
            require_vacant_resource,
        )
        .map_err(|_| ExoErr::Busy)?;
        Ok(Some(
            crate::cap::table::CapDelegationPublicationCustodyV1::new(publication, resource_pin),
        ))
    } else {
        Err(ExoErr::Perm)
    }
}

/// Release a resource owned by `pid` without involving the abort handshake.
///
/// This exact-owner path closes rollback for a fresh claim only when its
/// resident token carries CAP_S. Generic and typed identities share the same
/// release fence; no resource class bypasses rollback authority.
pub fn exo_revoke_self(cap: &Capability, pid: u32) -> Result<(), ExoErr> {
    let res = ResId::new(cap.res_id);
    if abi::capability::typed_resource_generic_operation_denied_v2(res.ty()) {
        return Err(ExoErr::Perm);
    }
    let authority = RES_TABLE.authority_snapshot_of(res).ok_or(ExoErr::Perm)?;
    if !crate::cap::verify_with_authority(cap, authority) {
        return Err(ExoErr::Perm);
    }
    let Some(rights) = Rights::from_bits(cap.rights) else {
        return Err(ExoErr::Perm);
    };
    if !rights.contains(Rights::S) {
        return Err(ExoErr::Perm);
    }
    if !crate::cap::table::contains_exact(pid, *cap) {
        return Err(ExoErr::Perm);
    }
    match RES_TABLE.owner_of(res) {
        Some(owner) if owner == pid => {}
        _ => return Err(ExoErr::NotFound),
    }
    release_owned_resource_for_revoke(res, pid, *cap, authority)
}

pub(crate) fn release_owned_resource_publication(
    res: ResId,
    pid: u32,
    identity: crate::cap::table::CapTablePublicationIdentityV1,
) -> Result<(), ExoErr> {
    if identity.owner_pid() != pid || identity.capability().res_id != res.0 {
        return Err(ExoErr::Perm);
    }
    let authority = RES_TABLE
        .authority_snapshot_of(res)
        .ok_or(ExoErr::NotFound)?;
    if !crate::cap::verify_with_authority(&identity.capability(), authority) {
        return Err(ExoErr::Perm);
    }
    let guard = RES_TABLE
        .reserve_authority(res, authority)
        .map_err(|_| ExoErr::NotFound)?;
    let capability_removal =
        crate::cap::table::prepare_exact_publication_removal(identity).map_err(|_| ExoErr::Perm)?;
    let release_custody = release_owned_resource_with_guard(res, pid, authority, guard)?;
    capability_removal.commit();
    drop(release_custody);
    Ok(())
}

type RevokeResourceGuard =
    crate::cap::res_table::ResGenerationGuard<'static, { crate::cap::res_table::RES_TABLE_SIZE }>;
type RevokeReleaseCustody = crate::cap::res_table::ResCommittedReleaseGuard<
    'static,
    { crate::cap::res_table::RES_TABLE_SIZE },
>;

fn release_owned_resource_for_revoke(
    res: ResId,
    pid: u32,
    cap: Capability,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<(), ExoErr> {
    let guard = RES_TABLE
        .reserve_authority(res, authority)
        .map_err(|_| ExoErr::NotFound)?;
    let capability_removal =
        crate::cap::table::prepare_exact_removal(pid, cap).map_err(|_| ExoErr::Perm)?;
    let release_custody = release_owned_resource_with_guard(res, pid, authority, guard)?;
    capability_removal.commit();
    drop(release_custody);
    Ok(())
}

fn release_owned_resource_with_guard(
    res: ResId,
    pid: u32,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    guard: RevokeResourceGuard,
) -> Result<RevokeReleaseCustody, ExoErr> {
    if authority.meta.owner != pid {
        return Err(ExoErr::Perm);
    }
    if res.ty() == crate::event::tx::EVENT_TX_RESOURCE_TYPE {
        return match crate::event::tx::destroy_event_with_resource_guard(
            res.payload(),
            pid,
            authority,
            guard,
        ) {
            Ok(custody) => Ok(custody),
            Err(crate::event::tx::EventTxError::Perm) => Err(ExoErr::Perm),
            Err(crate::event::tx::EventTxError::Busy) => Err(ExoErr::Busy),
            Err(crate::event::tx::EventTxError::Invalid) => Err(ExoErr::Perm),
            Err(crate::event::tx::EventTxError::NotFound) => Err(ExoErr::NotFound),
        };
    }

    if res.ty() == crate::iommu::dma::DMA_RESOURCE_TYPE {
        return match crate::iommu::dma::destroy_region_with_resource_guard(
            res, pid, authority, guard,
        ) {
            Ok(custody) => Ok(custody),
            Err(crate::iommu::dma::DestroyRegionError::Quarantined) => Err(ExoErr::Busy),
            Err(crate::iommu::dma::DestroyRegionError::ReleaseFailed) => Err(ExoErr::Busy),
            Err(crate::iommu::dma::DestroyRegionError::NotFound) => Err(ExoErr::NotFound),
        };
    }

    if res.ty() == crate::sched::reservation::RESERVATION_RESOURCE_TYPE {
        return match crate::sched::reservation::destroy_with_resource_guard(
            res, pid, authority, guard,
        ) {
            Ok(custody) => Ok(custody),
            Err(crate::sched::reservation::Error::Perm) => Err(ExoErr::Perm),
            Err(crate::sched::reservation::Error::Busy) => Err(ExoErr::Busy),
            Err(crate::sched::reservation::Error::Invalid) => Err(ExoErr::Perm),
            Err(crate::sched::reservation::Error::NotFound) => Err(ExoErr::NotFound),
        };
    }

    if !guard.matches_authority_exact(res, authority) {
        return Err(ExoErr::Perm);
    }
    Ok(guard.commit_release_with_custody())
}

fn required_rights(perm: Perm) -> Rights {
    perm.to_rights()
}

fn framebuffer_pfn_matches_exact_metadata_v2(
    pfn: u32,
    framebuffer_range: Option<(u64, u64)>,
) -> bool {
    let page_start = u64::from(pfn) * abi::iommu::PAGE_SIZE;
    let Some(page_end) = page_start.checked_add(abi::iommu::PAGE_SIZE) else {
        return false;
    };
    let Some((phys_start, phys_end)) = framebuffer_range else {
        return false;
    };
    phys_start < phys_end && page_start < phys_end && page_end > phys_start
}

/// A framebuffer PFN exists only when exact boot metadata names its physical
/// byte range. Fixed windows and VGA address heuristics are not authority.
pub(crate) fn is_framebuffer_pfn(pfn: u32) -> bool {
    let framebuffer_range = crate::BOOT_INFO
        .get()
        .and_then(|boot| boot.framebuffer)
        .map(|desc| (desc.phys_start, desc.phys_end));
    if framebuffer_pfn_matches_exact_metadata_v2(pfn, framebuffer_range) {
        let (_phys_start, _phys_end) = framebuffer_range.expect("matched framebuffer metadata");
        fb_trace!(
            "[DEBUG] PFN 0x{:x} within exact framebuffer {:x}->{:x}",
            pfn,
            _phys_start,
            _phys_end
        );
        return true;
    }
    false
}

fn map_page_inner_at(
    pid: u32,
    pml4_phys_u64: u64,
    pfn: u32,
    vaddr: u64,
    perm: Perm,
) -> Result<(), ExoErr> {
    let physical_addr = (pfn as u64) << 12;
    let boot_info = crate::BOOT_INFO.get().expect("BOOT_INFO not initialized");
    let phys_offset = VirtAddr::new(boot_info.physical_memory_offset);
    if pml4_phys_u64 == 0
        || (pml4_phys_u64 & 0xfff) != 0
        || (pml4_phys_u64 & 0xffff_0000_0000_0000) != 0
        || (vaddr & 0xfff) != 0
    {
        return Err(ExoErr::Perm);
    }
    let va = VirtAddr::try_new(vaddr).map_err(|_| ExoErr::Perm)?;
    let page = Page::<Size4KiB>::from_start_address(va).map_err(|_| ExoErr::Perm)?;
    let frame = x86_64::structures::paging::PhysFrame::<Size4KiB>::from_start_address(
        PhysAddr::new(physical_addr),
    )
    .map_err(|_| ExoErr::Perm)?;

    let mut leaf_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if perm.contains(Perm::W) {
        leaf_flags |= PageTableFlags::WRITABLE;
    }
    if !perm.contains(Perm::X) {
        leaf_flags |= PageTableFlags::NO_EXECUTE;
    }
    if is_framebuffer_pfn(pfn) {
        leaf_flags |= PageTableFlags::WRITE_THROUGH;
    }
    if perm.contains(Perm::UC) {
        leaf_flags |= PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH;
    }

    map_trace!(
        "[MAP] exact root=0x{:x} pfn=0x{:x} vaddr=0x{:x} flags=0x{:x}",
        pml4_phys_u64,
        pfn,
        vaddr,
        leaf_flags.bits()
    );
    fb_trace!(
        "[MAP] framebuffer exact root=0x{:x} pfn=0x{:x} vaddr=0x{:x}",
        pml4_phys_u64,
        pfn,
        vaddr
    );

    let authority = crate::arch::x86_64::paging::acquire_live_page_table_mutation_authority_v1(
        pid,
        &[(vaddr, Size4KiB::SIZE)],
    )
    .map_err(|_| ExoErr::Busy)?;
    let mut allocator = crate::FRAME_ALLOCATOR.lock();
    let frame_allocator = allocator.as_mut().ok_or(ExoErr::Busy)?;
    let mut transaction =
        crate::arch::x86_64::paging::MapLeafTransactionV1::new(authority, frame_allocator, 1)
            .map_err(|_| ExoErr::Busy)?;
    let mapped = unsafe {
        transaction.replace_leaf(
            PhysAddr::new(pml4_phys_u64),
            page.start_address(),
            frame.start_address(),
            phys_offset,
            leaf_flags,
        )
    };
    if !mapped {
        return Err(ExoErr::Busy);
    }
    let receipt = transaction.commit();
    if receipt.root() != pml4_phys_u64
        || receipt.page_count() != 1
        || receipt.first_sequence() == 0
        || receipt.first_sequence() != receipt.last_sequence()
    {
        panic!("exact page-table transaction produced an invalid shootdown receipt");
    }
    Ok(())
}

/// Validate one page-map operand against the exact RES incarnation already
/// pinned by the syscall batch owner. This function never re-snapshots owner
/// state and therefore remains valid while a dependency pin excludes ABA.
pub(crate) fn validate_page_map_cap_exact(
    cap: &Capability,
    pid: u32,
    perm: Perm,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<u32, ExoErr> {
    let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
    let rights_bits = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) };
    if !crate::cap::verify_with_authority(cap, authority) {
        return Err(ExoErr::Perm);
    }
    let res = ResId::new(res_id);
    let res_ty = res.ty();
    if abi::capability::typed_resource_generic_operation_denied_v2(res_ty) {
        return Err(ExoErr::Perm);
    }
    let pfn = res.payload();
    let is_mmio = res_ty == 0x3;
    let Some(rights) = Rights::from_bits(rights_bits) else {
        return Err(ExoErr::Perm);
    };
    let is_xchan_shared_page = res_ty == 0
        && rights.contains(Rights::D)
        && !rights.contains(Rights::M)
        && !rights.contains(Rights::S);
    let is_fb = res_ty == 0 && is_framebuffer_pfn(pfn);
    let owner = authority.meta.owner;
    let owner_allows = if is_xchan_shared_page {
        // D is explicit delegation authority. The exact token must remain in
        // the actual caller holder table; do not fabricate a target holder.
        true
    } else {
        match owner {
            owner_pid if owner_pid == pid => true,
            owner_pid if owner_pid == ORCHESTRATOROS_PID => true,
            owner_pid
                if pid == DISPLAYOS_PID
                    && (owner_pid == DISPLAYOS_PID
                        || owner_pid == STORAGEOS_PID
                        || owner_pid == NETWORKOS_PID) =>
            {
                true
            }
            owner_pid if is_mmio && owner_pid == DISPLAYOS_PID && pid == NETWORKOS_PID => true,
            _ => false,
        }
    };
    if !owner_allows || (res_ty != 0 && !is_mmio) {
        return Err(ExoErr::Perm);
    }
    if perm.contains(Perm::X) {
        let is_dma = res_ty == 0 && crate::iommu::dma::is_registered_dma_pfn(pfn);
        if is_mmio || is_dma || is_fb || rights.contains(Rights::D) {
            return Err(ExoErr::Access);
        }
    }
    let mut need = required_rights(perm);
    if is_mmio {
        need |= Rights::M;
    }
    if !rights.contains(need) {
        return Err(ExoErr::Access);
    }
    Ok(pfn)
}

pub(crate) fn exo_page_map_at_exact(
    cap: &Capability,
    pid: u32,
    pml4_phys_u64: u64,
    vaddr: u64,
    perm: Perm,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<(), ExoErr> {
    let pfn = validate_page_map_cap_exact(cap, pid, perm, authority)?;
    map_page_inner_at(pid, pml4_phys_u64, pfn, vaddr, perm)
}

use core::sync::atomic::{AtomicU64, Ordering};

static GLOBAL_PGF_HANDLER: AtomicU64 = AtomicU64::new(0);

/// Register a user-provided page fault handler address.
pub fn exo_set_pgfault(handler: u64) {
    if let Some(pid) = crate::proc::current_pid() {
        crate::proc::pgfault::set_handler_only(pid, handler);
        return;
    }
    GLOBAL_PGF_HANDLER.store(handler, Ordering::SeqCst);
}

/// Retrieve the registered page fault handler if any.
pub fn get_pgfault_handler() -> Option<u64> {
    let addr = if let Some(pid) = crate::proc::current_pid() {
        crate::proc::pgfault::handler(pid)
    } else {
        GLOBAL_PGF_HANDLER.load(Ordering::SeqCst)
    };
    if addr == 0 { None } else { Some(addr) }
}

fn pinned_io_capability_is_authorized<const N: usize>(
    cap: &Capability,
    res: ResId,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    pin: &crate::cap::res_table::ResOwnerReadPinV1<'_, N>,
) -> bool {
    // This is the authorization linearization point.  The exact owner and
    // metadata are already immutable under the pin, and expiry is evaluated
    // now rather than against the earlier optimistic snapshot.
    pin.matches_authority_exact(res, authority) && crate::cap::verify_with_authority(cap, authority)
}

/// Run one port operation while the exact capability resource generation is
/// pinned to the caller.
///
/// Capability lookup is observation-only.  In particular, a signed token in
/// a process table is not transfer authority: ownership changes remain behind
/// the explicit `exo_grant`/`T`-right transaction.  The read pin closes the
/// owner-check/use race through the actual hardware access.
fn with_io_cap<R>(
    pid: u32,
    port: u16,
    width: u8,
    operation: impl FnOnce(Capability) -> Result<R, ExoErr>,
) -> Result<R, ExoErr> {
    if !matches!(width, 1 | 2 | 4) {
        return Err(ExoErr::Perm);
    }
    let mut snapshot = [CapSnapshot::default(); 128];
    let total = table::snapshot(pid, &mut snapshot);
    let count = core::cmp::min(total, snapshot.len());
    let port_start = port as u32;
    let port_end = port_start.checked_add(width as u32).ok_or(ExoErr::Perm)?;
    for entry in snapshot.iter().take(count) {
        let cap = entry.cap;
        let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
        if res_id == 0 {
            continue;
        }
        let res = ResId::new(res_id);
        if res.ty() != 0x2 {
            continue;
        }
        let Some(authority) = RES_TABLE.authority_snapshot_of(res) else {
            continue;
        };
        if authority.meta.owner != pid || !crate::cap::verify_with_authority(&cap, authority) {
            continue;
        }
        let payload = res.payload();
        let base = (payload & 0xFFFF) as u32;
        let span = ((payload >> 16) & 0x0FFF) as u32 + 1;
        let limit = base.checked_add(span).ok_or(ExoErr::Perm)?;
        if port_start < base || port_end > limit {
            continue;
        }
        let owner_pin = match RES_TABLE.pin_authority(res, authority) {
            Ok(pin) if pin.matches_authority_exact(res, authority) => pin,
            Ok(_) | Err(_) => continue,
        };
        if !pinned_io_capability_is_authorized(&cap, res, authority, &owner_pin) {
            continue;
        }
        return operation(cap);
    }
    Err(ExoErr::NotFound)
}

pub fn exo_port_in(pid: u32, port: u16, width: u8) -> Result<u32, ExoErr> {
    with_io_cap(pid, port, width, |cap| {
        let rights_bits = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) };
        let Some(rights) = Rights::from_bits(rights_bits) else {
            return Err(ExoErr::Perm);
        };
        if !rights.contains(Rights::M) || !rights.contains(Rights::R) {
            return Err(ExoErr::Access);
        }
        let value = unsafe {
            match width {
                1 => Port::<u8>::new(port).read() as u32,
                2 => Port::<u16>::new(port).read() as u32,
                4 => Port::<u32>::new(port).read(),
                _ => unreachable!("width validated before capability lookup"),
            }
        };
        Ok(value)
    })
}

pub fn exo_port_out(pid: u32, port: u16, width: u8, value: u32) -> Result<(), ExoErr> {
    with_io_cap(pid, port, width, |cap| {
        let rights_bits = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) };
        let Some(rights) = Rights::from_bits(rights_bits) else {
            return Err(ExoErr::Perm);
        };
        if !rights.contains(Rights::M) || !rights.contains(Rights::W) {
            return Err(ExoErr::Access);
        }
        unsafe {
            match width {
                1 => Port::<u8>::new(port).write(value as u8),
                2 => Port::<u16>::new(port).write(value as u16),
                4 => Port::<u32>::new(port).write(value),
                _ => unreachable!("width validated before capability lookup"),
            }
        }
        Ok(())
    })
}

// ---------------------- VA Seal (minimal) ----------------------

#[derive(Clone, Copy, Debug)]
struct SealEntry {
    cr3_phys: u64,
    start: u64,
    end: u64,
}

const MAX_SEALS: usize = 128;
static SEAL_TABLE: Mutex<[Option<SealEntry>; MAX_SEALS]> = Mutex::new([None; MAX_SEALS]);

fn current_cr3_phys() -> u64 {
    use x86_64::registers::control::Cr3;
    let (frame, _flags) = Cr3::read();
    frame.start_address().as_u64()
}

fn ranges_intersect(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    !(a_end <= b_start || b_end <= a_start)
}

/// 現在のCR3に対して [start, start+len) を封印登録する（重複登録は無視）
pub fn va_seal_current(start: u64, len: u64) -> Result<(), ExoErr> {
    if len == 0 {
        return Ok(());
    }
    let cr3 = current_cr3_phys();
    let end = start.saturating_add(len);
    let mut tab = SEAL_TABLE.lock();
    // 既存と重複なら何もしない
    for ent in tab.iter_mut() {
        if let Some(e) = ent {
            if e.cr3_phys == cr3 && ranges_intersect(e.start, e.end, start, end) {
                return Ok(());
            }
        }
    }
    // 空きスロットに追加
    for ent in tab.iter_mut() {
        if ent.is_none() {
            *ent = Some(SealEntry {
                cr3_phys: cr3,
                start,
                end,
            });
            return Ok(());
        }
    }
    Err(ExoErr::Busy)
}

/// 現在のCR3に対して [start, start+len) が封印領域と交差するか
pub fn is_sealed_for_current(start: u64, len: u64) -> bool {
    is_sealed_for_root(current_cr3_phys(), start, len)
}

/// 指定した exact CR3 root に対して [start, start+len) が封印領域と交差するか。
/// 一時 kernel CR3 borrow 中の caller-space 検査は hardware CR3 ではなく、
/// typed execution guard が保持する caller root を渡す。
pub(crate) fn is_sealed_for_root(cr3: u64, start: u64, len: u64) -> bool {
    if len == 0 {
        return false;
    }
    let end = start.saturating_add(len);
    let tab = SEAL_TABLE.lock();
    for ent in tab.iter() {
        if let Some(e) = ent {
            if e.cr3_phys == cr3 && ranges_intersect(e.start, e.end, start, end) {
                return true;
            }
        }
    }
    false
}

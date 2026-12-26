use crate::cap::res_table::{
    ClaimDispositionV1, ClaimExistingErrorV1, RES_TABLE, ResClaimPublicationCustodyV1,
};
use crate::cap::resid::ResId;
use crate::cap::table;
use crate::cap::{Capability, Rights, make_mac};
use abi::capability::CapabilityDomain;
use bitflags::bitflags;
use core::sync::atomic::{AtomicU64, Ordering};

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
        /// Uncacheable (UC) mapping hint.
        const UC = 1 << 3;
    }
}

static GLOBAL_PGF_HANDLER: AtomicU64 = AtomicU64::new(0);

pub fn exo_set_pgfault(handler: u64) {
    if let Some(pid) = crate::proc::current_pid() {
        crate::proc::pgfault::set_handler_only(pid, handler);
        return;
    }
    GLOBAL_PGF_HANDLER.store(handler, Ordering::SeqCst);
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
    let record_retirement = res.ty() == crate::iommu::dma::DMA_RESOURCE_TYPE
        && !crate::iommu::dma::is_shared_read_mapping(res, pid, authority.incarnation);
    let result = release_owned_resource_for_revoke(res, pid, *cap, authority);
    if result.is_ok() && record_retirement {
        crate::iommu::authority::normal_dma_retired(pid, authority.incarnation, res.0);
    }
    result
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
    if crate::memory::ram_resource::revoke_owned_backing_if_present(
        res,
        authority,
        crate::memory::ram_resource::RamCapabilityRemovalV1::Publication(identity),
    )? {
        return Ok(());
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
    if crate::memory::ram_resource::revoke_owned_backing_if_present(
        res,
        authority,
        crate::memory::ram_resource::RamCapabilityRemovalV1::Current {
            owner: pid,
            capability: cap,
        },
    )? {
        return Ok(());
    }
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
    if res.ty() == abi::sched::PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE {
        return crate::sched::arch::release_preempt_event_consumer_with_resource_guard(
            res, pid, authority, guard,
        )
        .map_err(|_| ExoErr::NotFound);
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

pub fn is_sealed_for_current(_start: u64, _len: u64) -> bool {
    false
}

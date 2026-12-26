//! Exact hardware route ownership shared by PCI adapters. A command digest
//! correlates requests; only the resource layer grants endpoint/domain authority.
use crate::iommu::state::{IommuDomainIdentityV2, IommuMappingIdentityV2};
use abi::iommu::{IommuError, PAGE_SIZE};
use core::num::NonZeroU64;
const MAX_TRACKED_ROUTES: usize = 64;

#[derive(Default)]
pub(in crate::iommu) struct ExactRouteLedger {
    entries: heapless::Vec<IommuMappingIdentityV2, MAX_TRACKED_ROUTES>,
    /// Per-domain generation high-water survives UNMAP. A mapping
    /// generation is therefore a one-shot authority, not an identifier
    /// that becomes reusable when its active route is removed.
    generation_high_water: heapless::Vec<(IommuDomainIdentityV2, NonZeroU64), MAX_TRACKED_ROUTES>,
}

impl ExactRouteLedger {
    /// Actual ACK-owned routes, not caller-supplied inventory. Other domains are independent.
    pub(in crate::iommu) fn is_single_domain_mapping(
        &self,
        mapping: IommuMappingIdentityV2,
    ) -> bool {
        let mut same = self
            .entries
            .iter()
            .filter(|m| m.domain() == mapping.domain());
        same.next() == Some(&mapping) && same.next().is_none()
    }
    pub(in crate::iommu) fn retired_digest(&self) -> Result<abi::proof::Digest256, IommuError> {
        use sha2::{Digest, Sha256};
        if !self.entries.is_empty() {
            return Err(IommuError::DomainAuthorityMismatch);
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.iommu.retired-route-ledger.v2\0");
        hash.update((self.generation_high_water.len() as u32).to_le_bytes());
        for (domain, high) in &self.generation_high_water {
            hash.update(domain.domain_id().to_le_bytes());
            hash.update(domain.generation().get().to_le_bytes());
            hash.update(high.get().to_le_bytes());
        }
        Ok(abi::proof::Digest256::from_bytes(hash.finalize().into()))
    }
    pub(in crate::iommu) fn checked_end(op: &IommuMappingIdentityV2) -> Result<u64, IommuError> {
        if op.page_count() == 0 || !op.iova().is_multiple_of(PAGE_SIZE) {
            return Err(IommuError::Misaligned);
        }
        op.page_count()
            .checked_mul(PAGE_SIZE)
            .and_then(|bytes| op.iova().checked_add(bytes))
            .ok_or(IommuError::Misaligned)
    }

    pub(in crate::iommu) fn preflight_map(
        &self,
        op: &IommuMappingIdentityV2,
    ) -> Result<u64, IommuError> {
        if self.entries.is_full() {
            return Err(IommuError::JournalFull);
        }
        match self
            .generation_high_water
            .iter()
            .find(|entry| entry.0 == op.domain())
        {
            Some((_, high_water)) if op.mapping_generation() <= *high_water => {
                return Err(IommuError::DomainAuthorityMismatch);
            }
            Some(_) => {}
            None if self.generation_high_water.is_full() => {
                return Err(IommuError::JournalFull);
            }
            None => {}
        }
        let end = Self::checked_end(op)?;
        for existing in self.entries.iter() {
            if existing.domain() != op.domain() {
                continue;
            }
            let existing_end = Self::checked_end(existing)?;
            if !(end <= existing.iova() || existing_end <= op.iova()) {
                return Err(IommuError::Overlap);
            }
        }
        Ok(end - 1)
    }

    pub(in crate::iommu) fn commit_map_after_hardware(&mut self, op: IommuMappingIdentityV2) {
        if self.entries.push(op).is_err() {
            route_ledger_commit_fail_stop();
        }
        if let Some((_, high_water)) = self
            .generation_high_water
            .iter_mut()
            .find(|entry| entry.0 == op.domain())
        {
            if op.mapping_generation() <= *high_water {
                route_ledger_commit_fail_stop();
            }
            *high_water = op.mapping_generation();
        } else if self
            .generation_high_water
            .push((op.domain(), op.mapping_generation()))
            .is_err()
        {
            route_ledger_commit_fail_stop();
        }
    }

    pub(in crate::iommu) fn has_domain(&self, domain: IommuDomainIdentityV2) -> bool {
        self.entries.iter().any(|entry| entry.domain() == domain)
    }

    pub(in crate::iommu) fn exact_index(
        &self,
        op: &IommuMappingIdentityV2,
    ) -> Result<usize, IommuError> {
        self.entries
            .iter()
            .position(|entry| entry == op)
            .ok_or(IommuError::NoBinding)
    }

    pub(in crate::iommu) fn commit_unmap_after_hardware(
        &mut self,
        index: usize,
        op: &IommuMappingIdentityV2,
    ) {
        if self.entries.get(index) != Some(op) {
            route_ledger_commit_fail_stop();
        }
        let removed = self.entries.swap_remove(index);
        if removed != *op {
            route_ledger_commit_fail_stop();
        }
    }
}

/// Hardware success without its exact route identity would make a later
/// domain-scoped unmap unknowable. Capacity and identity are preflighted,
/// so reaching this path indicates an internal invariant violation.
#[cold]
#[track_caller]
fn route_ledger_commit_fail_stop() -> ! {
    #[cfg(test)]
    panic!("virtio-iommu exact route ledger changed after hardware effect");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::IommuStopReason::RouteLedgerCommit,
        &[],
    );
}

/// Finite nonreused heads must leave one cleanup command per admitted effect.
/// This is queue capacity, never permission to detach or unmap another owner.
pub(in crate::iommu) fn require_cleanup_capacity(
    remaining: usize,
    reserved: usize,
    opens_effect: bool,
) -> Result<(), IommuError> {
    let required = if opens_effect {
        reserved.checked_add(2)
    } else {
        (reserved != 0).then_some(reserved)
    }
    .ok_or(IommuError::JournalFull)?;
    (remaining >= required)
        .then_some(())
        .ok_or(IommuError::JournalFull)
}

/// Device-readable prefix only; the writable tail is a separate descriptor.
pub(in crate::iommu) enum MappingWireV2 {
    Map([u8; 36]),
    Unmap([u8; 28]),
}
impl MappingWireV2 {
    pub(in crate::iommu) fn bytes(&self) -> &[u8] {
        match self {
            Self::Map(bytes) => bytes,
            Self::Unmap(bytes) => bytes,
        }
    }
}
pub(in crate::iommu) fn encode_mapping_command(
    request: crate::iommu::backend::IommuCommandRequestV2,
) -> Result<MappingWireV2, IommuError> {
    use crate::iommu::backend::IommuCommandOperationV2;
    use abi::iommu::IommuPerm;
    request.validate_digest()?;
    let op = request.mapping;
    let end = ExactRouteLedger::checked_end(&op)? - 1;
    let mut header = [0; 28];
    header[4..8].copy_from_slice(&op.domain_id().to_le_bytes());
    header[8..16].copy_from_slice(&op.iova().to_le_bytes());
    header[16..24].copy_from_slice(&end.to_le_bytes());
    match request.operation {
        IommuCommandOperationV2::Map => {
            let physical = op
                .pfn()
                .checked_mul(PAGE_SIZE)
                .ok_or(IommuError::PfnOutOfRange)?;
            physical
                .checked_add(
                    op.page_count()
                        .checked_mul(PAGE_SIZE)
                        .ok_or(IommuError::PfnOutOfRange)?,
                )
                .ok_or(IommuError::PfnOutOfRange)?;
            let mut bytes = [0; 36];
            bytes[..24].copy_from_slice(&header[..24]);
            bytes[0] = 3;
            bytes[24..32].copy_from_slice(&physical.to_le_bytes());
            let flags = u32::from(op.perm().contains(IommuPerm::R))
                | (u32::from(op.perm().intersects(IommuPerm::W | IommuPerm::DMA)) << 1);
            bytes[32..36].copy_from_slice(&flags.to_le_bytes());
            Ok(MappingWireV2::Map(bytes))
        }
        IommuCommandOperationV2::Unmap => {
            header[0] = 4;
            Ok(MappingWireV2::Unmap(header))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::iommu::IommuPerm;
    fn op(domain: u32, domain_generation: u64, iova: u64, pfn: u64) -> IommuMappingIdentityV2 {
        IommuMappingIdentityV2::new(
            IommuDomainIdentityV2::for_test(domain, domain_generation),
            NonZeroU64::new(pfn + 1).unwrap(),
            iova,
            pfn,
            1,
            IommuPerm::R | IommuPerm::W | IommuPerm::DMA,
        )
    }

    #[test]
    fn final_retired_digest_rejects_live_routes_and_retains_generation_history() {
        let mut routes = ExactRouteLedger::default();
        let empty = routes.retired_digest().unwrap();
        let first = op(7, 1, PAGE_SIZE, 11);
        routes.preflight_map(&first).unwrap();
        routes.commit_map_after_hardware(first);
        assert!(routes.retired_digest().is_err());
        let index = routes.exact_index(&first).unwrap();
        routes.commit_unmap_after_hardware(index, &first);
        assert_ne!(routes.retired_digest().unwrap(), empty);
        assert!(routes.preflight_map(&first).is_err());
    }
    #[test]
    fn single_domain_gate_rejects_other_regions_and_stale_mapping_but_not_other_domains() {
        let mut r = ExactRouteLedger::default();
        let first = op(7, 1, PAGE_SIZE, 11);
        assert!(!r.is_single_domain_mapping(first));
        r.preflight_map(&first).unwrap();
        r.commit_map_after_hardware(first);
        assert!(r.is_single_domain_mapping(first));
        let foreign = op(7, 2, PAGE_SIZE, 12);
        r.preflight_map(&foreign).unwrap();
        r.commit_map_after_hardware(foreign);
        assert!(r.is_single_domain_mapping(first));
        let second = op(7, 1, PAGE_SIZE * 2, 13);
        r.preflight_map(&second).unwrap();
        r.commit_map_after_hardware(second);
        assert!(!r.is_single_domain_mapping(first));
        assert!(!r.is_single_domain_mapping(second));
        let index = r.exact_index(&second).unwrap();
        r.commit_unmap_after_hardware(index, &second);
        assert!(r.is_single_domain_mapping(first));
        assert!(!r.is_single_domain_mapping(second));
    }
    #[test]
    fn route_capacity_is_rejected_before_hardware_effect() {
        let mut routes = ExactRouteLedger::default();
        for index in 0..MAX_TRACKED_ROUTES {
            let route = op(7, 1, (index as u64 + 1) * PAGE_SIZE, index as u64);
            routes
                .preflight_map(&route)
                .expect("bounded route available");
            routes.commit_map_after_hardware(route);
        }
        let overflow = op(7, 1, (MAX_TRACKED_ROUTES as u64 + 1) * PAGE_SIZE, 1000);
        assert_eq!(
            routes.preflight_map(&overflow),
            Err(IommuError::JournalFull)
        );
        assert_eq!(routes.entries.len(), MAX_TRACKED_ROUTES);
    }

    #[test]
    fn wire_preserves_exact_ranges_permissions_and_excludes_writable_tail() {
        use crate::iommu::backend::{IommuCommandOperationV2, IommuCommandRequestV2};
        let mapping = op(7, 2, PAGE_SIZE * 3, 11);
        let request = |operation| {
            IommuCommandRequestV2::new(NonZeroU64::MIN, NonZeroU64::MIN, operation, mapping)
        };
        let map = encode_mapping_command(request(IommuCommandOperationV2::Map)).unwrap();
        assert_eq!(map.bytes().len(), 36);
        assert_eq!(map.bytes()[0], 3);
        assert_eq!(&map.bytes()[4..8], &7u32.to_le_bytes());
        assert_eq!(&map.bytes()[8..16], &(PAGE_SIZE * 3).to_le_bytes());
        assert_eq!(&map.bytes()[16..24], &(PAGE_SIZE * 4 - 1).to_le_bytes());
        assert_eq!(&map.bytes()[24..32], &(PAGE_SIZE * 11).to_le_bytes());
        assert_eq!(&map.bytes()[32..36], &3u32.to_le_bytes());
        let unmap = encode_mapping_command(request(IommuCommandOperationV2::Unmap)).unwrap();
        assert_eq!(unmap.bytes().len(), 28);
        assert_eq!(unmap.bytes()[0], 4);
        assert_eq!(&unmap.bytes()[4..24], &map.bytes()[4..24]);
        assert_eq!(&unmap.bytes()[24..28], &[0; 4]);
        for perm in [IommuPerm::R, IommuPerm::W, IommuPerm::R | IommuPerm::DMA] {
            let m = IommuMappingIdentityV2::new(
                mapping.domain(),
                NonZeroU64::MIN,
                PAGE_SIZE,
                1,
                1,
                perm,
            );
            let wire = encode_mapping_command(IommuCommandRequestV2::new(
                NonZeroU64::MIN,
                NonZeroU64::MIN,
                IommuCommandOperationV2::Map,
                m,
            ))
            .unwrap();
            let expected = if perm == IommuPerm::R {
                1u32
            } else if perm == IommuPerm::W {
                2
            } else {
                3
            };
            assert_eq!(&wire.bytes()[32..36], &expected.to_le_bytes());
        }
    }
    #[test]
    fn malformed_mapping_and_digest_are_mutation_zero() {
        use crate::iommu::backend::{IommuCommandOperationV2, IommuCommandRequestV2};
        for (iova, pfn, pages) in [
            (1, 1, 1),
            (PAGE_SIZE, 1, 0),
            (u64::MAX - PAGE_SIZE + 1, 1, 1),
            (PAGE_SIZE, u64::MAX, 1),
            (PAGE_SIZE, u64::MAX / PAGE_SIZE, 2),
        ] {
            let m = IommuMappingIdentityV2::new(
                IommuDomainIdentityV2::for_test(1, 1),
                NonZeroU64::MIN,
                iova,
                pfn,
                pages,
                IommuPerm::R,
            );
            assert!(
                encode_mapping_command(IommuCommandRequestV2::new(
                    NonZeroU64::MIN,
                    NonZeroU64::MIN,
                    IommuCommandOperationV2::Map,
                    m
                ))
                .is_err()
            );
        }
        let mut request = IommuCommandRequestV2::new(
            NonZeroU64::MIN,
            NonZeroU64::MIN,
            IommuCommandOperationV2::Map,
            op(7, 1, PAGE_SIZE, 11),
        );
        request.operation = IommuCommandOperationV2::Unmap;
        assert!(matches!(
            encode_mapping_command(request),
            Err(IommuError::RequestDigestMismatch)
        ));
    }
    #[test]
    fn cleanup_capacity_cannot_be_spent_by_another_map_or_attach() {
        let mut remaining = 6;
        let mut reserved = 0;
        // ATTACH, MAP, MAP each leave the exact three closing slots.
        for _ in 0..3 {
            require_cleanup_capacity(remaining, reserved, true).unwrap();
            remaining -= 1;
            reserved += 1;
        }
        assert_eq!(
            require_cleanup_capacity(remaining, reserved, true),
            Err(IommuError::JournalFull)
        );
        for _ in 0..3 {
            require_cleanup_capacity(remaining, reserved, false).unwrap();
            remaining -= 1;
            reserved -= 1;
        }
        assert!(require_cleanup_capacity(remaining, reserved, false).is_err());
        assert!(require_cleanup_capacity(2, 3, false).is_err());
        assert!(require_cleanup_capacity(usize::MAX, usize::MAX, true).is_err());
    }
    #[test]
    fn detach_is_busy_until_exact_routes_retire() {
        let mut ledger = ExactRouteLedger::default();
        let mapping = op(7, 1, PAGE_SIZE, 11);
        ledger.preflight_map(&mapping).unwrap();
        ledger.commit_map_after_hardware(mapping);
        assert!(ledger.has_domain(mapping.domain()));
        assert!(!ledger.has_domain(IommuDomainIdentityV2::for_test(7, 2)));
        let wrong = IommuMappingIdentityV2::new(
            mapping.domain(),
            mapping.mapping_generation(),
            mapping.iova(),
            mapping.pfn(),
            mapping.page_count(),
            IommuPerm::R,
        );
        assert_eq!(ledger.exact_index(&wrong), Err(IommuError::NoBinding));
        let index = ledger.exact_index(&mapping).unwrap();
        ledger.commit_unmap_after_hardware(index, &mapping);
        assert!(!ledger.has_domain(mapping.domain()));
        assert_eq!(
            ledger.preflight_map(&mapping),
            Err(IommuError::DomainAuthorityMismatch)
        );
    }
}

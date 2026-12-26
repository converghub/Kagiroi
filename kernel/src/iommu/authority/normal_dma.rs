//! Ordinary DMA facts. This bounded journal never grants or expands authority.
use super::*;
use abi::iommu_activation as a;

struct Entry {
    identity: IommuMappingIdentityV2,
    record: a::NormalDmaRecord,
}
pub(super) struct Ledger {
    entries: Vec<Entry>,
    invalid: bool,
}
impl Ledger {
    pub(super) fn can_retire(&self) -> bool {
        !self.invalid
            && self
                .entries
                .iter()
                .all(|e| e.record.facts == a::NORMAL_COMPLETE)
    }
    pub(super) fn new() -> Result<Self, Error> {
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(a::NORMAL_DMA_CAPACITY)
            .map_err(|_| Error::Capacity)?;
        Ok(Self {
            entries,
            invalid: false,
        })
    }
    pub(super) fn begin(&mut self, binding: &DmaBindingCustodyV2, request: IommuCommandRequestV2) {
        if request.operation == IommuCommandOperationV2::Map {
            self.begin_map(
                binding.0.cap.res_id,
                binding.0.authority.incarnation,
                binding.1.publication.owner_pid(),
                request,
            );
        } else {
            self.begin_unmap(request);
        }
    }
    fn begin_unmap(&mut self, request: IommuCommandRequestV2) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.identity == request.mapping)
        {
            if entry.record.unmap_sequence != 0
                || request.operation != IommuCommandOperationV2::Unmap
            {
                self.invalid = true;
                return;
            }
            entry.record.unmap_sequence = request.identity.sequence.get();
            entry.record.unmap_digest = request.identity.request_digest.0;
        } else {
            self.invalid = true;
        }
    }
    fn begin_map(
        &mut self,
        binding_resource: u32,
        binding_incarnation: u64,
        pid: u32,
        request: IommuCommandRequestV2,
    ) {
        if self.entries.len() == a::NORMAL_DMA_CAPACITY
            || self.entries.iter().any(|e| e.identity == request.mapping)
        {
            self.invalid = true;
            return;
        }
        let m = request.mapping;
        self.entries.push(Entry {
            identity: m,
            record: a::NormalDmaRecord {
                binding_resource,
                owner_pid: pid,
                domain: m.domain().domain_id(),
                page_count: m.page_count() as u32,
                binding_incarnation,
                domain_generation: m.domain().generation().get(),
                mapping_generation: m.mapping_generation().get(),
                iova: m.iova(),
                pfn: m.pfn(),
                map_sequence: request.identity.sequence.get(),
                map_digest: request.identity.request_digest.0,
                ..Default::default()
            },
        });
    }
    pub(super) fn finish(&mut self, request: IommuCommandRequestV2, result: IommuCommandResultV2) {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.identity == request.mapping)
        else {
            self.invalid = true;
            return;
        };
        if result.validate_exact_request(request).is_err()
            || result.effect != IommuCommandEffectV2::Committed
            || result.activation_health != IommuActivationHealthV2::Healthy
        {
            self.invalid = true;
            return;
        }
        let (bit, sequence, digest) = if request.operation == IommuCommandOperationV2::Map {
            (
                a::NORMAL_MAP_ACK,
                entry.record.map_sequence,
                entry.record.map_digest,
            )
        } else {
            (
                a::NORMAL_UNMAP_ACK,
                entry.record.unmap_sequence,
                entry.record.unmap_digest,
            )
        };
        if sequence != request.identity.sequence.get()
            || digest != request.identity.request_digest.0
            || entry.record.facts & bit != 0
        {
            self.invalid = true;
            return;
        }
        entry.record.facts |= bit;
    }
    pub(super) fn published(
        &mut self,
        identity: IommuMappingIdentityV2,
        pid: u32,
        cap: Capability,
    ) {
        self.suffix(
            pid,
            identity.mapping_generation().get(),
            cap.res_id,
            a::NORMAL_CAP_PUBLISHED,
            Some(identity),
        );
    }
    pub(super) fn retired(&mut self, pid: u32, incarnation: u64, res: u32) {
        self.suffix(pid, incarnation, res, a::NORMAL_CAP_RETIRED, None);
    }
    fn suffix(
        &mut self,
        pid: u32,
        incarnation: u64,
        res: u32,
        bit: u32,
        identity: Option<IommuMappingIdentityV2>,
    ) {
        let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.record.owner_pid == pid && e.record.mapping_generation == incarnation)
        else {
            self.invalid = true;
            return;
        };
        let required = if bit == a::NORMAL_CAP_PUBLISHED {
            a::NORMAL_MAP_ACK
        } else {
            a::NORMAL_UNMAP_ACK
        };
        if identity.is_some_and(|m| m != e.identity)
            || e.record.facts & required == 0
            || e.record.facts & bit != 0
            || (e.record.dma_resource != 0 && e.record.dma_resource != res)
            || res >> 28 != u32::from(abi::capability::DMA_REGION_RESOURCE_TYPE_V1)
        {
            self.invalid = true;
            return;
        }
        e.record.dma_resource = res;
        e.record.facts |= bit;
    }
    pub(super) fn snapshot(
        &self,
        receipt: a::CommitReceipt,
        pid: u32,
        root: u32,
    ) -> a::NormalDmaAudit {
        let mut a = a::NormalDmaAudit {
            nonce: receipt.nonce,
            backend: receipt.backend,
            domain_epoch: receipt.domain_epoch,
            count: self.entries.len() as u32,
            invalid: self.invalid,
            owner_pid: pid,
            root_resource: root,
            ..Default::default()
        };
        for (i, e) in self.entries.iter().enumerate() {
            a.records[i] = e.record;
        }
        a
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn published(identity: IommuMappingIdentityV2, pid: u32, cap: Capability) {
    if let Some(r) = super::live::RUNTIME.lock().as_mut() {
        if let Some(c) = r.committed.as_mut() {
            c.normal.published(identity, pid, cap);
        }
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn retired(pid: u32, incarnation: u64, res: u32) {
    if let Some(r) = super::live::RUNTIME.lock().as_mut() {
        if let Some(c) = r.committed.as_mut() {
            c.normal.retired(pid, incarnation, res);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(
        generation: u64,
        sequence: u64,
        operation: IommuCommandOperationV2,
    ) -> IommuCommandRequestV2 {
        let m = IommuMappingIdentityV2::new(
            IommuDomainIdentityV2::for_test(7, 3),
            NonZeroU64::new(generation).unwrap(),
            0x100000,
            0x100,
            1,
            abi::iommu::IommuPerm::R | abi::iommu::IommuPerm::W | abi::iommu::IommuPerm::DMA,
        );
        IommuCommandRequestV2::new(
            NonZeroU64::MIN,
            NonZeroU64::new(sequence).unwrap(),
            operation,
            m,
        )
    }
    fn receipt() -> a::CommitReceipt {
        a::CommitReceipt {
            nonce: 1,
            backend: 1,
            domain_epoch: 1,
            evidence_digest: [1; 32],
            final_journal_digest: [2; 32],
        }
    }
    #[test]
    fn ack_never_substitutes_for_publication_or_exact_retirement_and_late_suffixes_join() {
        let mut l = Ledger::new().unwrap();
        let map = request(12, 10, IommuCommandOperationV2::Map);
        l.begin_map(0xf0000002, 7, 1, map);
        l.finish(map, IommuCommandResultV2::committed(map.identity));
        assert!(!l.snapshot(receipt(), 1, 0xf0000001).complete());
        let unmap = request(12, 11, IommuCommandOperationV2::Unmap);
        l.begin_unmap(unmap);
        l.finish(unmap, IommuCommandResultV2::committed(unmap.identity));
        assert!(!l.snapshot(receipt(), 1, 0xf0000001).complete());
        l.retired(1, 12, 0x40000001);
        assert!(!l.snapshot(receipt(), 1, 0xf0000001).complete());
        l.published(
            map.mapping,
            1,
            Capability {
                res_id: 0x40000001,
                rights: 3,
                mac: 1,
            },
        );
        let audit = l.snapshot(receipt(), 1, 0xf0000001);
        assert!(audit.complete());
        assert_eq!(a::NormalDmaAudit::decode(&audit.encode()), Some(audit));
        l.retired(1, 12, 0x40000001);
        assert!(!l.snapshot(receipt(), 1, 0xf0000001).complete());
    }
    #[test]
    fn wrong_owner_generation_resource_or_unknown_ack_is_sticky_incomplete() {
        for mode in 0..4 {
            let mut l = Ledger::new().unwrap();
            let map = request(12, 10, IommuCommandOperationV2::Map);
            l.begin_map(0xf0000002, 7, 1, map);
            l.finish(map, IommuCommandResultV2::committed(map.identity));
            match mode {
                0 => l.retired(2, 12, 0x40000001),
                1 => l.retired(1, 13, 0x40000001),
                2 => l.published(
                    map.mapping,
                    1,
                    Capability {
                        res_id: 0x50000001,
                        rights: 3,
                        mac: 1,
                    },
                ),
                _ => l.finish(
                    map,
                    IommuCommandResultV2::committed(
                        request(13, 10, IommuCommandOperationV2::Map).identity,
                    ),
                ),
            }
            assert!(l.snapshot(receipt(), 1, 0xf0000001).invalid);
        }
    }
    #[test]
    fn bounded_capacity_loss_is_explicit_without_reallocation() {
        let mut l = Ledger::new().unwrap();
        let capacity = l.entries.capacity();
        for i in 1..=a::NORMAL_DMA_CAPACITY + 1 {
            let req = request(i as u64, i as u64, IommuCommandOperationV2::Map);
            l.begin_map(0xf0000002, 7, 1, req);
        }
        let a = l.snapshot(receipt(), 1, 0xf0000001);
        assert_eq!(a.count, a::NORMAL_DMA_CAPACITY as u32);
        assert!(a.invalid);
        assert_eq!(l.entries.capacity(), capacity);
        assert!(!a.complete());
    }
}

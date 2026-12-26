//! Unpublished allocator custody for the actual AArch64 IRQ ring producer.
//! State and doorbell pages need not be adjacent to the contiguous event buffer.
//! Only a successful ProcMem descriptor/receipt transaction may consume this owner.

use super::allocator_provenance_core::{AllocationIdentityV1, AllocatorProvenanceError};
use alloc::vec::Vec;

pub(crate) trait IrqRingPageAllocatorV1 {
    fn allocate_page(&mut self) -> Option<AllocationIdentityV1>;
    /// Return `count` ordered, contiguous live UserData identities. On error,
    /// the adapter returns every partially acquired page before returning.
    fn allocate_buffer(
        &mut self,
        count: usize,
    ) -> Result<Vec<AllocationIdentityV1>, AllocatorProvenanceError>;
    fn return_page_infallible(&mut self, identity: AllocationIdentityV1);
}

#[must_use = "IRQ pages must transfer to ProcMem or return exactly once"]
pub(crate) struct PendingIrqRingPageAllocationsV1<'a, A: IrqRingPageAllocatorV1> {
    allocator: &'a mut A,
    identities: Vec<AllocationIdentityV1>,
    committed: bool,
}

impl<'a, A: IrqRingPageAllocatorV1> PendingIrqRingPageAllocationsV1<'a, A> {
    pub(crate) fn prepare(buffer_pages: usize, allocator: &'a mut A) -> Result<Self, ()> {
        // The syscall's 128 KiB per-IRQ VA stride includes state and doorbell.
        if !(1..=30).contains(&buffer_pages) {
            return Err(());
        }
        let mut identities = Vec::new();
        identities
            .try_reserve_exact(buffer_pages + 2)
            .map_err(|_| ())?;
        let mut owner = Self {
            allocator,
            identities,
            committed: false,
        };
        let state = owner.allocator.allocate_page().ok_or(())?;
        owner.identities.push(state);
        let mut buffer = owner
            .allocator
            .allocate_buffer(buffer_pages)
            .map_err(|_| ())?;
        if buffer.len() != buffer_pages {
            for identity in buffer.drain(..).rev() {
                owner.allocator.return_page_infallible(identity);
            }
            return Err(());
        }
        // Capacity was reserved before the first allocator effect. Only the
        // event buffer must be physically contiguous; state/doorbell may live
        // elsewhere. The adapter holds one pool lock for the complete buffer.
        owner.identities.append(&mut buffer);
        let doorbell = owner.allocator.allocate_page().ok_or(())?;
        owner.identities.push(doorbell);
        Ok(owner)
    }

    pub(crate) fn physical_layout(&self) -> (u64, u64, u64) {
        (
            self.identities[0].physical_start(),
            self.identities[1].physical_start(),
            self.identities.last().unwrap().physical_start(),
        )
    }

    pub(crate) fn commit_to_proc_mem(mut self) {
        self.committed = true;
    }
}

impl<A: IrqRingPageAllocatorV1> Drop for PendingIrqRingPageAllocationsV1<'_, A> {
    fn drop(&mut self) {
        if !self.committed {
            for identity in self.identities.drain(..).rev() {
                self.allocator.return_page_infallible(identity);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::allocator_provenance_core::{
        AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        UnpublishedUserPageAllocatorV1, collect_unpublished_pages_for_test,
    };
    use super::*;
    use alloc::vec;

    struct Allocator {
        ledger: AllocationProvenanceLedgerV1<0x49525131>,
        issued: Vec<AllocationIdentityV1>,
        returned: Vec<AllocationIdentityV1>,
        calls: usize,
        fail_at: Option<usize>,
        buffer_calls: usize,
        outside: AllocationIdentityV1,
    }

    impl Allocator {
        fn recycled(order: &[u64]) -> Self {
            let mut ledger = AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K);
            ledger.reserve_fresh_issue_capacity(40).unwrap();
            let mut seeded = Vec::new();
            for physical in order.iter().rev() {
                seeded.push(
                    ledger
                        .issue_fresh(
                            *physical,
                            AllocationClassV1::UserData,
                            AllocationOriginV1::FreshExtent,
                        )
                        .unwrap()
                        .identity(),
                );
            }
            for identity in seeded {
                let token = ledger.reserve_return_identity(identity).unwrap();
                ledger.commit_return_infallible(token);
            }
            let outside = ledger
                .issue_fresh(
                    0x90000,
                    AllocationClassV1::TranslationTable,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            Self {
                ledger,
                issued: Vec::new(),
                returned: Vec::new(),
                calls: 0,
                fail_at: None,
                buffer_calls: 0,
                outside,
            }
        }

        fn assert_returned(&self) {
            assert_eq!(self.issued.len(), self.returned.len());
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
            assert_eq!(
                self.ledger
                    .observe_live(self.outside.physical_start())
                    .unwrap()
                    .identity(),
                self.outside
            );
        }
    }

    impl UnpublishedUserPageAllocatorV1 for Allocator {
        fn allocate_unpublished_page(
            &mut self,
        ) -> Result<AllocationIdentityV1, AllocatorProvenanceError> {
            let call = self.calls;
            self.calls += 1;
            if self.fail_at == Some(call) {
                return Err(AllocatorProvenanceError::CapacityExhausted);
            }
            let identity = self
                .ledger
                .issue_recycled(AllocationClassV1::UserData)?
                .identity();
            self.issued.push(identity);
            Ok(identity)
        }

        fn return_unpublished_page_infallible(&mut self, identity: AllocationIdentityV1) {
            let token = self.ledger.reserve_return_identity(identity).unwrap();
            self.ledger.commit_return_infallible(token);
            self.returned.push(identity);
        }
    }

    impl IrqRingPageAllocatorV1 for Allocator {
        fn allocate_page(&mut self) -> Option<AllocationIdentityV1> {
            self.allocate_unpublished_page().ok()
        }
        fn allocate_buffer(
            &mut self,
            count: usize,
        ) -> Result<Vec<AllocationIdentityV1>, AllocatorProvenanceError> {
            self.buffer_calls += 1;
            collect_unpublished_pages_for_test(self, count)
        }
        fn return_page_infallible(&mut self, identity: AllocationIdentityV1) {
            self.return_unpublished_page_infallible(identity);
        }
    }

    #[test]
    fn irq_ram_recycled_buffer_order_does_not_mean_fragmentation() {
        let mut allocator = Allocator::recycled(&[0x9000, 0x6000, 0x5000, 0xa000]);
        let owner = PendingIrqRingPageAllocationsV1::prepare(2, &mut allocator)
            .expect("a physically contiguous recycled buffer is usable");
        assert_eq!(owner.physical_layout(), (0x9000, 0x5000, 0xa000));
        owner.commit_to_proc_mem();
        assert_eq!(allocator.buffer_calls, 1);
        assert!(allocator.returned.is_empty());
        assert_eq!(allocator.issued.len(), 4);
        for identity in &allocator.issued {
            assert_eq!(
                allocator
                    .ledger
                    .observe_live(identity.physical_start())
                    .unwrap()
                    .identity(),
                *identity
            );
        }
    }

    #[test]
    fn irq_ram_every_allocation_fault_returns_exactly_once() {
        for fail_at in 0..4 {
            let mut allocator = Allocator::recycled(&[0x9000, 0x5000, 0x6000, 0xa000]);
            allocator.fail_at = Some(fail_at);
            assert!(PendingIrqRingPageAllocationsV1::prepare(2, &mut allocator).is_err());
            allocator.assert_returned();
        }
    }

    #[test]
    fn irq_ram_real_hole_is_not_filled_or_published() {
        let mut allocator = Allocator::recycled(&[0x9000, 0x5000, 0x7000, 0xa000]);
        assert!(PendingIrqRingPageAllocationsV1::prepare(2, &mut allocator).is_err());
        assert_eq!(allocator.calls, 3);
        allocator.assert_returned();
    }

    #[test]
    fn irq_ram_geometry_rejects_before_any_allocation() {
        for count in [0, 31, usize::MAX] {
            let mut allocator = Allocator::recycled(&[]);
            assert!(PendingIrqRingPageAllocationsV1::prepare(count, &mut allocator).is_err());
            assert_eq!(allocator.calls, 0);
            assert_eq!(allocator.buffer_calls, 0);
            allocator.assert_returned();
        }
    }

    #[test]
    fn irq_ram_smallest_and_largest_supported_buffers_keep_exact_page_count() {
        for count in [1, 30] {
            let mut order = vec![0x100000];
            order.extend((0..count).rev().map(|index| 0x200000 + index as u64 * 4096));
            order.push(0x400000);
            let mut allocator = Allocator::recycled(&order);
            let owner = PendingIrqRingPageAllocationsV1::prepare(count, &mut allocator).unwrap();
            assert_eq!(owner.physical_layout(), (0x100000, 0x200000, 0x400000));
            drop(owner);
            assert_eq!(allocator.issued.len(), count + 2);
            assert_eq!(allocator.buffer_calls, 1);
            allocator.assert_returned();
        }
    }
}

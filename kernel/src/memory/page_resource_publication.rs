//! A page mapping retains the exact RES incarnation before it becomes visible.
//!
//! This owner does not allocate a page or authorize a descriptor write. The
//! architecture adapter separately retains allocator and MappingLease custody,
//! reserves its dependency-registry slot, and commits the mapping receipt before
//! consuming this owner into the resource dependency pin.

use super::allocator_provenance_core::{
    AllocationClassV1, AllocationIdentityV1, AllocatorDomainV1,
};
#[cfg(test)]
use super::chunked_records::CapacityError as MappingDependencyCapacityErrorV1;
pub(crate) use super::chunked_records::{
    CHUNK_ENTRIES as MAPPING_DEPENDENCY_CHUNK_ENTRIES,
    ChunkedRecords as MappingDependencyRegistryV1,
};
use super::proc_mem_group_exit_core::BackingOwnershipClassV1;
#[cfg(any(test, kagiroi_linux_personality_active))]
use crate::cap::res_table::ResGenerationGuard;
use crate::cap::res_table::{
    ClaimError, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1, ResDependencyPinV1, ResTable,
};
use crate::cap::resid::ResId;
#[cfg(test)]
use alloc::{collections::TryReserveError, vec::Vec};

/// Mapping records whose address can only change through exclusive registry access.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) trait MappingDependencyAddress {
    fn mapping_address(&self) -> (u32, u64);
}

/// Dense records retain all pins. Directory links name slots only and are
/// changed under the same guard as the rows. Equal addresses are retained
/// separately so callers requiring exactly one dependency can reject duplicates.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct AddressedMappingDependencies<T> {
    records: MappingDependencyRegistryV1<T>,
    next: MappingDependencyRegistryV1<u32>,
    directory: super::chunked_records::PageHashDirectory,
}

#[cfg(any(test, target_arch = "aarch64"))]
fn mapping_hash((pid, va): (u32, u64)) -> u64 {
    super::chunked_records::mix_page_key(va.rotate_right(12) ^ u64::from(pid).rotate_left(37))
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<T: MappingDependencyAddress> AddressedMappingDependencies<T> {
    pub(crate) const fn new() -> Self {
        Self {
            records: MappingDependencyRegistryV1::new(),
            next: MappingDependencyRegistryV1::new(),
            directory: super::chunked_records::PageHashDirectory::new(),
        }
    }

    fn matching_slots(&self, pid: u32, va: u64) -> impl Iterator<Item = usize> + '_ {
        let key = (pid, va);
        let mut link = self.directory.head(mapping_hash(key));
        core::iter::from_fn(move || {
            while link != 0 {
                let slot = (link - 1) as usize;
                link = self.next[slot];
                if self.records[slot].mapping_address() == key {
                    return Some(slot);
                }
            }
            None
        })
    }

    pub(crate) fn rows_at(&self, pid: u32, va: u64) -> impl Iterator<Item = &T> {
        self.matching_slots(pid, va).map(|slot| &self.records[slot])
    }

    pub(crate) fn at_address(&self, pid: u32, va: u64) -> Option<&T> {
        // Keep the original dense iteration precedence if two slots share a key.
        self.matching_slots(pid, va)
            .min()
            .map(|slot| &self.records[slot])
    }

    pub(crate) fn reserve_slots(
        &mut self,
        pending: usize,
    ) -> Result<(), super::chunked_records::CapacityError> {
        use super::chunked_records::CapacityError;
        let len = self
            .records
            .len()
            .checked_add(pending)
            .filter(|len| u32::try_from(*len).is_ok())
            .ok_or(CapacityError::CapacityOverflow)?;
        self.records.reserve_slots(pending)?;
        self.next.reserve_slots(pending)?;
        self.directory.reserve_for(len, |directory, mut link| {
            while link != 0 {
                let slot = (link - 1) as usize;
                let hash = mapping_hash(self.records[slot].mapping_address());
                let tail = self.next[slot];
                self.next[slot] = directory.prepend(hash, link);
                link = tail;
            }
        })
    }

    pub(crate) fn push_reserved(&mut self, value: T) {
        let hash = mapping_hash(value.mapping_address());
        let link = u32::try_from(self.records.len() + 1).expect("reserved mapping slot");
        self.records.push_reserved(value);
        self.next.push_reserved(self.directory.prepend(hash, link));
    }

    fn replace_link_for_key(&mut self, key: (u32, u64), slot: usize, replacement: u32) {
        let hash = mapping_hash(key);
        let old = (slot + 1) as u32;
        let head = self.directory.head_mut(hash);
        if *head == old {
            *head = replacement;
            return;
        }
        let mut current = *head;
        while current != 0 {
            let next = &mut self.next[(current - 1) as usize];
            if *next == old {
                *next = replacement;
                return;
            }
            current = *next;
        }
        panic!("mapping directory lost its recorded slot");
    }

    pub(crate) fn swap_remove(&mut self, slot: usize) -> T {
        self.replace_link_for_key(self.records[slot].mapping_address(), slot, self.next[slot]);
        let last = self.records.len() - 1;
        if slot != last {
            self.replace_link_for_key(
                self.records[last].mapping_address(),
                last,
                (slot + 1) as u32,
            );
        }
        self.next.swap_remove(slot);
        self.records.swap_remove(slot)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<T> core::ops::Deref for AddressedMappingDependencies<T> {
    type Target = MappingDependencyRegistryV1<T>;

    fn deref(&self) -> &Self::Target {
        &self.records
    }
}

/// Compare the complete recorded identities with independently acquired live
/// observations. These observations are not custody: the architecture caller
/// must retain its MappingLease and resource dependency through the operation.
pub(crate) fn page_backing_identity_matches(
    ownership: BackingOwnershipClassV1,
    physical: u64,
    allocation: Option<AllocationIdentityV1>,
    resource: Option<(ResId, ResAuthoritySnapshotV1)>,
    observed_allocation: Option<AllocationIdentityV1>,
    observed_resource: Option<(ResId, ResAuthoritySnapshotV1)>,
) -> bool {
    if physical == 0 || physical & 4095 != 0 {
        return false;
    }
    let exact_allocator = allocation.is_some_and(|identity| {
        identity.physical_start() == physical
            && identity.domain() == AllocatorDomainV1::UserPage4K
            && identity.class() == AllocationClassV1::UserData
            && identity.byte_len() == 4096
            && observed_allocation == Some(identity)
    });
    let exact_resource = resource == observed_resource
        && resource.is_none_or(|(id, authority)| {
            u64::from(id.payload()) << 12 == physical
                && authority.meta.owner != 0
                && authority.meta.owner != u32::MAX
                && authority.meta.generation != 0
                && authority.incarnation != 0
        });
    match ownership {
        BackingOwnershipClassV1::UserPagePoolOwned => exact_allocator && exact_resource,
        BackingOwnershipClassV1::ExternalBorrowed => match resource {
            Some(_) => allocation.is_none() && exact_resource,
            None => exact_allocator && exact_resource,
        },
        BackingOwnershipClassV1::UserBlockPoolOwned => false,
    }
}

/// What RES says about the row of a page its allocator has just handed out.
pub(crate) enum FreshPageRowV1<'a, const N: usize> {
    /// The row was free and is now held for the new owner.
    Claimed(ResClaimPublicationCustodyV1<'a, N>),
    /// Nobody looked at the row: an exit keeps the table closed for a moment.
    /// Nothing changed. Put the page back and let the caller ask again.
    AskAgain,
    /// No row is left for another page. Put the page back.
    NoRoom,
    /// The row still has an owner, so the allocator and RES disagree. Neither
    /// the page nor the row can be released safely.
    StillOwned,
}

pub(crate) fn claim_fresh_page_row<const N: usize>(
    table: &ResTable<N>,
    resource: ResId,
    owner: u32,
) -> FreshPageRowV1<'_, N> {
    match table.claim_with_publication_custody(resource, owner) {
        Ok(claim)
            if claim
                .newly_acquired_authority_exact(resource, owner)
                .is_some() =>
        {
            FreshPageRowV1::Claimed(claim)
        }
        Ok(claim) => {
            claim.rollback_capability_publication();
            FreshPageRowV1::StillOwned
        }
        Err(ClaimError::Fenced) => FreshPageRowV1::AskAgain,
        Err(ClaimError::TableFull) => FreshPageRowV1::NoRoom,
        Err(ClaimError::Conflict(_)) => FreshPageRowV1::StillOwned,
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn page_can_have_an_owner<const N: usize>(table: &ResTable<N>, page: AllocationIdentityV1) -> bool {
    u32::try_from(page.physical_start() >> 12)
        .ok()
        .and_then(|frame| ResId::try_make(0, frame))
        .is_none_or(|resource| !table.row_is_spent(resource))
}

/// The next page of the pool that can still have an owner.
///
/// The pool hands out the page that came back last. Once the row of that page
/// was spent, every later request met the same page, was refused and put it
/// back, and the machine had no memory left with most of it free. Such a page
/// now stays out of the pool for good: 4 KiB for some 65,000 owners.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn next_page_with_a_row<const N: usize, E>(
    table: &ResTable<N>,
    mut hand_out: impl FnMut() -> Result<AllocationIdentityV1, E>,
) -> Result<AllocationIdentityV1, E> {
    loop {
        let page = hand_out()?;
        if page_can_have_an_owner(table, page) {
            return Ok(page);
        }
    }
}

/// The same for a run of pages: `None` keeps the spent ones out, puts the
/// others back and asks for another run. `Err`: the pool refused a page it
/// had just handed out.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn run_with_rows<const N: usize, const BRAND: u64>(
    table: &ResTable<N>,
    ledger: &mut super::allocator_provenance_core::AllocationProvenanceLedgerV1<BRAND>,
    pages: alloc::vec::Vec<AllocationIdentityV1>,
) -> Result<Option<alloc::vec::Vec<AllocationIdentityV1>>, ()> {
    if pages
        .iter()
        .all(|&page| page_can_have_an_owner(table, page))
    {
        return Ok(Some(pages));
    }
    for page in pages {
        if page_can_have_an_owner(table, page) {
            let token = ledger.reserve_return_identity(page).map_err(|_| ())?;
            ledger.commit_return_infallible(token);
        }
    }
    Ok(None)
}

/// The owner rows of the pages a program had before it became another one.
/// They stay locked from the last refusal to the moment the pages go back:
/// a page in the pool must not have an owner, and until then nobody else may
/// start to depend on one. Dropping this puts every row back as it was.
#[cfg(any(test, kagiroi_linux_personality_active))]
#[must_use = "release every row before its page goes back"]
pub(crate) struct ReplacedPageRowsV1<'a, const N: usize> {
    rows: alloc::vec::Vec<(ResId, Option<ResGenerationGuard<'a, N>>)>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<'a, const N: usize> ReplacedPageRowsV1<'a, N> {
    pub(crate) fn lock<'p>(
        pages: impl Iterator<Item = (ResId, ResAuthoritySnapshotV1, &'p ResDependencyPinV1<'a, N>)>,
    ) -> Result<Self, ()>
    where
        'a: 'p,
    {
        let mut rows = alloc::vec::Vec::new();
        for (resource, authority, pin) in pages {
            let row = pin
                .lock_row_of_sole_dependency_exact(resource, authority, None)
                .map_err(|_| ())?;
            rows.try_reserve(1).map_err(|_| ())?;
            rows.push((resource, Some(row)));
        }
        rows.sort_unstable_by_key(|(resource, _)| resource.0);
        Ok(Self { rows })
    }

    /// End one dependency of the old program, with its row if the page was
    /// the program's own.
    pub(crate) fn end_dependency_infallible(
        &mut self,
        resource: ResId,
        pin: ResDependencyPinV1<'a, N>,
    ) {
        let row = self
            .rows
            .binary_search_by_key(&resource.0, |(held, _)| held.0)
            .ok()
            .and_then(|index| self.rows[index].1.take());
        match row {
            Some(row) => pin.release_with_locked_row_infallible(row),
            None => drop(pin),
        }
    }

    pub(crate) fn all_released(&self) -> bool {
        self.rows.iter().all(|(_, row)| row.is_none())
    }
}

pub(crate) struct PageResourcePublicationV1<'a, const N: usize> {
    claim: ResClaimPublicationCustodyV1<'a, N>,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    physical: u64,
}

impl<'a, const N: usize> PageResourcePublicationV1<'a, N> {
    pub(crate) fn prepare(
        claim: ResClaimPublicationCustodyV1<'a, N>,
        physical: u64,
        owner: u32,
    ) -> Result<Self, ()> {
        if physical == 0 || physical & 4095 != 0 {
            return Err(());
        }
        let pfn = u32::try_from(physical >> 12).map_err(|_| ())?;
        let resource = ResId::try_make(0, pfn).ok_or(())?;
        let authority = claim
            .newly_acquired_authority_exact(resource, owner)
            .ok_or(())?;
        Ok(Self {
            claim,
            resource,
            authority,
            physical,
        })
    }

    pub(crate) fn resource(&self) -> ResId {
        self.resource
    }

    pub(crate) fn authority(&self) -> ResAuthoritySnapshotV1 {
        self.authority
    }

    pub(crate) fn matches_exact(&self, physical: u64, owner: u32) -> bool {
        self.physical == physical
            && self.authority.meta.owner == owner
            && self
                .claim
                .newly_acquired_authority_exact(self.resource, owner)
                == Some(self.authority)
    }

    pub(crate) fn publish_with_dependency_pin(self) -> ResDependencyPinV1<'a, N> {
        self.claim.complete_publication_with_dependency_pin()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_address_index_tracks_duplicates_growth_and_dense_tail_moves() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        struct Row(u32, u64, usize);
        impl MappingDependencyAddress for Row {
            fn mapping_address(&self) -> (u32, u64) {
                (self.0, self.1)
            }
        }
        let mut table = AddressedMappingDependencies::new();
        let mut oracle = alloc::vec::Vec::new();
        let check = |table: &AddressedMappingDependencies<Row>, oracle: &[Row]| {
            for pid in [1, 2, 3] {
                for addr in 0..65 {
                    let va = addr * 4096;
                    let mut found: alloc::vec::Vec<_> =
                        table.rows_at(pid, va).map(|row| row.2).collect();
                    let mut expected: alloc::vec::Vec<_> = oracle
                        .iter()
                        .filter(|row| row.mapping_address() == (pid, va))
                        .map(|row| row.2)
                        .collect();
                    assert_eq!(
                        table.at_address(pid, va),
                        oracle.iter().find(|row| row.mapping_address() == (pid, va))
                    );
                    found.sort_unstable();
                    expected.sort_unstable();
                    assert_eq!(found, expected);
                }
            }
        };
        for serial in 0..513usize {
            table.reserve_slots(1).unwrap();
            let row = Row(1 + (serial % 2) as u32, (serial % 63) as u64 * 4096, serial);
            table.push_reserved(row);
            oracle.push(row);
        }
        check(&table, &oracle);
        while !oracle.is_empty() {
            let index = oracle.len() / 3;
            assert_eq!(table.swap_remove(index), oracle.swap_remove(index));
            if oracle.len().is_multiple_of(64) {
                check(&table, &oracle);
            }
        }
    }

    use super::super::allocator_provenance_core::{
        AllocationOriginV1, AllocationProvenanceLedgerV1,
    };
    use super::*;
    use crate::cap::res_table::{
        ResGroupExitDependencyWitnessV1, ResGroupExitReservationBegin, ResTable,
    };

    const PHYSICAL: u64 = 0x1234_000;
    const OWNER: u32 = 0x101;

    fn rejected_reservation() -> TryReserveError {
        Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err()
    }

    #[test]
    fn mapping_dependency_partial_allocation_failure_preserves_rows_and_capacity() {
        use core::cell::Cell;
        // temp directory, three data chunks, then the live directory.
        for fail_at in 0..5 {
            let mut registry = MappingDependencyRegistryV1::<usize>::new();
            registry.reserve_slots(128).unwrap();
            for entry in 0..128 {
                registry.push_reserved(entry);
            }
            let addresses: Vec<_> = registry.iter().map(|row| row as *const usize).collect();
            let capacity = registry.capacity();
            let allocations = Cell::new(0);
            let result = registry.reserve_with(
                257,
                |directory, additional| {
                    let ordinal = allocations.replace(allocations.get() + 1);
                    if ordinal == fail_at {
                        Err(rejected_reservation())
                    } else {
                        directory.try_reserve_exact(additional)
                    }
                },
                |rows, additional| {
                    let ordinal = allocations.replace(allocations.get() + 1);
                    if ordinal == fail_at {
                        Err(rejected_reservation())
                    } else {
                        rows.try_reserve_exact(additional)
                    }
                },
            );
            assert_eq!(
                result,
                Err(MappingDependencyCapacityErrorV1::AllocationFailed)
            );
            assert_eq!(allocations.get(), fail_at + 1);
            assert_eq!(registry.len(), 128);
            assert_eq!(registry.capacity(), capacity);
            assert!(registry.iter().copied().eq(0..128));
            assert!(registry.iter().map(|row| row as *const usize).eq(addresses));
        }
    }

    #[test]
    fn mapping_dependency_capacity_handles_spare_and_overflow_without_allocating() {
        let mut registry = MappingDependencyRegistryV1::new();
        registry.reserve_slots(1).unwrap();
        registry.push_reserved(17u64);
        let address = &registry[0] as *const u64;
        let capacity = registry.capacity();
        for pending in [0, capacity - 1] {
            registry
                .reserve_with(
                    pending,
                    |_, _| panic!("spare does not allocate a directory"),
                    |_, _| panic!("spare does not allocate rows"),
                )
                .unwrap();
        }
        for pending in [usize::MAX, isize::MAX as usize / 8] {
            assert_eq!(
                registry.reserve_with(
                    pending,
                    |_, _| panic!("overflow is checked before directory allocation"),
                    |_, _| panic!("overflow is checked before row allocation")
                ),
                Err(MappingDependencyCapacityErrorV1::CapacityOverflow)
            );
        }
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.capacity(), capacity);
        assert_eq!(registry[0], 17);
        assert_eq!(&registry[0] as *const u64, address);
    }

    fn allocated_page() -> (AllocationProvenanceLedgerV1<901>, AllocationIdentityV1) {
        let mut ledger = AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K);
        ledger.reserve_fresh_issue_capacity(1).unwrap();
        let identity = ledger
            .issue_fresh(
                PHYSICAL,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        (ledger, identity)
    }

    #[test]
    fn published_owned_page_retires_resource_and_allocation_with_exact_dependency_inventory() {
        use super::super::proc_mem_group_exit_core::{
            BackingResourceDispositionV1, PhysicalBackingDispositionV1,
            classify_backing_resource_disposition,
        };
        let (mut ledger, allocation) = allocated_page();
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let publication = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        let authority = publication.authority();
        let pin = publication.publish_with_dependency_pin();
        let disposition = classify_backing_resource_disposition(
            BackingOwnershipClassV1::UserPagePoolOwned,
            Some(OWNER),
            &[OWNER],
            &[OWNER],
        )
        .unwrap();
        assert_eq!(disposition.resource, BackingResourceDispositionV1::Release);
        assert_eq!(
            disposition.physical,
            PhysicalBackingDispositionV1::ReclaimToPagePool
        );
        let dependency = ResGroupExitDependencyWitnessV1 {
            res: resource,
            authority,
            armed_count: 1,
            terminal_count: 0,
        };
        let reservation = match table
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[OWNER],
                &[OWNER],
                &[],
                &[dependency],
            )
            .unwrap()
        {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            ResGroupExitReservationBegin::Replay(_) => panic!("fresh root cannot replay"),
        };
        let allocator_return = ledger.reserve_return_identity(allocation).unwrap();
        assert_eq!(table.authority_snapshot_of(resource), None);
        // This host test exercises the actual RES and allocator components.
        // The architecture must first finish its descriptor/TLBI terminal;
        // this test neither executes nor proves that hardware boundary.
        drop(pin);
        let committed = reservation.commit_release_for_reversible_release();
        assert_eq!(committed.released, 1);
        assert_eq!(table.owner_of(resource), Some(0));
        ledger.commit_return_infallible(allocator_return);
        assert!(ledger.observe_live(PHYSICAL).is_none());
        let recycled = ledger
            .issue_recycled(AllocationClassV1::UserData)
            .unwrap()
            .identity();
        assert_eq!(recycled.physical_start(), PHYSICAL);
        assert_ne!(recycled.generation(), allocation.generation());
    }

    /// One processor ends programs while another takes every page that comes
    /// back. A page can be taken the moment the allocator has it, so its row
    /// must be free by then, and a table that an exit holds closed must be told
    /// apart from a row that has an owner: the Kernel stops the machine for the
    /// second one.
    #[test]
    fn a_page_whose_row_is_spent_never_comes_back_to_refuse_the_next_request() {
        use super::{FreshPageRowV1, claim_fresh_page_row, next_page_with_a_row, run_with_rows};
        const PAGES: u64 = 3;
        const OWNERS_OF_ONE_ROW: usize = 65_534;
        let table = alloc::boxed::Box::new(ResTable::<64>::new());
        let row = |page: AllocationIdentityV1| {
            ResId::try_make(0, (page.physical_start() >> 12) as u32).unwrap()
        };
        let mut ledger = AllocationProvenanceLedgerV1::<903>::new(AllocatorDomainV1::UserPage4K);
        ledger.reserve_fresh_issue_capacity(PAGES as usize).unwrap();
        for ordinal in 0..PAGES {
            let page = ledger
                .issue_fresh(
                    PHYSICAL + ordinal * 4096,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            let token = ledger.reserve_return_identity(page).unwrap();
            ledger.commit_return_infallible(token);
        }
        fn issue(ledger: &mut AllocationProvenanceLedgerV1<903>) -> Option<AllocationIdentityV1> {
            let page = ledger.issue_recycled(AllocationClassV1::UserData).ok()?;
            Some(page.identity())
        }
        // One program that takes and returns a page in a loop.
        let mut served = Vec::new();
        for turn in 0..2 * OWNERS_OF_ONE_ROW {
            let page = next_page_with_a_row(&table, || issue(&mut ledger).ok_or(()))
                .expect("a page is free");
            let FreshPageRowV1::Claimed(claim) = claim_fresh_page_row(&table, row(page), OWNER)
            else {
                panic!("a free page was refused after {turn} owners");
            };
            claim.complete_capability_publication();
            table.release(row(page), OWNER).unwrap();
            let token = ledger.reserve_return_identity(page).unwrap();
            ledger.commit_return_infallible(token);
            served.push(page.physical_start());
        }
        let (first, second) = served.split_at(OWNERS_OF_ONE_ROW);
        assert!(first.iter().all(|&page| page == first[0]));
        assert!(
            second
                .iter()
                .all(|&page| page == second[0] && page != first[0])
        );

        // The second page is spent as well, and on top. A run of two that
        // holds it goes back without it.
        let run: Vec<_> = (0..2).map(|_| issue(&mut ledger).unwrap()).collect();
        assert_eq!(run[0].physical_start(), second[0]);
        assert_eq!(run_with_rows(&table, &mut ledger, run), Ok(None));
        let last = issue(&mut ledger).expect("the other page went back");
        assert!(![first[0], second[0]].contains(&last.physical_start()));
        assert_eq!(
            run_with_rows(&table, &mut ledger, alloc::vec![last]),
            Ok(Some(alloc::vec![last]))
        );
        assert!(issue(&mut ledger).is_none());
    }

    #[test]
    fn a_page_an_exit_gave_back_is_free_to_take_at_once() {
        use super::{FreshPageRowV1, claim_fresh_page_row};
        use std::sync::{Barrier, Mutex};

        const PAGES: u64 = 12;
        const HELD_BY_A_PROGRAM: usize = 8;
        const PROGRAMS: usize = 3000;
        const TAKER: u32 = OWNER + 1;
        type Ledger = AllocationProvenanceLedgerV1<902>;
        static TABLE: ResTable<64> = ResTable::new();

        fn row(page: AllocationIdentityV1) -> ResId {
            ResId::try_make(0, (page.physical_start() >> 12) as u32).unwrap()
        }
        fn put_back(ledger: &Mutex<Ledger>, page: AllocationIdentityV1) {
            let mut ledger = ledger.lock().unwrap();
            let token = ledger.reserve_return_identity(page).unwrap();
            ledger.commit_return_infallible(token);
        }
        /// None: there was no page, or an exit asked us to come back later.
        fn take(ledger: &Mutex<Ledger>, owner: u32) -> Option<AllocationIdentityV1> {
            let page = ledger
                .lock()
                .unwrap()
                .issue_recycled(AllocationClassV1::UserData)
                .ok()?
                .identity();
            match claim_fresh_page_row(&TABLE, row(page), owner) {
                FreshPageRowV1::Claimed(claim) => {
                    claim.complete_capability_publication();
                    Some(page)
                }
                FreshPageRowV1::AskAgain => {
                    put_back(ledger, page);
                    None
                }
                FreshPageRowV1::NoRoom => panic!("the table has room for every page"),
                FreshPageRowV1::StillOwned => {
                    panic!("a page came back while its row was still held")
                }
            }
        }

        let mut ledger = Ledger::new(AllocatorDomainV1::UserPage4K);
        ledger.reserve_fresh_issue_capacity(PAGES as usize).unwrap();
        for ordinal in 0..PAGES {
            let page = ledger
                .issue_fresh(
                    PHYSICAL + ordinal * 4096,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            let token = ledger.reserve_return_identity(page).unwrap();
            ledger.commit_return_infallible(token);
        }
        let ledger = Mutex::new(ledger);
        let start = Barrier::new(2);
        let over = std::sync::atomic::AtomicBool::new(false);

        std::thread::scope(|scope| {
            let programs = scope.spawn(|| {
                start.wait();
                for _ in 0..PROGRAMS {
                    let mut pages = Vec::new();
                    while pages.len() < HELD_BY_A_PROGRAM {
                        match take(&ledger, OWNER) {
                            Some(page) => pages.push(page),
                            None => std::thread::yield_now(),
                        }
                    }
                    let reservation = loop {
                        match TABLE.begin_group_exit_reservation(&[OWNER]) {
                            Ok(ResGroupExitReservationBegin::Owner(owner)) => break owner,
                            Ok(ResGroupExitReservationBegin::Replay(_)) => {
                                panic!("a new exit cannot replay")
                            }
                            // The other processor is inside the table.
                            Err(_) => std::thread::yield_now(),
                        }
                    };
                    let tokens: Vec<_> = {
                        let mut ledger = ledger.lock().unwrap();
                        pages
                            .iter()
                            .map(|page| ledger.reserve_return_identity(*page).unwrap())
                            .collect()
                    };
                    let epoch = reservation.epoch();
                    let freed = reservation
                        .commit_release_terminal_infallible()
                        .free_rows_before_page_return(&TABLE, epoch);
                    for token in tokens {
                        ledger.lock().unwrap().commit_return_infallible(token);
                    }
                    let receipt = freed.finish_for_test();
                    assert_eq!(receipt.released, HELD_BY_A_PROGRAM);
                }
            });
            let taker = scope.spawn(|| {
                start.wait();
                let mut taken = 0;
                // One row is good for 65,534 owners. The pool hands out the page
                // that came back last, so on a busy host this side alone could
                // wear that one out; the programs then end without it.
                while taken < 40_000 && !over.load(std::sync::atomic::Ordering::Acquire) {
                    let Some(page) = take(&ledger, TAKER) else {
                        std::thread::yield_now();
                        continue;
                    };
                    taken += 1;
                    // An exit may refuse this for a moment as well.
                    while TABLE.release(row(page), TAKER).is_err() {
                        std::thread::yield_now();
                    }
                    put_back(&ledger, page);
                }
                taken
            });
            let programs = programs.join();
            over.store(true, std::sync::atomic::Ordering::Release);
            let taken = taker.join().expect("every returned page could be taken");
            programs.expect("every program could end");
            assert!(taken > 0);
        });
    }

    #[test]
    fn a_program_that_becomes_another_leaves_no_owner_on_the_pages_it_returns() {
        use super::{FreshPageRowV1, ReplacedPageRowsV1, claim_fresh_page_row};
        const LENDER: u32 = OWNER + 1;
        const NEXT: u32 = OWNER + 2;
        static TABLE: ResTable<64> = ResTable::new();
        let table = &TABLE;
        let own = |table: &'static ResTable<64>, owner: u32, page: u64| {
            let claim = table
                .claim_with_publication_custody(ResId::try_make(0, page as u32).unwrap(), owner)
                .unwrap();
            let publication = PageResourcePublicationV1::prepare(claim, page << 12, owner).unwrap();
            let named = (publication.resource(), publication.authority());
            (named.0, named.1, publication.publish_with_dependency_pin())
        };
        let first = PHYSICAL >> 12;
        let pages: Vec<_> = (0..3).map(|n| own(table, OWNER, first + n)).collect();
        // A page of somebody else that the program only looked at.
        let lent = own(table, LENDER, first + 8);
        let view = table.pin_dependency_authority(lent.0, lent.1).unwrap();
        let lock = |pages: &[(ResId, _, _)]| {
            ReplacedPageRowsV1::lock(
                pages
                    .iter()
                    .map(|(res, authority, pin)| (*res, *authority, pin)),
            )
        };

        // Giving up the replacement gives every row back as it was.
        let rows = lock(&pages).unwrap();
        assert!(table.authority_snapshot_of(pages[0].0) != Some(pages[0].1));
        drop(rows);
        for (resource, authority, _) in &pages {
            assert_eq!(table.authority_snapshot_of(*resource), Some(*authority));
        }

        // While another still depends on a page, it cannot go back.
        let other = table
            .pin_dependency_authority(pages[1].0, pages[1].1)
            .unwrap();
        assert!(lock(&pages).is_err());
        assert_eq!(table.owner_of(pages[0].0), Some(OWNER));
        drop(other);

        let mut rows = lock(&pages).unwrap();
        assert!(!rows.all_released());
        rows.end_dependency_infallible(lent.0, view);
        for (resource, _, pin) in pages {
            rows.end_dependency_infallible(resource, pin);
            // From here on the page may be anybody's.
            assert!(matches!(
                claim_fresh_page_row(table, resource, NEXT),
                FreshPageRowV1::Claimed(_)
            ));
        }
        assert!(rows.all_released());
        assert_eq!(table.owner_of(lent.0), Some(LENDER));
    }

    #[test]
    fn a_table_that_an_exit_holds_closed_is_not_a_second_owner() {
        use super::{FreshPageRowV1, claim_fresh_page_row};
        let table = ResTable::<16>::new();
        let page = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let held = ResId::try_make(0, (PHYSICAL >> 12) as u32 + 1).unwrap();
        table.claim(held, OWNER).unwrap();
        let Ok(ResGroupExitReservationBegin::Owner(exit)) =
            table.begin_group_exit_reservation(&[OWNER])
        else {
            panic!("a new exit owns its reservation")
        };
        // The exiting program itself is refused, and nothing is left behind.
        assert!(matches!(
            claim_fresh_page_row(&table, page, OWNER),
            FreshPageRowV1::AskAgain
        ));
        assert_eq!(table.owner_of(page), None);
        // A row that somebody holds is the case the machine must stop for.
        assert!(matches!(
            claim_fresh_page_row(&table, held, OWNER + 1),
            FreshPageRowV1::StillOwned
        ));
        exit.abort();
        assert!(matches!(
            claim_fresh_page_row(&table, held, OWNER),
            FreshPageRowV1::StillOwned
        ));
        assert_eq!(table.owner_of(held), Some(OWNER));
        assert!(matches!(
            claim_fresh_page_row(&table, page, OWNER),
            FreshPageRowV1::Claimed(_)
        ));
    }

    #[test]
    fn retirement_rejects_missing_stale_and_unaccounted_pins_and_abort_preserves_publication() {
        let (ledger, allocation) = allocated_page();
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let publication = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        let authority = publication.authority();
        let pin = publication.publish_with_dependency_pin();
        let dependency = ResGroupExitDependencyWitnessV1 {
            res: resource,
            authority,
            armed_count: 1,
            terminal_count: 0,
        };
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[OWNER],
                    &[OWNER],
                    &[],
                    &[],
                )
                .is_err()
        );
        let mut stale = dependency;
        stale.authority.incarnation += 1;
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[OWNER],
                    &[OWNER],
                    &[],
                    &[stale],
                )
                .is_err()
        );
        let foreign_pin = table.pin_dependency_authority(resource, authority).unwrap();
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[OWNER],
                    &[OWNER],
                    &[],
                    &[dependency],
                )
                .is_err()
        );
        drop(foreign_pin);
        let reservation = match table
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[OWNER],
                &[OWNER],
                &[],
                &[dependency],
            )
            .unwrap()
        {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            ResGroupExitReservationBegin::Replay(_) => panic!("fresh root cannot replay"),
        };
        // Abort occurs before any descriptor or allocator effect.
        drop(reservation);
        assert_eq!(table.authority_snapshot_of(resource), Some(authority));
        assert!(pin.matches_authority_exact(resource, authority));
        assert_eq!(
            ledger.observe_live(PHYSICAL).unwrap().identity(),
            allocation
        );
        assert!(table.release(resource, OWNER).is_err());
    }

    #[test]
    fn resource_field_and_incarnation_rebinding_are_rejected() {
        let (ledger, allocation) = allocated_page();
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let publication = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        let authority = publication.authority();
        let _pin = publication.publish_with_dependency_pin();
        for field in 0..6 {
            let mut forged = authority;
            let mut id = resource;
            match field {
                0 => forged.meta.owner += 1,
                1 => forged.meta.generation += 1,
                2 => forged.meta.key_id += 1,
                3 => forged.meta.expiry += 1,
                4 => forged.incarnation += 1,
                _ => id = ResId::try_make(1, resource.payload()).unwrap(),
            }
            assert!(!page_backing_identity_matches(
                BackingOwnershipClassV1::UserPagePoolOwned,
                PHYSICAL,
                Some(allocation),
                Some((id, forged)),
                ledger.observe_live(PHYSICAL).map(|w| w.identity()),
                Some((resource, authority))
            ));
        }
    }

    #[test]
    fn allocator_recycle_cannot_revalidate_a_stale_receipt() {
        let (mut ledger, old) = allocated_page();
        let token = ledger.reserve_return_identity(old).unwrap();
        ledger.commit_return_infallible(token);
        let replacement = ledger
            .issue_recycled(AllocationClassV1::UserData)
            .unwrap()
            .identity();
        assert_eq!(replacement.physical_start(), old.physical_start());
        assert_ne!(replacement.generation(), old.generation());
        assert!(!page_backing_identity_matches(
            BackingOwnershipClassV1::UserPagePoolOwned,
            PHYSICAL,
            Some(old),
            None,
            Some(replacement),
            None
        ));
        assert!(page_backing_identity_matches(
            BackingOwnershipClassV1::UserPagePoolOwned,
            PHYSICAL,
            Some(replacement),
            None,
            Some(replacement),
            None
        ));
    }

    #[test]
    fn normal_owned_and_borrowed_families_remain_nonempty_and_distinct() {
        let (_, allocation) = allocated_page();
        for ownership in [
            BackingOwnershipClassV1::UserPagePoolOwned,
            BackingOwnershipClassV1::ExternalBorrowed,
        ] {
            assert!(page_backing_identity_matches(
                ownership,
                PHYSICAL,
                Some(allocation),
                None,
                Some(allocation),
                None
            ));
            assert!(!page_backing_identity_matches(
                ownership,
                0,
                Some(allocation),
                None,
                Some(allocation),
                None
            ));
            assert!(!page_backing_identity_matches(
                ownership,
                PHYSICAL + 1,
                Some(allocation),
                None,
                Some(allocation),
                None
            ));
        }
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let publication = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        let expected = Some((resource, publication.authority()));
        let _pin = publication.publish_with_dependency_pin();
        assert!(page_backing_identity_matches(
            BackingOwnershipClassV1::ExternalBorrowed,
            PHYSICAL,
            None,
            expected,
            None,
            expected
        ));
        assert!(!page_backing_identity_matches(
            BackingOwnershipClassV1::ExternalBorrowed,
            PHYSICAL,
            Some(allocation),
            expected,
            Some(allocation),
            expected
        ));
        assert!(!page_backing_identity_matches(
            BackingOwnershipClassV1::UserBlockPoolOwned,
            PHYSICAL,
            Some(allocation),
            None,
            Some(allocation),
            None
        ));
    }

    #[test]
    fn hidden_claim_carries_the_exact_future_receipt_and_publishes_pinned() {
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let claim = table
            .claim_with_publication_custody(resource, OWNER)
            .unwrap();
        let publication = PageResourcePublicationV1::prepare(claim, PHYSICAL, OWNER).unwrap();
        let future = publication.authority();
        assert_eq!(publication.resource(), resource);
        assert!(publication.matches_exact(PHYSICAL, OWNER));
        assert!(!publication.matches_exact(PHYSICAL + 4096, OWNER));
        assert!(!publication.matches_exact(PHYSICAL, OWNER + 1));
        // The public observer cannot be used to mint this future receipt.
        assert_eq!(table.authority_snapshot_of(resource), None);
        let pin = publication.publish_with_dependency_pin();
        assert_eq!(table.authority_snapshot_of(resource), Some(future));
        assert!(pin.matches_authority_exact(resource, future));
        assert!(table.release(resource, OWNER).is_err());
        assert_eq!(table.authority_snapshot_of(resource), Some(future));
        drop(pin);
        assert!(table.release(resource, OWNER).is_ok());
    }

    #[test]
    fn aborted_mapping_preserves_no_live_resource_and_burns_incarnation() {
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        let first = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        let old = first.authority();
        drop(first);
        assert_eq!(table.authority_snapshot_of(resource), None);
        let next = PageResourcePublicationV1::prepare(
            table
                .claim_with_publication_custody(resource, OWNER)
                .unwrap(),
            PHYSICAL,
            OWNER,
        )
        .unwrap();
        assert_ne!(next.authority().incarnation, old.incarnation);
        let pin = next.publish_with_dependency_pin();
        assert!(!pin.matches_authority_exact(resource, old));
    }

    #[test]
    fn wrong_page_owner_resource_type_and_unrepresentable_pfn_abort_exact_claim() {
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        for (claimed, physical, owner) in [
            (resource, PHYSICAL + 4096, OWNER),
            (resource, PHYSICAL, OWNER + 1),
            (
                ResId::try_make(1, resource.payload()).unwrap(),
                PHYSICAL,
                OWNER,
            ),
            (resource, 0, OWNER),
            (resource, PHYSICAL + 1, OWNER),
            (resource, 1u64 << 40, OWNER),
            (resource, 1u64 << 44, OWNER),
        ] {
            let table = ResTable::<16>::new();
            let claim = table
                .claim_with_publication_custody(claimed, OWNER)
                .unwrap();
            assert!(PageResourcePublicationV1::prepare(claim, physical, owner).is_err());
            assert_eq!(table.authority_snapshot_of(claimed), None);
        }
    }

    #[test]
    fn idempotent_owner_claim_cannot_replace_a_fresh_mapping_publication() {
        let table = ResTable::<16>::new();
        let resource = ResId::try_make(0, (PHYSICAL >> 12) as u32).unwrap();
        table
            .claim_with_publication_custody(resource, OWNER)
            .unwrap()
            .complete_capability_publication();
        let existing = table.authority_snapshot_of(resource).unwrap();
        let claim = table
            .claim_with_publication_custody(resource, OWNER)
            .unwrap();
        assert!(PageResourcePublicationV1::prepare(claim, PHYSICAL, OWNER).is_err());
        assert_eq!(table.authority_snapshot_of(resource), Some(existing));
    }
}

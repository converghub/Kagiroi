//! Read-only initial-image export geometry and journal observations.
//!
//! These predicates neither mint authority nor mutate mappings. The paging
//! adapter must retain the actual root, allocator owners, and mutation permit,
//! and obtain every context/descriptor observation from those live owners.

use super::user_page_layout::UserPageRegionV1;
use crate::memory::allocator_provenance_core::{
    AllocationClassV1, AllocationIdentityV1, AllocatorDomainV1,
};
use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;

// Fixed user-virtual address where the kernel exposes BootInfo (canonical-low).
// This must match `libos_common::bootinfo::BOOTINFO_UVA`.
pub(crate) const BOOTINFO_UVA: u64 = 0x2000_0100_0000;
pub(super) const BOOTINFO_RESERVED_PAGE_BYTES_V1: u64 =
    (abi::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64).div_ceil(4096) * 4096;

/// VA ordering in the append-only descriptor journal. Forks can append the
/// heap before lower image pages. Keep both sorted ends searchable without
/// rearranging the journal or allocating another copy of its addresses.
#[derive(Default)]
pub(super) struct StagedVirtualAddresses {
    greatest: u64,
    last: u64,
    first_descent: usize,
    last_descent: usize,
}

impl StagedVirtualAddresses {
    pub(super) fn contains<T>(
        &self,
        candidate: u64,
        journal: &[T],
        address: impl Fn(&T) -> u64,
    ) -> bool {
        if candidate > self.greatest {
            return false;
        }
        let sorted_contains = |run: &[T]| {
            run.first().is_some_and(|first| address(first) <= candidate)
                && run.last().is_some_and(|last| candidate <= address(last))
                && run.binary_search_by_key(&candidate, &address).is_ok()
        };
        sorted_contains(&journal[self.last_descent..])
            || sorted_contains(&journal[..self.first_descent])
            || journal[self.first_descent..self.last_descent]
                .iter()
                .any(|entry| address(entry) == candidate)
    }

    pub(super) fn appended(&mut self, va: u64, index: usize) {
        if va < self.last {
            if self.first_descent == 0 {
                self.first_descent = index;
            }
            self.last_descent = index;
        }
        self.last = va;
        self.greatest = self.greatest.max(va);
    }
}

pub(super) fn virtual_ranges_are_disjoint_exact_v1(
    first_start: u64,
    first_len: u64,
    second_start: u64,
    second_len: u64,
) -> bool {
    if first_start == 0 || first_len == 0 || second_start == 0 || second_len == 0 {
        return false;
    }
    first_start
        .checked_add(first_len)
        .zip(second_start.checked_add(second_len))
        .is_some_and(|(first_end, second_end)| {
            first_end <= second_start || second_end <= first_start
        })
}

pub(super) const TABLE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

pub(super) fn initial_image_export_mapping_page_count_v1(
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
) -> Option<usize> {
    use abi::initial_image_export::{
        INITIAL_IMAGE_EXPORT_MAX_PAGES_V1, INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1, INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
    };
    use abi::mapping_lease::{MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE};
    let mut total = 0usize;
    for (index, region) in regions.iter().enumerate() {
        let writable = MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE;
        let perms_valid = match region.writer_domain {
            INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1 => {
                region.guest_perms == MAPPING_LEASE_PERM_READ || region.guest_perms == writable
            }
            INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1 | INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1 => {
                region.guest_perms == MAPPING_LEASE_PERM_READ
            }
            _ => false,
        };
        let virtual_end = region.start_va.checked_add(region.byte_len)?;
        let physical_end = region.physical_base.checked_add(region.byte_len)?;
        let high_region = |va| {
            matches!(
                UserPageRegionV1::for_canonical_address(va),
                Some(UserPageRegionV1::High12 | UserPageRegionV1::High13)
            )
        };
        if usize::from(region.index) != index
            || region.reserved0 != 0
            || !perms_valid
            || region.start_va & 0xfff != 0
            || region.physical_base == 0
            || region.physical_base & 0xfff != 0
            || region.byte_len == 0
            || region.byte_len & 0xfff != 0
            || u64::from(region.page_count).checked_mul(4096) != Some(region.byte_len)
            || region.allocation_generation == 0
            || region.allocation_generation == u64::MAX
            || !high_region(region.start_va)
            || !high_region(virtual_end - 1)
            || physical_end > TABLE_ADDR_MASK + 4096
            || !virtual_ranges_are_disjoint_exact_v1(
                region.start_va,
                region.byte_len,
                BOOTINFO_UVA,
                BOOTINFO_RESERVED_PAGE_BYTES_V1,
            )
        {
            return None;
        }
        for previous in &regions[..index] {
            if !virtual_ranges_are_disjoint_exact_v1(
                previous.start_va,
                previous.byte_len,
                region.start_va,
                region.byte_len,
            ) || !virtual_ranges_are_disjoint_exact_v1(
                previous.physical_base,
                previous.byte_len,
                region.physical_base,
                region.byte_len,
            ) {
                return None;
            }
        }
        total = total.checked_add(usize::try_from(region.page_count).ok()?)?;
        if total > INITIAL_IMAGE_EXPORT_MAX_PAGES_V1 as usize {
            return None;
        }
    }
    Some(total)
}

pub(super) fn initial_image_export_allocations_match_exact_with_observer_v1(
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: &[AllocationIdentityV1],
    mut observe: impl FnMut(u64) -> Option<AllocationIdentityV1>,
) -> bool {
    if initial_image_export_mapping_page_count_v1(regions) != Some(allocations.len()) {
        return false;
    }
    let mut ordinal = 0;
    for region in regions {
        for page in 0..region.page_count {
            let physical = region.physical_base + u64::from(page) * 4096;
            let allocation = allocations[ordinal];
            if allocation.domain() != AllocatorDomainV1::UserPage4K
                || allocation.class() != AllocationClassV1::UserData
                || allocation.physical_start() != physical
                || allocation.byte_len() != 4096
                || observe(physical) != Some(allocation)
            {
                return false;
            }
            ordinal += 1;
        }
    }
    ordinal == allocations.len()
}

/// A read-only snapshot supplied by the actual paging context. Copying this
/// record grants no mutation, publication, or reclamation authority.
#[derive(Clone, Copy)]
pub(super) struct InitialImageExportJournalObservationV1 {
    pub(super) root: u64,
    pub(super) root_generation: u64,
    pub(super) allocation_seal_is_current: bool,
    pub(super) final_shootdown_sequence: u64,
    pub(super) journal_len: usize,
}

pub(super) fn initial_image_export_journal_observations_match_exact_v1(
    identity: UnpublishedGenerationIdentityV1,
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: &[AllocationIdentityV1],
    observation: InitialImageExportJournalObservationV1,
    observe: impl FnMut(u64) -> Option<AllocationIdentityV1>,
    mut journal_entry: impl FnMut(usize) -> Option<(u64, u64, u64)>,
    mut expected_descriptor: impl FnMut(u64, u32) -> Option<u64>,
    mut descriptor_at: impl FnMut(u64) -> Option<u64>,
) -> bool {
    if observation.root != identity.root()
        || observation.root_generation != identity.root_generation()
        || !observation.allocation_seal_is_current
        || observation.final_shootdown_sequence == 0
        || observation.journal_len != allocations.len()
        || !initial_image_export_allocations_match_exact_with_observer_v1(
            regions,
            allocations,
            observe,
        )
    {
        return false;
    }
    let mut ordinal = 0;
    for region in regions {
        for page in 0..region.page_count {
            let va = region.start_va + u64::from(page) * 4096;
            let physical = region.physical_base + u64::from(page) * 4096;
            let Some(after) = expected_descriptor(physical, region.guest_perms) else {
                return false;
            };
            if journal_entry(ordinal) != Some((va, 0, after)) || descriptor_at(va) != Some(after) {
                return false;
            }
            ordinal += 1;
        }
    }
    ordinal == observation.journal_len
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::allocator_provenance_core::{
        AllocationOriginV1, AllocationProvenanceLedgerV1,
    };
    use alloc::vec::Vec;

    #[test]
    fn duplicate_virtual_addresses_match_the_complete_staging_order() {
        let mut addresses = StagedVirtualAddresses::default();
        let mut journal = Vec::new();
        for start in [
            0,
            4096,
            8192,
            0,
            6144,
            8192,
            1 << 21,
            4096,
            1 << 21,
            u64::MAX,
        ] {
            let duplicate = addresses.contains(start, &journal, |entry| *entry);
            assert_eq!(duplicate, journal.contains(&start));
            if !duplicate {
                journal.push(start);
                addresses.appended(start, journal.len() - 1);
            }
        }
        assert_eq!(journal, [0, 4096, 8192, 6144, 1 << 21, u64::MAX]);

        let mut ordered = StagedVirtualAddresses::default();
        let mut journal = Vec::new();
        for page in 1..=7338 {
            let start = page * 4096;
            assert!(!ordered.contains(start, &journal, |_| {
                panic!("an address above every journal entry cannot be a duplicate")
            }));
            journal.push(start);
            ordered.appended(start, journal.len() - 1);
        }
    }

    #[test]
    fn fork_heap_before_image_keeps_both_ordered_ranges_searchable() {
        use core::cell::Cell;

        let mut addresses = StagedVirtualAddresses::default();
        let mut journal = Vec::new();
        for base in [0x3_3000_0000, 0x0040_0000] {
            for page in 0..4096 {
                let va = base + page * 8192;
                let probes = Cell::new(0usize);
                assert!(!addresses.contains(va, &journal, |entry| {
                    probes.set(probes.get() + 1);
                    *entry
                }));
                assert!(probes.get() <= 4);
                journal.push(va);
                addresses.appended(va, journal.len() - 1);
            }
        }
        for va in [0x0040_0000, 0x0040_1000, 0x3_3000_2000, 0x3_3000_3000] {
            let probes = Cell::new(0usize);
            let found = addresses.contains(va, &journal, |entry| {
                probes.set(probes.get() + 1);
                *entry
            });
            assert_eq!(found, journal.contains(&va));
            assert!(probes.get() <= 20);
        }
        for va in [0x1000, 0xa000, 0x4000, 0x3000, 0x8000, 0x5000] {
            journal.push(va);
            addresses.appended(va, journal.len() - 1);
        }
        for va in [0x1000, 0xa000, 0x6000, 0x5000, 0x0040_2000] {
            assert_eq!(
                addresses.contains(va, &journal, |entry| *entry),
                journal.contains(&va)
            );
        }
    }

    fn initial_export_regions_for_test(
        first_page_count: u32,
    ) -> [abi::initial_image_export::InitialImageExportRegionProjectionV1;
        abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1] {
        use abi::initial_image_export::{
            INITIAL_IMAGE_EXPORT_REGION_COUNT_V1, INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
            InitialImageExportRegionProjectionV1,
        };
        let mut regions =
            [InitialImageExportRegionProjectionV1::default(); INITIAL_IMAGE_EXPORT_REGION_COUNT_V1];
        let mut offset = 0;
        for (index, region) in regions.iter_mut().enumerate() {
            let page_count = if index == 0 { first_page_count } else { 1 };
            *region = InitialImageExportRegionProjectionV1 {
                index: index as u16,
                writer_domain: INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
                guest_perms: abi::mapping_lease::MAPPING_LEASE_PERM_READ
                    | abi::mapping_lease::MAPPING_LEASE_PERM_WRITE,
                start_va: 0x3_0e00_0000 + offset,
                byte_len: u64::from(page_count) * 4096,
                // This extent observation deliberately differs from per-page
                // allocator generations; neither observation grants authority.
                allocation_generation: 37,
                physical_base: 0x5000_0000 + offset,
                page_count,
                reserved0: 0,
                extent_digest: abi::proof::Digest256::from_bytes([0x5a; 32]),
            };
            offset += region.byte_len;
        }
        regions
    }

    fn initial_export_allocations_for_test(
        regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
             abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    ) -> Vec<AllocationIdentityV1> {
        let mut ledger =
            AllocationProvenanceLedgerV1::<0x6578_706f_7274>::new(AllocatorDomainV1::UserPage4K);
        let mut allocations = Vec::new();
        for region in regions {
            for page in 0..region.page_count {
                allocations.push(
                    ledger
                        .issue_fresh(
                            region.physical_base + u64::from(page) * 4096,
                            AllocationClassV1::UserData,
                            AllocationOriginV1::FreshExtent,
                        )
                        .expect("test allocation")
                        .identity(),
                );
            }
        }
        allocations
    }

    #[test]
    fn initial_export_mapping_geometry_accepts_seven_to_134_pages_and_no_wider_mapping() {
        let minimum = initial_export_regions_for_test(1);
        let maximum = initial_export_regions_for_test(128);
        assert_eq!(
            initial_image_export_mapping_page_count_v1(&minimum),
            Some(7)
        );
        assert_eq!(
            initial_image_export_mapping_page_count_v1(&maximum),
            Some(134)
        );
        assert_eq!(
            initial_image_export_mapping_page_count_v1(&initial_export_regions_for_test(129)),
            None
        );
        let allocations = initial_export_allocations_for_test(&maximum);
        assert!(
            initial_image_export_allocations_match_exact_with_observer_v1(
                &maximum,
                &allocations,
                |physical| allocations
                    .iter()
                    .copied()
                    .find(|id| id.physical_start() == physical),
            )
        );
    }

    #[test]
    fn initial_export_mapping_geometry_rejects_aliases_overflow_and_permission_changes() {
        let valid = initial_export_regions_for_test(1);
        for mutation in 0..12 {
            let mut regions = valid;
            match mutation {
                0 => regions[1].start_va = regions[0].start_va,
                1 => regions[1].physical_base = regions[0].physical_base,
                2 => regions[0].start_va = u64::MAX - 4095,
                3 => regions[0].physical_base = u64::MAX - 4095,
                4 => regions[0].physical_base = TABLE_ADDR_MASK + 4096,
                5 => regions[0].guest_perms |= abi::mapping_lease::MAPPING_LEASE_PERM_EXEC,
                6 => {
                    regions[0].writer_domain =
                        abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1;
                }
                7 => regions[0].start_va = 0x4000,
                8 => regions[0].reserved0 = 1,
                9 => regions[0].index = 1,
                10 => regions[0].page_count = 2,
                11 => regions[0].byte_len = 0,
                _ => unreachable!(),
            }
            assert_eq!(
                initial_image_export_mapping_page_count_v1(&regions),
                None,
                "mutation {mutation}"
            );
        }
    }

    #[test]
    fn initial_export_allocations_reject_missing_reordered_stale_and_wrong_class() {
        let regions = initial_export_regions_for_test(2);
        let allocations = initial_export_allocations_for_test(&regions);
        let observe = |physical| {
            allocations
                .iter()
                .copied()
                .find(|id| id.physical_start() == physical)
        };
        assert!(
            !initial_image_export_allocations_match_exact_with_observer_v1(
                &regions,
                &allocations[..allocations.len() - 1],
                observe,
            )
        );
        let mut reordered = allocations.clone();
        reordered.swap(0, 1);
        assert!(
            !initial_image_export_allocations_match_exact_with_observer_v1(
                &regions, &reordered, observe,
            )
        );
        assert!(
            !initial_image_export_allocations_match_exact_with_observer_v1(
                &regions,
                &allocations,
                |physical| if physical == allocations[0].physical_start() {
                    None
                } else {
                    observe(physical)
                },
            )
        );
        let mut ledger =
            AllocationProvenanceLedgerV1::<0x7461_626c_65>::new(AllocatorDomainV1::UserPage4K);
        let mut wrong_class = allocations.clone();
        wrong_class[0] = ledger
            .issue_fresh(
                allocations[0].physical_start(),
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .expect("table identity")
            .identity();
        assert!(
            !initial_image_export_allocations_match_exact_with_observer_v1(
                &regions,
                &wrong_class,
                |physical| wrong_class
                    .iter()
                    .copied()
                    .find(|id| id.physical_start() == physical),
            )
        );
        let mut recycled_ledger =
            AllocationProvenanceLedgerV1::<0x6162_61>::new(AllocatorDomainV1::UserPage4K);
        let original = recycled_ledger
            .issue_fresh(
                allocations[0].physical_start(),
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .expect("original allocation");
        let old_identity = original.identity();
        let returned = recycled_ledger
            .reserve_return(original)
            .expect("return reservation");
        recycled_ledger.commit_return_infallible(returned);
        let recycled = recycled_ledger
            .issue_recycled(AllocationClassV1::UserData)
            .expect("recycled allocation")
            .identity();
        assert_eq!(old_identity.physical_start(), recycled.physical_start());
        assert_ne!(old_identity.generation(), recycled.generation());
        let mut stale = allocations.clone();
        stale[0] = old_identity;
        assert!(
            !initial_image_export_allocations_match_exact_with_observer_v1(
                &regions,
                &stale,
                |physical| if physical == recycled.physical_start() {
                    Some(recycled)
                } else {
                    observe(physical)
                },
            )
        );
    }

    #[test]
    fn initial_export_journal_rejects_foreign_root_missing_leaf_and_changed_preimage() {
        let regions = initial_export_regions_for_test(2);
        let allocations = initial_export_allocations_for_test(&regions);
        let pid = (0x72u32 << abi::proc::PID_INDEX_BITS_V1)
            | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
        let identity =
            UnpublishedGenerationIdentityV1::try_new(pid, 0x7100_0000, 11, u64::from(pid))
                .expect("test root observation");
        // Fixed descriptor observations, independent of the journal under test.
        // The production adapter uses the actual architecture encoder instead.
        let mut descriptor_fixture = Vec::new();
        for region in regions {
            for page in 0..region.page_count {
                let physical = region.physical_base + u64::from(page) * 4096;
                descriptor_fixture.push((
                    region.start_va + u64::from(page) * 4096,
                    physical,
                    region.guest_perms,
                    physical | 0x0060_0000_0000_0743,
                ));
            }
        }
        let journal: Vec<_> = descriptor_fixture
            .iter()
            .map(|&(va, _, _, after)| Some((va, 0, after)))
            .collect();
        let read_exact = |va| {
            descriptor_fixture
                .iter()
                .find(|&&(actual, _, _, _)| actual == va)
                .map(|&(_, _, _, after)| after)
        };
        let expected_descriptor = |physical, perms| {
            descriptor_fixture
                .iter()
                .find(|&&(_, actual, actual_perms, _)| actual == physical && actual_perms == perms)
                .map(|&(_, _, _, after)| after)
        };
        let observe = |physical| {
            allocations
                .iter()
                .copied()
                .find(|id| id.physical_start() == physical)
        };
        let observation = InitialImageExportJournalObservationV1 {
            root: identity.root(),
            root_generation: identity.root_generation(),
            allocation_seal_is_current: true,
            final_shootdown_sequence: 1,
            journal_len: journal.len(),
        };
        assert!(initial_image_export_journal_observations_match_exact_v1(
            identity,
            &regions,
            &allocations,
            observation,
            observe,
            |index| journal[index],
            expected_descriptor,
            read_exact,
        ));
        for mutation in 0..9 {
            let mut changed = journal.clone();
            let mut changed_observation = observation;
            match mutation {
                0 => changed_observation.root += 4096,
                1 => changed_observation.root_generation += 1,
                2 => changed_observation.allocation_seal_is_current = false,
                3 => changed_observation.final_shootdown_sequence = 0,
                4 => {
                    changed.pop();
                }
                5 => changed.swap(0, 1),
                6 => changed[0].as_mut().unwrap().1 = 1,
                7 => changed[0] = None,
                8 => changed[0].as_mut().unwrap().2 ^= 1,
                _ => unreachable!(),
            }
            changed_observation.journal_len = changed.len();
            assert!(
                !initial_image_export_journal_observations_match_exact_v1(
                    identity,
                    &regions,
                    &allocations,
                    changed_observation,
                    observe,
                    |index| changed[index],
                    expected_descriptor,
                    read_exact,
                ),
                "mutation {mutation}"
            );
        }
        assert!(!initial_image_export_journal_observations_match_exact_v1(
            identity,
            &regions,
            &allocations,
            observation,
            observe,
            |index| journal[index],
            expected_descriptor,
            |_| None,
        ));
        assert!(!initial_image_export_journal_observations_match_exact_v1(
            identity,
            &regions,
            &allocations,
            observation,
            observe,
            |index| journal[index],
            expected_descriptor,
            |_| Some(0),
        ));
        assert!(!initial_image_export_journal_observations_match_exact_v1(
            identity,
            &regions,
            &allocations,
            observation,
            observe,
            |index| journal[index],
            |_, _| None,
            read_exact,
        ));
    }
}

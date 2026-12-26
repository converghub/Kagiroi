//! Architecture-neutral ProcMem group-exit preparation rules.
//!
//! This module deliberately consumes immutable observations only. It owns no
//! page-table, allocator, resource-table, or process-table mutation authority.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExactLeafJournalBindErrorV1 {
    Busy,
    NoMemory,
}

/// Bind the original leaf journal only after its complete VA set is unique.
/// Scratch holds addresses alone; input order and allocation remain unchanged.
/// This preparation finishes before the composed reclaim RES frontier.
pub(crate) fn bind_exact_leaf_journal_v1<T>(
    slot: &mut Option<Vec<T>>,
    expected_count: usize,
    leaves: Vec<T>,
    virtual_address: impl FnMut(&T) -> u64,
) -> Result<(), (ExactLeafJournalBindErrorV1, Vec<T>)> {
    bind_exact_leaf_journal_with_reserve(
        slot,
        expected_count,
        leaves,
        virtual_address,
        |scratch, len| scratch.try_reserve_exact(len).map_err(|_| ()),
    )
}

fn bind_exact_leaf_journal_with_reserve<T>(
    slot: &mut Option<Vec<T>>,
    expected_count: usize,
    leaves: Vec<T>,
    virtual_address: impl FnMut(&T) -> u64,
    reserve: impl FnOnce(&mut Vec<u64>, usize) -> Result<(), ()>,
) -> Result<(), (ExactLeafJournalBindErrorV1, Vec<T>)> {
    if slot.is_some() || leaves.len() != expected_count {
        return Err((ExactLeafJournalBindErrorV1::Busy, leaves));
    }
    if leaves.len() > 1 {
        let mut addresses = Vec::new();
        if reserve(&mut addresses, leaves.len()).is_err() {
            return Err((ExactLeafJournalBindErrorV1::NoMemory, leaves));
        }
        addresses.extend(leaves.iter().map(virtual_address));
        addresses.sort_unstable();
        if addresses.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err((ExactLeafJournalBindErrorV1::Busy, leaves));
        }
    }
    *slot = Some(leaves);
    Ok(())
}

#[cfg(test)]
mod exact_leaf_journal_tests {
    use super::*;
    use core::cell::Cell;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Leaf {
        va: u64,
        descriptor: u64,
        physical: u64,
    }

    fn leaves(len: usize) -> Vec<Leaf> {
        (0..len)
            .map(|i| Leaf {
                va: (i as u64 + 1) * 4096,
                descriptor: (i as u64 + 11) * 4096 | 3,
                physical: (i as u64 + 11) * 4096,
            })
            .collect()
    }

    fn buffer<T>(rows: &Vec<T>) -> (usize, usize, usize) {
        (rows.as_ptr() as usize, rows.len(), rows.capacity())
    }

    fn dense_duplicate(rows: &[Leaf]) -> bool {
        rows.iter()
            .enumerate()
            .any(|(i, leaf)| rows[i + 1..].iter().any(|other| other.va == leaf.va))
    }

    #[test]
    fn exact_leaf_binding_matches_dense_without_reordering_original_journal() {
        for len in [0, 1, 2, 19, 1024, 8192] {
            let mut rows = leaves(len);
            rows.reverse();
            if len > 0 {
                rows.rotate_left(17 % len);
            }
            let expected = rows.clone();
            let allocation = buffer(&rows);
            let mut slot = None;
            assert_eq!(
                bind_exact_leaf_journal_v1(&mut slot, len, rows, |leaf| leaf.va),
                Ok(())
            );
            let bound = slot.as_ref().unwrap();
            assert_eq!(bound, &expected);
            assert_eq!(buffer(bound), allocation);
            if len <= 1024 {
                assert!(!dense_duplicate(bound));
            }
            if len > 1 {
                let mut duplicate = expected.clone();
                duplicate[0].va = duplicate[len - 1].va;
                assert!(dense_duplicate(&duplicate));
                let original = duplicate.clone();
                let allocation = buffer(&duplicate);
                let mut slot = None;
                let (error, returned) =
                    bind_exact_leaf_journal_v1(&mut slot, len, duplicate, |leaf| leaf.va)
                        .unwrap_err();
                assert_eq!(error, ExactLeafJournalBindErrorV1::Busy);
                assert!(slot.is_none());
                assert_eq!(returned, original);
                assert_eq!(buffer(&returned), allocation);
            }
        }
    }

    #[test]
    fn exact_leaf_binding_uses_va_only_and_preserves_existing_owner() {
        let mut rows = leaves(4);
        rows[3].va = rows[0].va;
        assert_ne!(rows[3].physical, rows[0].physical);
        assert_ne!(rows[3].descriptor, rows[0].descriptor);
        let original = rows.clone();
        let allocation = buffer(&rows);
        let mut slot = None;
        let (error, returned) =
            bind_exact_leaf_journal_v1(&mut slot, 4, rows, |leaf| leaf.va).unwrap_err();
        assert_eq!(error, ExactLeafJournalBindErrorV1::Busy);
        assert_eq!(returned, original);
        assert_eq!(buffer(&returned), allocation);
        assert!(slot.is_none());

        let mut rows = leaves(4);
        rows[3].physical = rows[0].physical;
        rows[3].descriptor = rows[0].descriptor;
        assert!(!dense_duplicate(&rows));
        let allocation = buffer(&rows);
        let original = rows.clone();
        assert_eq!(
            bind_exact_leaf_journal_v1(&mut slot, 4, rows, |leaf| leaf.va),
            Ok(())
        );
        assert_eq!(slot.as_ref().unwrap(), &original);
        assert_eq!(buffer(slot.as_ref().unwrap()), allocation);
        let existing = original;
        let existing_allocation = allocation;

        let rows = leaves(3);
        let original = rows.clone();
        let allocation = buffer(&rows);
        let (error, returned) = bind_exact_leaf_journal_with_reserve(
            &mut slot,
            3,
            rows,
            |leaf| leaf.va,
            |_, _| panic!("already bound must not reserve"),
        )
        .unwrap_err();
        assert_eq!(error, ExactLeafJournalBindErrorV1::Busy);
        assert_eq!(returned, original);
        assert_eq!(buffer(&returned), allocation);
        assert_eq!(buffer(slot.as_ref().unwrap()), existing_allocation);
        assert_eq!(slot.as_ref().unwrap(), &existing);
    }

    #[test]
    fn exact_leaf_binding_reserve_failure_and_count_mismatch_leave_both_owners_intact() {
        let mut slot = None;
        let rows = leaves(4);
        let original = rows.clone();
        let allocation = buffer(&rows);
        let (error, rows) = bind_exact_leaf_journal_with_reserve(
            &mut slot,
            5,
            rows,
            |leaf| leaf.va,
            |_, _| panic!("count mismatch must not reserve"),
        )
        .unwrap_err();
        assert_eq!(error, ExactLeafJournalBindErrorV1::Busy);
        assert_eq!(rows, original);
        assert_eq!(buffer(&rows), allocation);
        assert!(slot.is_none());

        let reserves = Cell::new(0);
        let reads = Cell::new(0);
        let (error, rows) = bind_exact_leaf_journal_with_reserve(
            &mut slot,
            4,
            rows,
            |leaf| {
                reads.set(reads.get() + 1);
                leaf.va
            },
            |_, len| {
                assert_eq!(len, 4);
                reserves.set(reserves.get() + 1);
                Err(())
            },
        )
        .unwrap_err();
        assert_eq!(error, ExactLeafJournalBindErrorV1::NoMemory);
        assert_eq!(reserves.get(), 1);
        assert_eq!(reads.get(), 0);
        assert_eq!(rows, original);
        assert_eq!(buffer(&rows), allocation);
        assert!(slot.is_none());

        assert_eq!(
            bind_exact_leaf_journal_with_reserve(
                &mut slot,
                4,
                rows,
                |leaf| {
                    reads.set(reads.get() + 1);
                    leaf.va
                },
                |scratch, len| {
                    reserves.set(reserves.get() + 1);
                    scratch.try_reserve_exact(len).map_err(|_| ())
                }
            ),
            Ok(())
        );
        assert_eq!(reserves.get(), 2);
        assert_eq!(reads.get(), 4);
        assert_eq!(slot.as_ref().unwrap(), &original);
        assert_eq!(buffer(slot.as_ref().unwrap()), allocation);

        for len in [0, 1] {
            let mut slot = None;
            let rows = leaves(len);
            let allocation = buffer(&rows);
            assert_eq!(
                bind_exact_leaf_journal_with_reserve(
                    &mut slot,
                    len,
                    rows,
                    |leaf| leaf.va,
                    |_, _| panic!("zero/one leaf needs no scratch")
                ),
                Ok(())
            );
            assert_eq!(buffer(slot.as_ref().unwrap()), allocation);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcMemGroupExitCoreError {
    InvalidOwnerObservation,
    PhysicalRangeOverflow,
    InvalidBackingResourceOwnership,
    ConflictingResourceAction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcMemOwnerObservationV1 {
    pub pid: u32,
    pub index: usize,
    pub raw_owner_pid: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcMemOwnerSlotObservationV1 {
    pub index: usize,
    pub raw_owner_pid: u32,
    pub raw_owner_index: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackingOwnershipClassV1 {
    ExternalBorrowed,
    UserPagePoolOwned,
    UserBlockPoolOwned,
}

/// Check complete, unambiguous backing coverage for a resident VMA made of
/// 4 KiB pages or 2 MiB blocks. This is an observation rule only; architecture
/// callers independently bind each receipt to the actual descriptor and
/// allocator/resource generation. Lazy VMAs must not use this resident rule.
pub fn resident_area_backing_coverage_is_complete(
    start: u64,
    byte_len: u64,
    ownership: BackingOwnershipClassV1,
    blocks: impl Iterator<Item = (u64, BackingOwnershipClassV1)> + Clone,
    has_pages: impl Fn(u64, u64) -> bool,
    pages_cover: impl Fn(u64, u64) -> bool,
) -> bool {
    const PAGE: u64 = 4096;
    const BLOCK: u64 = 2 * 1024 * 1024;
    let Some(end) = start.checked_add(byte_len) else {
        return false;
    };
    if byte_len == 0 || start % PAGE != 0 || byte_len % PAGE != 0 {
        return false;
    }
    let mut va = start;
    while va < end {
        let block_start = va & !(BLOCK - 1);
        let mut matching_blocks = blocks.clone().filter(|(base, _)| *base == block_start);
        let block = matching_blocks.next();
        if matching_blocks.next().is_some() {
            return false;
        }
        let block_end = block_start.checked_add(BLOCK);
        let next = if let Some((_, owner)) = block {
            let Some(block_end) = block_end else {
                return false;
            };
            if owner != ownership
                || owner == BackingOwnershipClassV1::UserPagePoolOwned
                || has_pages(block_start, block_end)
            {
                return false;
            }
            block_end
        } else {
            let limit = end.min(block_end.unwrap_or(end));
            if ownership == BackingOwnershipClassV1::UserBlockPoolOwned || !pages_cover(va, limit) {
                return false;
            }
            limit
        };
        va = next;
    }
    true
}

#[cfg(test)]
mod resident_area_coverage_tests {
    use super::{BackingOwnershipClassV1, BackingOwnershipClassV1::*};

    fn complete(
        start: u64,
        len: u64,
        owner: BackingOwnershipClassV1,
        blocks: impl Iterator<Item = (u64, BackingOwnershipClassV1)> + Clone,
        pages: impl Iterator<Item = (u64, BackingOwnershipClassV1)> + Clone,
    ) -> bool {
        super::resident_area_backing_coverage_is_complete(
            start,
            len,
            owner,
            blocks,
            |lo, hi| pages.clone().any(|(va, _)| va >= lo && va < hi),
            |lo, hi| {
                (lo..hi).step_by(4096).all(|va| {
                    let mut matches = pages.clone().filter(|&(address, _)| address == va);
                    matches.next() == Some((va, owner)) && matches.next().is_none()
                })
            },
        )
    }

    #[test]
    fn resident_pages_and_coarse_blocks_are_nonempty_positive_inputs() {
        assert!(complete(
            0x400000,
            8192,
            UserPagePoolOwned,
            [].into_iter(),
            [(0x400000, UserPagePoolOwned), (0x401000, UserPagePoolOwned)].into_iter()
        ));
        assert!(complete(
            0x201000,
            4096,
            UserBlockPoolOwned,
            [(0x200000, UserBlockPoolOwned)].into_iter(),
            [].into_iter()
        ));
        assert!(complete(
            0x200000,
            0x201000,
            ExternalBorrowed,
            [(0x200000, ExternalBorrowed)].into_iter(),
            [(0x400000, ExternalBorrowed)].into_iter()
        ));
    }

    #[test]
    fn holes_wrong_owner_and_wrong_granule_are_rejected() {
        for pages in [
            [(0x400000, UserPagePoolOwned), (0x402000, UserPagePoolOwned)],
            [(0x400000, UserPagePoolOwned), (0x401000, ExternalBorrowed)],
        ] {
            assert!(!complete(
                0x400000,
                8192,
                UserPagePoolOwned,
                [].into_iter(),
                pages.into_iter()
            ));
        }
        assert!(!complete(
            0x400000,
            4096,
            UserPagePoolOwned,
            [(0x400000, UserPagePoolOwned)].into_iter(),
            [].into_iter()
        ));
        assert!(!complete(
            0x400000,
            4096,
            UserBlockPoolOwned,
            [].into_iter(),
            [(0x400000, UserBlockPoolOwned)].into_iter()
        ));
    }

    #[test]
    fn duplicate_or_overlapping_receipts_cannot_hide_behind_a_block() {
        assert!(!complete(
            0x400000,
            4096,
            ExternalBorrowed,
            [(0x400000, ExternalBorrowed), (0x400000, ExternalBorrowed)].into_iter(),
            [].into_iter()
        ));
        assert!(!complete(
            0x400000,
            4096,
            ExternalBorrowed,
            [].into_iter(),
            [(0x400000, ExternalBorrowed), (0x400000, ExternalBorrowed)].into_iter()
        ));
        assert!(!complete(
            0x400000,
            4096,
            ExternalBorrowed,
            [(0x400000, ExternalBorrowed)].into_iter(),
            [(0x401000, ExternalBorrowed)].into_iter()
        ));
    }

    #[test]
    fn empty_unaligned_and_wrapping_ranges_are_rejected() {
        for (start, len) in [
            (0x400000, 0),
            (0x400001, 4096),
            (0x400000, 1),
            (u64::MAX - 4095, 4096),
        ] {
            assert!(!complete(
                start,
                len,
                UserPagePoolOwned,
                [].into_iter(),
                [].into_iter()
            ));
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackingResourceDispositionV1 {
    NoResource,
    Release,
    Retain,
    RetainKernelPool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhysicalBackingDispositionV1 {
    RetainExternal,
    ReclaimToPagePool,
}

/// Keeps resource-table lifetime independent from physical-frame lifetime.
/// A resource can be released while borrowed physical backing is retained, or
/// retained for the kernel pool while physical backing returns to that pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackingTerminalDispositionV1 {
    pub resource: BackingResourceDispositionV1,
    pub physical: PhysicalBackingDispositionV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceTerminalActionV1 {
    pub resource_id: u32,
    pub owner_pid: u32,
    pub generation: u16,
    pub disposition: BackingResourceDispositionV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceIdentityWitnessV1 {
    pub resource_id: u32,
    pub owner_pid: u32,
    pub generation: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceTerminalActionMergeV1 {
    Insert,
    ExactDuplicate,
}

/// Architecture-neutral resource reservation action consumed by the ProcMem
/// adapter. This preserves mechanism only; root membership and successor
/// policy are decided before conversion by the group-exit core.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(
    dead_code,
    reason = "used by the AArch64 ProcMem adapter; standalone host facade tests this core directly"
)]
pub(crate) enum ResourceReservationActionV1 {
    Release,
    RetainLocked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(
    dead_code,
    reason = "used by the AArch64 ProcMem adapter; standalone host facade tests this core directly"
)]
pub(crate) struct ResourceReservationWitnessV1 {
    pub(crate) resource_id: u32,
    pub(crate) owner_pid: u32,
    pub(crate) generation: u16,
    pub(crate) action: ResourceReservationActionV1,
}

pub fn resource_terminal_action_from_disposition(
    disposition: BackingResourceDispositionV1,
    witness: Option<ResourceIdentityWitnessV1>,
) -> Result<Option<ResourceTerminalActionV1>, ProcMemGroupExitCoreError> {
    match (disposition, witness) {
        (BackingResourceDispositionV1::NoResource, None) => Ok(None),
        (BackingResourceDispositionV1::NoResource, Some(_)) | (_, None) => {
            Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
        }
        (disposition, Some(witness)) => {
            let action = ResourceTerminalActionV1 {
                resource_id: witness.resource_id,
                owner_pid: witness.owner_pid,
                generation: witness.generation,
                disposition,
            };
            normalize_resource_terminal_action(&[], action)?;
            Ok(Some(action))
        }
    }
}

/// Classifies one resource action against an already-normalized action set.
/// Exact aliases collapse to one terminal action; any other reuse of the same
/// ResId fails closed before a resource reservation or mutation exists.
pub fn normalize_resource_terminal_action(
    existing: &[ResourceTerminalActionV1],
    candidate: ResourceTerminalActionV1,
) -> Result<ResourceTerminalActionMergeV1, ProcMemGroupExitCoreError> {
    if matches!(candidate.generation, 0 | u16::MAX)
        || candidate.disposition == BackingResourceDispositionV1::NoResource
        || (candidate.disposition == BackingResourceDispositionV1::Release
            && candidate.owner_pid == 0)
        || (candidate.disposition == BackingResourceDispositionV1::RetainKernelPool
            && candidate.owner_pid != 0)
    {
        return Err(ProcMemGroupExitCoreError::ConflictingResourceAction);
    }
    let mut exact_duplicate = false;
    for action in existing
        .iter()
        .filter(|action| action.resource_id == candidate.resource_id)
    {
        if *action != candidate {
            return Err(ProcMemGroupExitCoreError::ConflictingResourceAction);
        }
        exact_duplicate = true;
    }
    if exact_duplicate {
        Ok(ResourceTerminalActionMergeV1::ExactDuplicate)
    } else {
        Ok(ResourceTerminalActionMergeV1::Insert)
    }
}

/// Convert one normalized last-root action into the exact reservation witness.
/// `NoResource` has no identity to reserve and is therefore rejected rather
/// than silently manufacturing an action.
#[allow(
    dead_code,
    reason = "used by the AArch64 ProcMem adapter; standalone host facade tests this core directly"
)]
pub(crate) fn resource_reservation_witness_from_terminal_action(
    source: ResourceTerminalActionV1,
) -> Result<ResourceReservationWitnessV1, ProcMemGroupExitCoreError> {
    normalize_resource_terminal_action(&[], source)?;
    let action = match source.disposition {
        BackingResourceDispositionV1::NoResource => {
            return Err(ProcMemGroupExitCoreError::ConflictingResourceAction);
        }
        BackingResourceDispositionV1::Release => ResourceReservationActionV1::Release,
        BackingResourceDispositionV1::Retain | BackingResourceDispositionV1::RetainKernelPool => {
            ResourceReservationActionV1::RetainLocked
        }
    };
    Ok(ResourceReservationWitnessV1 {
        resource_id: source.resource_id,
        owner_pid: source.owner_pid,
        generation: source.generation,
        action,
    })
}

/// Validates the complete owner observation and returns its canonical owner.
///
/// `all_slots` must contain exactly `expected_slot_count` entries with indices
/// `0..expected_slot_count` in order. Consequently an outsider slot that
/// directly or indirectly aliases any member is rejected; a caller may not
/// hide such an alias by presenting only group-local slots.
pub fn validate_canonical_owner_observation(
    root_members: &[u32],
    member_observations: &[ProcMemOwnerObservationV1],
    all_slots: &[ProcMemOwnerSlotObservationV1],
    expected_slot_count: usize,
) -> Result<u32, ProcMemGroupExitCoreError> {
    if root_members.is_empty()
        || root_members.len() != member_observations.len()
        || all_slots.len() != expected_slot_count
        || all_slots.iter().enumerate().any(|(expected_index, slot)| {
            slot.index != expected_index
                || (slot.raw_owner_pid == 0) != slot.raw_owner_index.is_none()
                || slot
                    .raw_owner_index
                    .is_some_and(|owner_index| owner_index >= expected_slot_count)
        })
    {
        return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
    }
    if root_members.windows(2).any(|pair| pair[0] >= pair[1])
        || root_members
            .iter()
            .zip(member_observations)
            .any(|(member, observation)| *member != observation.pid)
        || member_observations
            .iter()
            .enumerate()
            .any(|(position, observation)| {
                member_observations[position + 1..]
                    .iter()
                    .any(|candidate| candidate.index == observation.index)
            })
        || all_slots
            .windows(2)
            .any(|pair| pair[0].index >= pair[1].index)
    {
        return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
    }

    let mut canonical_owner = None;
    for member in root_members {
        let observation = member_observations
            .iter()
            .find(|observation| observation.pid == *member)
            .ok_or(ProcMemGroupExitCoreError::InvalidOwnerObservation)?;
        if member_observations
            .iter()
            .any(|other| other.pid != observation.pid && other.index == observation.index)
            || all_slots
                .iter()
                .find(|slot| slot.index == observation.index)
                .is_none_or(|slot| slot.raw_owner_pid != observation.raw_owner_pid)
        {
            return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
        }
        let resolved_owner = if observation.raw_owner_pid == 0 {
            observation.pid
        } else {
            observation.raw_owner_pid
        };
        if canonical_owner
            .replace(resolved_owner)
            .is_some_and(|owner| owner != resolved_owner)
        {
            return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
        }
    }

    let owner = canonical_owner.ok_or(ProcMemGroupExitCoreError::InvalidOwnerObservation)?;
    if root_members.binary_search(&owner).is_err()
        || member_observations
            .iter()
            .find(|observation| observation.pid == owner)
            .is_none_or(|observation| observation.raw_owner_pid != 0)
    {
        return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
    }

    for slot in all_slots {
        if slot.raw_owner_pid != 0
            && member_observations
                .iter()
                .all(|member| member.index != slot.index)
            && (root_members.binary_search(&slot.raw_owner_pid).is_ok()
                || slot.raw_owner_index.is_some_and(|owner_index| {
                    member_observations
                        .iter()
                        .any(|member| member.index == owner_index)
                }))
        {
            return Err(ProcMemGroupExitCoreError::InvalidOwnerObservation);
        }
    }
    Ok(owner)
}

pub fn physical_ranges_overlap(
    first_start: u64,
    first_len: u64,
    second_start: u64,
    second_len: u64,
) -> Result<bool, ProcMemGroupExitCoreError> {
    let first_end = first_start
        .checked_add(first_len)
        .ok_or(ProcMemGroupExitCoreError::PhysicalRangeOverflow)?;
    let second_end = second_start
        .checked_add(second_len)
        .ok_or(ProcMemGroupExitCoreError::PhysicalRangeOverflow)?;
    Ok(first_start < second_end && second_start < first_end)
}

/// Sort the two caller-owned preflight journals in physical order. Only
/// exact aliases of externally retained data pages may share a frame.
pub(crate) fn reclaim_backings_are_disjoint<P, B>(
    pages: &mut [P],
    blocks: &mut [B],
    page: impl Fn(&P) -> (u64, bool),
    block: impl Fn(&B) -> u64,
    table_spans: impl IntoIterator<Item = (u64, u64)>,
) -> bool {
    const PAGE: u64 = 4096;
    const BLOCK: u64 = 2 << 20;
    fn intersects<T>(
        rows: &[T],
        width: u64,
        start: u64,
        end: u64,
        address: impl Fn(&T) -> u64,
    ) -> bool {
        let i = rows.partition_point(|r| address(r) < end);
        i != 0
            && physical_ranges_overlap(address(&rows[i - 1]), width, start, end - start)
                .unwrap_or(true)
    }
    pages.sort_unstable_by_key(|p| page(p).0);
    blocks.sort_unstable_by_key(&block);
    if pages
        .iter()
        .any(|p| page(p).0 % PAGE != 0 || page(p).0.checked_add(PAGE).is_none())
        || blocks
            .iter()
            .any(|b| block(b) % BLOCK != 0 || block(b).checked_add(BLOCK).is_none())
        || pages.windows(2).any(|w| {
            let (a, borrowed_a) = page(&w[0]);
            let (b, borrowed_b) = page(&w[1]);
            a == b && !(borrowed_a && borrowed_b)
        })
        || blocks.windows(2).any(|w| block(&w[0]) == block(&w[1]))
    {
        return false;
    }
    if blocks.iter().any(|b| {
        let start = block(b);
        intersects(pages, PAGE, start, start + BLOCK, |p| page(p).0)
    }) {
        return false;
    }
    table_spans.into_iter().all(|(start, length)| {
        length > 0
            && start.checked_add(length).is_some_and(|end| {
                !intersects(pages, PAGE, start, end, |p| page(p).0)
                    && !intersects(blocks, BLOCK, start, end, &block)
            })
    })
}

pub fn classify_backing_resource_disposition(
    ownership: BackingOwnershipClassV1,
    resource_owner_pid: Option<u32>,
    root_members: &[u32],
    exiting_members: &[u32],
) -> Result<BackingTerminalDispositionV1, ProcMemGroupExitCoreError> {
    if ownership == BackingOwnershipClassV1::UserBlockPoolOwned {
        return Err(ProcMemGroupExitCoreError::InvalidBackingResourceOwnership);
    }
    let physical = match ownership {
        BackingOwnershipClassV1::ExternalBorrowed => PhysicalBackingDispositionV1::RetainExternal,
        BackingOwnershipClassV1::UserPagePoolOwned => {
            PhysicalBackingDispositionV1::ReclaimToPagePool
        }
        BackingOwnershipClassV1::UserBlockPoolOwned => unreachable!(),
    };
    let resource = match (ownership, resource_owner_pid) {
        (_, None) => BackingResourceDispositionV1::NoResource,
        (BackingOwnershipClassV1::ExternalBorrowed, Some(owner)) => {
            if root_members.binary_search(&owner).is_ok()
                || exiting_members.binary_search(&owner).is_ok()
            {
                BackingResourceDispositionV1::Release
            } else {
                BackingResourceDispositionV1::Retain
            }
        }
        (BackingOwnershipClassV1::UserPagePoolOwned, Some(0)) => {
            BackingResourceDispositionV1::RetainKernelPool
        }
        (BackingOwnershipClassV1::UserPagePoolOwned, Some(owner))
            if root_members.binary_search(&owner).is_ok()
                || exiting_members.binary_search(&owner).is_ok() =>
        {
            BackingResourceDispositionV1::Release
        }
        (BackingOwnershipClassV1::UserPagePoolOwned, Some(_))
        | (BackingOwnershipClassV1::UserBlockPoolOwned, _) => {
            return Err(ProcMemGroupExitCoreError::InvalidBackingResourceOwnership);
        }
    };
    Ok(BackingTerminalDispositionV1 { resource, physical })
}

#[cfg(test)]
fn disposition(
    resource: BackingResourceDispositionV1,
    physical: PhysicalBackingDispositionV1,
) -> Result<BackingTerminalDispositionV1, ProcMemGroupExitCoreError> {
    Ok(BackingTerminalDispositionV1 { resource, physical })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner_slot(
        index: usize,
        raw_owner_pid: u32,
        raw_owner_index: Option<usize>,
    ) -> ProcMemOwnerSlotObservationV1 {
        ProcMemOwnerSlotObservationV1 {
            index,
            raw_owner_pid,
            raw_owner_index,
        }
    }

    #[test]
    fn canonical_owner_accepts_complete_shared_observation() {
        let members = [
            ProcMemOwnerObservationV1 {
                pid: 7,
                index: 1,
                raw_owner_pid: 7,
            },
            ProcMemOwnerObservationV1 {
                pid: 9,
                index: 2,
                raw_owner_pid: 0,
            },
        ];
        let slots = [
            owner_slot(0, 0, None),
            owner_slot(1, 9, Some(2)),
            owner_slot(2, 0, None),
        ];
        let members = [
            ProcMemOwnerObservationV1 {
                raw_owner_pid: 9,
                ..members[0]
            },
            members[1],
        ];
        assert_eq!(
            validate_canonical_owner_observation(&[7, 9], &members, &slots, 3),
            Ok(9)
        );
    }

    #[test]
    fn canonical_owner_rejects_direct_member_index_alias() {
        let members = [
            ProcMemOwnerObservationV1 {
                pid: 7,
                index: 1,
                raw_owner_pid: 0,
            },
            ProcMemOwnerObservationV1 {
                pid: 9,
                index: 1,
                raw_owner_pid: 7,
            },
        ];
        assert_eq!(
            validate_canonical_owner_observation(&[7, 9], &members, &[], 0),
            Err(ProcMemGroupExitCoreError::InvalidOwnerObservation)
        );
    }

    #[test]
    fn canonical_owner_rejects_member_observation_outside_complete_slots() {
        let members = [ProcMemOwnerObservationV1 {
            pid: 7,
            index: 3,
            raw_owner_pid: 0,
        }];
        let slots = [
            owner_slot(0, 0, None),
            owner_slot(1, 0, None),
            owner_slot(2, 0, None),
        ];
        assert_eq!(
            validate_canonical_owner_observation(&[7], &members, &slots, 3),
            Err(ProcMemGroupExitCoreError::InvalidOwnerObservation)
        );
    }

    #[test]
    fn canonical_owner_rejects_stale_generation_outsider_index_alias() {
        let members = [
            ProcMemOwnerObservationV1 {
                pid: 0x2001,
                index: 1,
                raw_owner_pid: 0x2002,
            },
            ProcMemOwnerObservationV1 {
                pid: 0x2002,
                index: 2,
                raw_owner_pid: 0,
            },
        ];
        let slots = [
            owner_slot(0, 0, None),
            owner_slot(1, 0x2002, Some(2)),
            owner_slot(2, 0, None),
            // Generation 1 is stale, but it still resolves ProcMem through
            // the live generation-2 owner's slot index.
            owner_slot(3, 0x1002, Some(2)),
        ];
        assert_eq!(
            validate_canonical_owner_observation(&[0x2001, 0x2002], &members, &slots, slots.len(),),
            Err(ProcMemGroupExitCoreError::InvalidOwnerObservation)
        );
    }

    #[test]
    fn canonical_owner_rejects_incomplete_raw_owner_index_observation() {
        let members = [
            ProcMemOwnerObservationV1 {
                pid: 7,
                index: 1,
                raw_owner_pid: 9,
            },
            ProcMemOwnerObservationV1 {
                pid: 9,
                index: 2,
                raw_owner_pid: 0,
            },
        ];
        for malformed in [owner_slot(0, 7, None), owner_slot(0, 0, Some(1))] {
            let slots = [malformed, owner_slot(1, 9, Some(2)), owner_slot(2, 0, None)];
            assert_eq!(
                validate_canonical_owner_observation(&[7, 9], &members, &slots, slots.len()),
                Err(ProcMemGroupExitCoreError::InvalidOwnerObservation)
            );
        }
    }

    #[test]
    fn indexed_reclaim_decides_the_same_aliases_and_intersections_as_the_full_scan() {
        const PAGE: u64 = 4096;
        const BLOCK: u64 = 2 << 20;
        let check = |p: &[(u64, bool)], b: &[u64], t: &[(u64, u64)]| {
            let full_scan = p.iter().enumerate().all(|(i, &(start, borrowed))| {
                p[i + 1..]
                    .iter()
                    .all(|&(other, external)| start != other || (borrowed && external))
                    && b.iter()
                        .all(|&base| !physical_ranges_overlap(start, PAGE, base, BLOCK).unwrap())
                    && t.iter().all(|&(base, len)| {
                        !physical_ranges_overlap(start, PAGE, base, len).unwrap()
                    })
            }) && b.iter().enumerate().all(|(i, &base)| {
                !b[i + 1..].contains(&base)
                    && t.iter().all(|&(start, len)| {
                        !physical_ranges_overlap(start, len, base, BLOCK).unwrap()
                    })
            });
            assert_eq!(
                reclaim_backings_are_disjoint(
                    &mut p.to_vec(),
                    &mut b.to_vec(),
                    |&p| p,
                    |&b| b,
                    t.iter().copied()
                ),
                full_scan
            );
        };
        for a in [0, PAGE, BLOCK, BLOCK - PAGE] {
            for b in [0, PAGE, BLOCK, BLOCK + PAGE] {
                for external in [true, false] {
                    for block in [0, BLOCK, 2 * BLOCK] {
                        for table in [0, PAGE + 1, BLOCK - 1, 3 * BLOCK] {
                            check(&[(a, true), (b, external)], &[block], &[(table, PAGE)]);
                        }
                    }
                }
            }
        }
        check(
            &[(3 * BLOCK, true), (PAGE, true), (PAGE, true)],
            &[2 * BLOCK, BLOCK],
            &[(4 * BLOCK, PAGE)],
        );
        check(&[], &[BLOCK, BLOCK], &[]);
        check(&[], &[], &[]);
        assert!(!reclaim_backings_are_disjoint(
            &mut [(u64::MAX - PAGE + 1, true)],
            &mut [],
            |&p| p,
            |&b: &u64| b,
            []
        ));
        assert!(!reclaim_backings_are_disjoint(
            &mut [],
            &mut [],
            |&p: &(u64, bool)| p,
            |&b: &u64| b,
            [(u64::MAX - 1, PAGE)]
        ));
    }

    #[test]
    fn physical_inventory_detects_overlap_and_overflow() {
        assert_eq!(
            physical_ranges_overlap(0x1000, 0x1000, 0x2000, 0x1000),
            Ok(false)
        );
        assert_eq!(
            physical_ranges_overlap(0x1000, 0x1000, 0x1fff, 0x1000),
            Ok(true)
        );
        assert_eq!(
            physical_ranges_overlap(u64::MAX - 0xfff, 0x1000, 0, 0x1000),
            Err(ProcMemGroupExitCoreError::PhysicalRangeOverflow)
        );
    }

    #[test]
    fn backing_resource_disposition_covers_release_retain_and_none() {
        use BackingOwnershipClassV1::{ExternalBorrowed, UserPagePoolOwned};
        use BackingResourceDispositionV1::{NoResource, Release, Retain, RetainKernelPool};
        for (ownership, owner, resource) in [
            (UserPagePoolOwned, Some(9), Release),
            (UserPagePoolOwned, Some(11), Release),
            (UserPagePoolOwned, Some(0), RetainKernelPool),
            (UserPagePoolOwned, None, NoResource),
            (ExternalBorrowed, Some(7), Release),
            (ExternalBorrowed, Some(11), Release),
            (ExternalBorrowed, Some(13), Retain),
            (ExternalBorrowed, Some(0), Retain),
            (ExternalBorrowed, None, NoResource),
        ] {
            // Only a page of the pool goes back to the pool.
            let physical = if ownership == UserPagePoolOwned {
                PhysicalBackingDispositionV1::ReclaimToPagePool
            } else {
                PhysicalBackingDispositionV1::RetainExternal
            };
            assert_eq!(
                classify_backing_resource_disposition(ownership, owner, &[7, 9], &[7, 9, 11]),
                disposition(resource, physical)
            );
            // The last root releases exactly the rows classified as Release.
            let witness = owner.map(|owner_pid| ResourceIdentityWitnessV1 {
                resource_id: 0x201,
                owner_pid,
                generation: 3,
            });
            let action = resource_terminal_action_from_disposition(resource, witness).unwrap();
            assert_eq!(
                action.map(resource_reservation_witness_from_terminal_action),
                owner.map(|owner_pid| Ok(ResourceReservationWitnessV1 {
                    resource_id: 0x201,
                    owner_pid,
                    generation: 3,
                    action: if resource == Release {
                        ResourceReservationActionV1::Release
                    } else {
                        ResourceReservationActionV1::RetainLocked
                    },
                }))
            );
        }
    }

    #[test]
    fn backing_resource_disposition_rejects_unsafe_owned_page_resource_owners() {
        let root = [7, 9];
        let exiting = [7, 9, 11];
        assert_eq!(
            classify_backing_resource_disposition(
                BackingOwnershipClassV1::UserPagePoolOwned,
                Some(13),
                &root,
                &exiting,
            ),
            Err(ProcMemGroupExitCoreError::InvalidBackingResourceOwnership)
        );
        assert_eq!(
            classify_backing_resource_disposition(
                BackingOwnershipClassV1::UserBlockPoolOwned,
                None,
                &root,
                &exiting,
            ),
            Err(ProcMemGroupExitCoreError::InvalidBackingResourceOwnership)
        );
    }

    #[test]
    fn resource_actions_collapse_exact_aliases_and_accept_distinct_resources() {
        let release = ResourceTerminalActionV1 {
            resource_id: 17,
            owner_pid: 7,
            generation: 3,
            disposition: BackingResourceDispositionV1::Release,
        };
        assert_eq!(
            normalize_resource_terminal_action(&[], release),
            Ok(ResourceTerminalActionMergeV1::Insert)
        );
        assert_eq!(
            normalize_resource_terminal_action(&[release], release),
            Ok(ResourceTerminalActionMergeV1::ExactDuplicate)
        );
        assert_eq!(
            normalize_resource_terminal_action(
                &[release],
                ResourceTerminalActionV1 {
                    resource_id: 18,
                    ..release
                },
            ),
            Ok(ResourceTerminalActionMergeV1::Insert)
        );
    }

    #[test]
    fn no_resource_disposition_creates_no_terminal_action() {
        assert_eq!(
            resource_terminal_action_from_disposition(
                BackingResourceDispositionV1::NoResource,
                None,
            ),
            Ok(None)
        );
        assert_eq!(
            resource_terminal_action_from_disposition(BackingResourceDispositionV1::Release, None,),
            Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
        );
        assert_eq!(
            resource_terminal_action_from_disposition(
                BackingResourceDispositionV1::NoResource,
                Some(ResourceIdentityWitnessV1 {
                    resource_id: 17,
                    owner_pid: 7,
                    generation: 3,
                }),
            ),
            Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
        );
    }

    #[test]
    fn resource_actions_reject_same_resid_conflicts_and_invalid_candidates() {
        let release = ResourceTerminalActionV1 {
            resource_id: 17,
            owner_pid: 7,
            generation: 3,
            disposition: BackingResourceDispositionV1::Release,
        };
        for conflicting in [
            ResourceTerminalActionV1 {
                owner_pid: 9,
                ..release
            },
            ResourceTerminalActionV1 {
                generation: 4,
                ..release
            },
            ResourceTerminalActionV1 {
                disposition: BackingResourceDispositionV1::Retain,
                ..release
            },
        ] {
            assert_eq!(
                normalize_resource_terminal_action(&[release], conflicting),
                Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
            );
        }
        assert_eq!(
            normalize_resource_terminal_action(
                &[
                    release,
                    ResourceTerminalActionV1 {
                        owner_pid: 9,
                        ..release
                    },
                ],
                release,
            ),
            Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
        );
        for invalid in [
            ResourceTerminalActionV1 {
                generation: 0,
                ..release
            },
            ResourceTerminalActionV1 {
                disposition: BackingResourceDispositionV1::NoResource,
                ..release
            },
            ResourceTerminalActionV1 {
                owner_pid: 0,
                ..release
            },
            ResourceTerminalActionV1 {
                owner_pid: 7,
                disposition: BackingResourceDispositionV1::RetainKernelPool,
                ..release
            },
        ] {
            assert_eq!(
                normalize_resource_terminal_action(&[], invalid),
                Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
            );
        }
    }

    #[test]
    fn reservation_action_conversion_rejects_reserved_generation_and_invalid_identity() {
        let release = ResourceTerminalActionV1 {
            resource_id: 0x302,
            owner_pid: 13,
            generation: 3,
            disposition: BackingResourceDispositionV1::Release,
        };
        for invalid in [
            ResourceTerminalActionV1 {
                generation: 0,
                ..release
            },
            ResourceTerminalActionV1 {
                generation: u16::MAX,
                ..release
            },
            ResourceTerminalActionV1 {
                owner_pid: 0,
                ..release
            },
            ResourceTerminalActionV1 {
                disposition: BackingResourceDispositionV1::RetainKernelPool,
                ..release
            },
        ] {
            assert_eq!(
                resource_reservation_witness_from_terminal_action(invalid),
                Err(ProcMemGroupExitCoreError::ConflictingResourceAction)
            );
        }
    }
}

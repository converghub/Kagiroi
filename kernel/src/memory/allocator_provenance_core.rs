//! Architecture-neutral allocator provenance and return-credit mechanism.
//!
//! The kernel adapters own physical allocation and locking. This core only
//! records generation-bound allocation identity and makes a return an explicit
//! `Live -> ReturnReserved -> Free` transition. Raw physical addresses never
//! create ownership witnesses.

use super::chunked_records::ChunkedRecords;
use alloc::vec::Vec;
use core::borrow::Borrow;

pub const USER_PAGE_4K_BYTES: u64 = 4096;
pub const USER_BLOCK_2M_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocatorDomainV1 {
    UserPage4K,
    UserBlock2M,
}

impl AllocatorDomainV1 {
    pub const fn byte_len(self) -> u64 {
        match self {
            Self::UserPage4K => USER_PAGE_4K_BYTES,
            Self::UserBlock2M => USER_BLOCK_2M_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocationOriginV1 {
    FreshExtent,
    Recycled,
    InitialBootInfo,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocationClassV1 {
    UserData,
    TranslationTable,
    BootInfoBlock,
    LowUserBlock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AllocationStateV1 {
    Live,
    ReturnReserved,
    Free,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AllocationIdentityV1 {
    allocation_id: u64,
    generation: u64,
    domain: AllocatorDomainV1,
    class: AllocationClassV1,
    physical_start: u64,
    byte_len: u64,
}

impl AllocationIdentityV1 {
    pub const fn allocation_id(self) -> u64 {
        self.allocation_id
    }

    pub const fn generation(self) -> u64 {
        self.generation
    }

    pub const fn domain(self) -> AllocatorDomainV1 {
        self.domain
    }

    pub const fn class(self) -> AllocationClassV1 {
        self.class
    }

    pub const fn physical_start(self) -> u64 {
        self.physical_start
    }

    pub const fn byte_len(self) -> u64 {
        self.byte_len
    }
}

/// Check full identity equality within each journal without changing its order.
/// This is only a uniqueness check; live ownership is still validated by the
/// allocator when the prepared return batch is armed.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn allocation_identity_sets_have_duplicates_v1(
    pages: &[AllocationIdentityV1],
    blocks: &[AllocationIdentityV1],
) -> Result<bool, alloc::collections::TryReserveError> {
    allocation_identity_sets_have_duplicates_with_reserve(pages, blocks, |indices, count| {
        indices.try_reserve_exact(count)
    })
}

#[cfg(any(target_arch = "aarch64", test))]
fn allocation_identity_sets_have_duplicates_with_reserve(
    pages: &[AllocationIdentityV1],
    blocks: &[AllocationIdentityV1],
    reserve: impl FnOnce(&mut Vec<usize>, usize) -> Result<(), alloc::collections::TryReserveError>,
) -> Result<bool, alloc::collections::TryReserveError> {
    let maximum = pages.len().max(blocks.len());
    if maximum < 2 {
        return Ok(false);
    }
    let mut indices = Vec::new();
    reserve(&mut indices, maximum)?;
    for identities in [pages, blocks] {
        indices.clear();
        indices.extend(0..identities.len());
        indices.sort_unstable_by_key(|&index| {
            let identity = identities[index];
            (
                identity.allocation_id,
                identity.generation,
                match identity.domain {
                    AllocatorDomainV1::UserPage4K => 0u8,
                    AllocatorDomainV1::UserBlock2M => 1,
                },
                match identity.class {
                    AllocationClassV1::UserData => 0u8,
                    AllocationClassV1::TranslationTable => 1,
                    AllocationClassV1::BootInfoBlock => 2,
                    AllocationClassV1::LowUserBlock => 3,
                },
                identity.physical_start,
                identity.byte_len,
            )
        });
        if indices
            .windows(2)
            .any(|pair| identities[pair[0]] == identities[pair[1]])
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveAllocationWitnessV1 {
    identity: AllocationIdentityV1,
}

impl LiveAllocationWitnessV1 {
    pub const fn identity(self) -> AllocationIdentityV1 {
        self.identity
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct AllocatorReturnTokenV1<const LEDGER_BRAND: u64> {
    record_index: usize,
    identity: AllocationIdentityV1,
}

/// Move-only custody of an ordered set of exact, already reserved returns.
/// Only the ledger constructs this owner. Its backing is the caller's original
/// identity vector, so reserving a large retirement needs no second journal.
#[cfg(any(test, target_arch = "aarch64"))]
#[derive(Debug)]
pub(crate) struct OwnedAllocatorReturnsV1<const LEDGER_BRAND: u64> {
    identities: Vec<AllocationIdentityV1>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const LEDGER_BRAND: u64> OwnedAllocatorReturnsV1<LEDGER_BRAND> {
    pub(crate) fn identities(&self) -> &[AllocationIdentityV1] {
        &self.identities
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct FreshIssueReservationV1<const LEDGER_BRAND: u64> {
    allocation_id: u64,
    next_allocation_id: u64,
    class: AllocationClassV1,
    origin: AllocationOriginV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocatorProvenanceError {
    InvalidAlignment,
    InvalidRange,
    UnknownAllocation,
    DomainMismatch,
    GenerationMismatch,
    AlreadyReturned,
    ReturnAlreadyReserved,
    ConflictingAdoption,
    DuplicateBatchEntry,
    CrossPoolOverlap,
    CapacityExhausted,
    RecordStorageExhausted,
    ReturnCreditStorageExhausted,
    PhysicalExtentExhausted,
    GenerationExhausted,
}

/// Test-only per-page fault adapter. Production allocates a real run through
/// `AllocationProvenanceLedgerV1::allocate_contiguous_user_pages` instead.
#[cfg(test)]
pub(crate) trait UnpublishedUserPageAllocatorV1 {
    fn allocate_unpublished_page(
        &mut self,
    ) -> Result<AllocationIdentityV1, AllocatorProvenanceError>;
    fn return_unpublished_page_infallible(&mut self, identity: AllocationIdentityV1);
}

/// Deliberately select individual test pages to exercise partial-allocation and
/// fragment rejection. This fault generator is never a production allocator.
#[cfg(test)]
pub(crate) fn collect_unpublished_pages_for_test(
    allocator: &mut impl UnpublishedUserPageAllocatorV1,
    count: usize,
) -> Result<Vec<AllocationIdentityV1>, AllocatorProvenanceError> {
    let byte_len = u64::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(USER_PAGE_4K_BYTES))
        .filter(|bytes| *bytes != 0)
        .ok_or(AllocatorProvenanceError::InvalidRange)?;
    let mut pages = Vec::new();
    pages
        .try_reserve_exact(count)
        .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
    for _ in 0..count {
        match allocator.allocate_unpublished_page() {
            Ok(identity) => pages.push(identity),
            Err(error) => {
                return_unpublished_user_pages_infallible(allocator, &mut pages);
                return Err(error);
            }
        }
    }
    // Recycled pages are issued in free-list order, which is not physical order.
    // Sorting moves identities only; it cannot mint ownership or fill a hole.
    pages.sort_unstable_by_key(|identity| identity.physical_start());
    let base = pages[0].physical_start();
    let contiguous = base != 0
        && base % USER_PAGE_4K_BYTES == 0
        && base.checked_add(byte_len).is_some()
        && pages.iter().enumerate().all(|(index, identity)| {
            identity.domain() == AllocatorDomainV1::UserPage4K
                && identity.class() == AllocationClassV1::UserData
                && identity.byte_len() == USER_PAGE_4K_BYTES
                && identity.physical_start() == base + index as u64 * USER_PAGE_4K_BYTES
        });
    if !contiguous {
        return_unpublished_user_pages_infallible(allocator, &mut pages);
        return Err(AllocatorProvenanceError::InvalidRange);
    }
    Ok(pages)
}

#[cfg(test)]
fn return_unpublished_user_pages_infallible(
    allocator: &mut impl UnpublishedUserPageAllocatorV1,
    pages: &mut Vec<AllocationIdentityV1>,
) {
    for identity in pages.drain(..).rev() {
        allocator.return_unpublished_page_infallible(identity);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FixedSlotWitnessV1 {
    pub slot_index: u16,
    pub physical_start: u64,
    pub owner_identity: u64,
    pub owner_generation: u64,
    pub issue_generation: u64,
}

pub fn next_fixed_slot_generation(current: u64) -> Result<u64, AllocatorProvenanceError> {
    if current == 0 {
        Ok(1)
    } else {
        current
            .checked_add(1)
            .ok_or(AllocatorProvenanceError::GenerationExhausted)
    }
}

/// Validate every supplied slot within the caller's explicit bitmap capacity.
/// No allocation or trusted cached validity is introduced. Oversized slices are
/// rejected before indexing the bitmap, including unissued tail slots.
pub fn validate_fixed_slot_state<const BITMAP_WORDS: usize>(
    next: usize,
    free_indices: &[usize],
    owner_identities: &[u64],
    owner_generations: &[u64],
    issue_generations: &[u64],
) -> bool {
    if owner_identities.len() != owner_generations.len()
        || owner_identities.len() != issue_generations.len()
        || next > owner_identities.len()
        || BITMAP_WORDS
            .checked_mul(u64::BITS as usize)
            .is_none_or(|capacity| owner_identities.len() > capacity)
    {
        return false;
    }
    let mut free_slots = [0u64; BITMAP_WORDS];
    for index in free_indices.iter().copied() {
        if index >= next {
            return false;
        }
        let word = index / u64::BITS as usize;
        let bit = 1u64 << (index % u64::BITS as usize);
        if free_slots[word] & bit != 0 {
            return false;
        }
        free_slots[word] |= bit;
    }
    for index in 0..owner_identities.len() {
        let is_free =
            free_slots[index / u64::BITS as usize] & (1u64 << (index % u64::BITS as usize)) != 0;
        if index < next {
            if issue_generations[index] == 0
                || (owner_identities[index] == 0) != is_free
                || (owner_generations[index] == 0) != is_free
            {
                return false;
            }
        } else if owner_identities[index] != 0
            || owner_generations[index] != 0
            || issue_generations[index] != 0
            || is_free
        {
            return false;
        }
    }
    true
}

/// A checked, immutable view for repeated lookups within one caller-held pool
/// guard. This is observation only; it does not grant allocation or mutation
/// authority and cannot outlive the borrowed state that was fully validated.
pub struct ValidatedFixedSlotStateV1<'a> {
    next: usize,
    _free_indices: &'a [usize],
    owner_identities: &'a [u64],
    owner_generations: &'a [u64],
    issue_generations: &'a [u64],
}

impl<'a> ValidatedFixedSlotStateV1<'a> {
    pub fn owner_issue_generation(
        &self,
        index: usize,
        owner_identity: u64,
        owner_generation: u64,
    ) -> Option<u64> {
        (index < self.next
            && owner_identity != 0
            && owner_generation != 0
            && self.owner_identities[index] == owner_identity
            && self.owner_generations[index] == owner_generation)
            .then(|| self.issue_generations[index])
    }

    #[cfg(test)]
    pub fn validate<const BITMAP_WORDS: usize>(
        next: usize,
        free_indices: &'a [usize],
        owner_identities: &'a [u64],
        owner_generations: &'a [u64],
        issue_generations: &'a [u64],
    ) -> Option<Self> {
        validate_fixed_slot_state::<BITMAP_WORDS>(
            next,
            free_indices,
            owner_identities,
            owner_generations,
            issue_generations,
        )
        .then_some(Self {
            next,
            _free_indices: free_indices,
            owner_identities,
            owner_generations,
            issue_generations,
        })
    }
}

#[cfg(any(target_arch = "aarch64", test))]
pub(crate) use fixed_slot_pool::FixedSlotPool;

#[cfg(any(target_arch = "aarch64", test))]
mod fixed_slot_pool {
    use super::{ValidatedFixedSlotStateV1, validate_fixed_slot_state};

    /// Owns the complete slot partition behind its caller's mutex. The only mutable
    /// access invalidates the audit before lending any field. The borrow checker
    /// excludes changes for the lifetime of a checked view.
    pub(crate) struct FixedSlotPool<const SLOTS: usize, const WORDS: usize> {
        slots: FixedSlotEntries<SLOTS>,
        audited: core::cell::Cell<bool>,
    }

    pub(crate) struct FixedSlotEntries<const SLOTS: usize> {
        pub(crate) next: usize,
        pub(crate) free: heapless::Vec<usize, SLOTS>,
        pub(crate) owner_roots: [u64; SLOTS],
        pub(crate) owner_root_generations: [u64; SLOTS],
        pub(crate) issue_generations: [u64; SLOTS],
    }

    impl<const SLOTS: usize, const WORDS: usize> FixedSlotPool<SLOTS, WORDS> {
        pub(crate) const fn new() -> Self {
            Self {
                slots: FixedSlotEntries {
                    next: 0,
                    free: heapless::Vec::new(),
                    owner_roots: [0; SLOTS],
                    owner_root_generations: [0; SLOTS],
                    issue_generations: [0; SLOTS],
                },
                audited: core::cell::Cell::new(false),
            }
        }

        pub(crate) fn has_current_audit(&self) -> bool {
            self.audited.get()
        }

        pub(crate) fn checked(&self) -> Option<ValidatedFixedSlotStateV1<'_>> {
            if !self.audited.get() {
                let valid = validate_fixed_slot_state::<WORDS>(
                    self.next,
                    self.free.as_slice(),
                    &self.owner_roots,
                    &self.owner_root_generations,
                    &self.issue_generations,
                );
                if !valid {
                    return None;
                }
                self.audited.set(true);
            }
            Some(ValidatedFixedSlotStateV1 {
                next: self.next,
                _free_indices: self.free.as_slice(),
                owner_identities: &self.owner_roots,
                owner_generations: &self.owner_root_generations,
                issue_generations: &self.issue_generations,
            })
        }
    }

    impl<const SLOTS: usize, const WORDS: usize> core::ops::Deref for FixedSlotPool<SLOTS, WORDS> {
        type Target = FixedSlotEntries<SLOTS>;
        fn deref(&self) -> &Self::Target {
            &self.slots
        }
    }

    impl<const SLOTS: usize, const WORDS: usize> core::ops::DerefMut for FixedSlotPool<SLOTS, WORDS> {
        fn deref_mut(&mut self) -> &mut Self::Target {
            self.audited.set(false);
            &mut self.slots
        }
    }
}

pub fn validate_canonical_fixed_slot_batch(
    witnesses: impl IntoIterator<Item = impl Borrow<FixedSlotWitnessV1>>,
    pool_size: usize,
    pool_base: u64,
    stride: u64,
) -> Result<(), AllocatorProvenanceError> {
    if pool_size == 0 || pool_base == 0 || stride == 0 {
        return Err(AllocatorProvenanceError::InvalidRange);
    }
    let mut previous = None;
    for item in witnesses {
        let witness = item.borrow();
        let slot_index = usize::from(witness.slot_index);
        let expected_physical = pool_base
            .checked_add(
                u64::try_from(slot_index)
                    .map_err(|_| AllocatorProvenanceError::InvalidRange)?
                    .checked_mul(stride)
                    .ok_or(AllocatorProvenanceError::InvalidRange)?,
            )
            .ok_or(AllocatorProvenanceError::InvalidRange)?;
        if slot_index >= pool_size
            || witness.owner_identity == 0
            || witness.owner_generation == 0
            || witness.issue_generation == 0
            || witness.physical_start != expected_physical
        {
            return Err(AllocatorProvenanceError::InvalidRange);
        }
        if previous.is_some_and(|prior| prior >= witness.slot_index) {
            return Err(AllocatorProvenanceError::DuplicateBatchEntry);
        }
        previous = Some(witness.slot_index);
    }
    Ok(())
}

pub fn validate_fixed_slot_return_seal(
    planned: impl Clone + IntoIterator<Item = impl Borrow<FixedSlotWitnessV1>>,
    currently_owned: impl Clone + IntoIterator<Item = impl Borrow<FixedSlotWitnessV1>>,
    pool_size: usize,
    pool_base: u64,
    stride: u64,
    free_count: usize,
) -> Result<(), AllocatorProvenanceError> {
    let mut planned_count = 0;
    validate_canonical_fixed_slot_batch(
        planned.clone().into_iter().inspect(|_| planned_count += 1),
        pool_size,
        pool_base,
        stride,
    )?;
    validate_canonical_fixed_slot_batch(currently_owned.clone(), pool_size, pool_base, stride)?;
    if !planned
        .into_iter()
        .map(|row| *row.borrow())
        .eq(currently_owned.into_iter().map(|row| *row.borrow()))
    {
        return Err(AllocatorProvenanceError::GenerationMismatch);
    }
    if free_count
        .checked_add(planned_count)
        .is_none_or(|count| count > pool_size)
    {
        return Err(AllocatorProvenanceError::CapacityExhausted);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AllocationRecordV1 {
    identity: AllocationIdentityV1,
    origin: AllocationOriginV1,
    state: AllocationStateV1,
}

/// Consecutive physical frames with consecutive permanent ledger slots.
/// Return and recycle change ownership in the records but never move the frames.
#[derive(Debug)]
struct PhysicalRecordRun {
    start: u64,
    end: u64,
    first_record: usize,
}

/// Per-domain provenance ledger.
///
/// `free_indices` is also the return-credit store. Before an external physical
/// allocator is called, `reserve_fresh_issue_capacity` reserves one future
/// free-list slot for every fresh allocation. Recycled allocations retain the
/// same credit, so a validated return never allocates.
#[derive(Debug)]
pub struct AllocationProvenanceLedgerV1<const LEDGER_BRAND: u64> {
    domain: AllocatorDomainV1,
    // IDs start at one, append densely and keep their slot across recycling.
    // Records are never removed or reordered; only free_indices are reordered.
    records: ChunkedRecords<AllocationRecordV1>,
    // Sorted disjoint physical ranges. Keep data, generations and state in records.
    physical_runs: Vec<PhysicalRecordRun>,
    free_indices: Vec<usize>,
    next_allocation_id: u64,
    // Only reserve_return changes an existing live frame to a non-live state.
    // Saturation disables reuse of prior table observations for this boot.
    #[cfg(any(test, target_arch = "aarch64"))]
    table_retirements: u64,
    initial_bootinfo_adopted: bool,
    fresh_issue_reserved: bool,
}

/// Bounded search hints only: every hit is reobserved in the current ledger.
/// The caller retains the ledger's existing lock across the complete lookup.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct LiveAllocationLookupHintsV1 {
    // Physical frames keep a permanent record slot even after return and reuse.
    // Each hint names an index, never a cached ownership decision or generation.
    slots: [usize; 128],
}

#[cfg(any(test, target_arch = "aarch64"))]
impl LiveAllocationLookupHintsV1 {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [usize::MAX; 128],
        }
    }

    fn bucket(physical: u64) -> usize {
        let page = physical / USER_PAGE_4K_BYTES;
        ((page ^ (page >> 7)) & 127) as usize
    }

    pub(crate) fn observe<const BRAND: u64>(
        &mut self,
        ledger: &AllocationProvenanceLedgerV1<BRAND>,
        physical: u64,
    ) -> Option<LiveAllocationWitnessV1> {
        let slot = &mut self.slots[Self::bucket(physical)];
        if let Some(witness) = ledger.observe_live_at_slot(*slot, physical) {
            return Some(witness);
        }
        let index = ledger.record_at_physical(physical)?;
        let witness = ledger.observe_live_at_slot(index, physical)?;
        *slot = index;
        Some(witness)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
const _: () = assert!(core::mem::size_of::<LiveAllocationLookupHintsV1>() <= 1024);

impl<const LEDGER_BRAND: u64> AllocationProvenanceLedgerV1<LEDGER_BRAND> {
    pub const fn new(domain: AllocatorDomainV1) -> Self {
        Self {
            domain,
            records: ChunkedRecords::new(),
            physical_runs: Vec::new(),
            free_indices: Vec::new(),
            next_allocation_id: 1,
            #[cfg(any(test, target_arch = "aarch64"))]
            table_retirements: 0,
            initial_bootinfo_adopted: false,
            fresh_issue_reserved: false,
        }
    }

    /// Reserve record storage and one permanent return credit per fresh issue.
    /// Call this before invoking a fallible external physical allocator.
    pub fn reserve_fresh_issue_capacity(
        &mut self,
        additional: usize,
    ) -> Result<(), AllocatorProvenanceError> {
        let required_return_credits = self
            .records
            .len()
            .checked_add(additional)
            .ok_or(AllocatorProvenanceError::CapacityExhausted)?;
        // Fresh pages are normally issued one at a time. Amortize metadata
        // growth instead of copying both vectors for every page. Capacity is
        // still fallible and acquired before any external allocation/effect;
        // every issued record keeps one permanent, preallocated return credit.
        self.records
            .reserve_slots(additional)
            .map_err(|_| AllocatorProvenanceError::RecordStorageExhausted)?;
        // Each fresh single issue or contiguous allocation adds at most one run.
        if additional != 0 {
            self.physical_runs
                .try_reserve(1)
                .map_err(|_| AllocatorProvenanceError::RecordStorageExhausted)?;
        }
        let additional_return_credits =
            required_return_credits.saturating_sub(self.free_indices.len());
        self.free_indices
            .try_reserve(additional_return_credits)
            .map_err(|_| AllocatorProvenanceError::ReturnCreditStorageExhausted)
    }

    // An insertion can touch only the first run that ends after the new start.
    fn free_physical_slot(&self, start: u64, end: u64) -> Option<usize> {
        let slot = self.physical_runs.partition_point(|run| run.end <= start);
        (start < end
            && self
                .physical_runs
                .get(slot)
                .is_none_or(|next| end <= next.start))
        .then_some(slot)
    }

    fn append_physical_run(&mut self, slot: usize, start: u64, end: u64) {
        let first_record = self.records.len();
        let stride = self.domain.byte_len();
        if let Some(prev) = slot
            .checked_sub(1)
            .and_then(|i| self.physical_runs.get_mut(i))
            && prev.end == start
            && first_record.checked_sub(prev.first_record)
                == usize::try_from((prev.end - prev.start) / stride).ok()
        {
            prev.end = end;
            return;
        }
        assert!(self.physical_runs.len() < self.physical_runs.capacity());
        self.physical_runs.insert(
            slot,
            PhysicalRecordRun {
                start,
                end,
                first_record,
            },
        );
    }

    fn record_at_physical(&self, physical: u64) -> Option<usize> {
        let slot = self
            .physical_runs
            .partition_point(|run| run.end <= physical);
        let run = self.physical_runs.get(slot)?;
        let offset = physical.checked_sub(run.start)?;
        let stride = self.domain.byte_len();
        if !offset.is_multiple_of(stride) {
            return None;
        }
        run.first_record
            .checked_add(usize::try_from(offset / stride).ok()?)
    }

    pub fn free_count(&self) -> usize {
        self.free_indices.len()
    }

    pub fn live_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.state == AllocationStateV1::Live)
            .count()
    }

    pub fn can_issue_initial_bootinfo(&self) -> bool {
        self.domain == AllocatorDomainV1::UserBlock2M && !self.initial_bootinfo_adopted
    }

    /// Register one newly allocated physical range. No capacity growth is
    /// allowed here: the return credit must already exist.
    pub fn prepare_fresh_issue(
        &mut self,
        class: AllocationClassV1,
        origin: AllocationOriginV1,
    ) -> Result<FreshIssueReservationV1<LEDGER_BRAND>, AllocatorProvenanceError> {
        if self.fresh_issue_reserved {
            return Err(AllocatorProvenanceError::ReturnAlreadyReserved);
        }
        if origin == AllocationOriginV1::Recycled {
            return Err(AllocatorProvenanceError::InvalidRange);
        }
        validate_class(self.domain, class)?;
        if origin == AllocationOriginV1::InitialBootInfo {
            if self.domain != AllocatorDomainV1::UserBlock2M
                || class != AllocationClassV1::BootInfoBlock
            {
                return Err(AllocatorProvenanceError::DomainMismatch);
            }
            if self.initial_bootinfo_adopted {
                return Err(AllocatorProvenanceError::ConflictingAdoption);
            }
        }
        self.reserve_fresh_issue_capacity(1)?;
        let allocation_id = self.next_allocation_id;
        let next_allocation_id = allocation_id
            .checked_add(1)
            .ok_or(AllocatorProvenanceError::GenerationExhausted)?;
        self.fresh_issue_reserved = true;
        Ok(FreshIssueReservationV1 {
            allocation_id,
            next_allocation_id,
            class,
            origin,
        })
    }

    pub fn abort_fresh_issue_infallible(
        &mut self,
        reservation: FreshIssueReservationV1<LEDGER_BRAND>,
    ) {
        debug_assert!(self.fresh_issue_reserved);
        debug_assert_eq!(reservation.allocation_id, self.next_allocation_id);
        self.fresh_issue_reserved = false;
    }

    /// Commit a physical range returned by the adapter's exclusive allocator.
    ///
    /// # Safety
    ///
    /// `physical_start` must be a nonzero, domain-aligned range freshly issued
    /// by the caller's exclusive physical allocator and disjoint from every
    /// existing record in this ledger.
    pub unsafe fn commit_fresh_issue_infallible(
        &mut self,
        reservation: FreshIssueReservationV1<LEDGER_BRAND>,
        physical_start: u64,
    ) -> LiveAllocationWitnessV1 {
        assert!(self.fresh_issue_reserved);
        assert_eq!(reservation.allocation_id, self.next_allocation_id);
        assert!(validate_range_shape(self.domain, physical_start).is_ok());
        let end = physical_start + self.domain.byte_len();
        let slot = self
            .free_physical_slot(physical_start, end)
            .expect("fresh allocation overlaps an existing physical range");
        assert!(self.records.len() < self.records.capacity());
        assert!(self.records.len() < self.free_indices.capacity());
        let identity = AllocationIdentityV1 {
            allocation_id: reservation.allocation_id,
            generation: 1,
            domain: self.domain,
            class: reservation.class,
            physical_start,
            byte_len: self.domain.byte_len(),
        };
        self.append_physical_run(slot, physical_start, end);
        self.records.push_reserved(AllocationRecordV1 {
            identity,
            origin: reservation.origin,
            state: AllocationStateV1::Live,
        });
        self.next_allocation_id = reservation.next_allocation_id;
        self.fresh_issue_reserved = false;
        if reservation.origin == AllocationOriginV1::InitialBootInfo {
            self.initial_bootinfo_adopted = true;
        }
        LiveAllocationWitnessV1 { identity }
    }

    pub fn issue_recycled(
        &mut self,
        class: AllocationClassV1,
    ) -> Result<LiveAllocationWitnessV1, AllocatorProvenanceError> {
        validate_class(self.domain, class)?;
        let record_index = *self
            .free_indices
            .last()
            .ok_or(AllocatorProvenanceError::CapacityExhausted)?;
        let record = self
            .records
            .get_mut(record_index)
            .ok_or(AllocatorProvenanceError::UnknownAllocation)?;
        if record.state != AllocationStateV1::Free {
            return Err(AllocatorProvenanceError::AlreadyReturned);
        }
        let next_generation = record
            .identity
            .generation
            .checked_add(1)
            .ok_or(AllocatorProvenanceError::GenerationExhausted)?;
        self.free_indices.pop();
        record.identity.generation = next_generation;
        record.identity.class = class;
        record.origin = AllocationOriginV1::Recycled;
        record.state = AllocationStateV1::Live;
        Ok(LiveAllocationWitnessV1 {
            identity: record.identity,
        })
    }

    /// Select a real free run, or acquire one fresh 2 MiB-aligned extent.
    /// All record, result and permanent return-credit storage is reserved before
    /// the external allocator effect. Rounded spare pages remain in this ledger.
    ///
    /// # Safety
    /// A nonzero result from `allocate_extent(span)` must exclusively own a
    /// fresh, 2 MiB-aligned physical extent of `span` bytes, disjoint from this
    /// ledger and every other owner. Zero means no allocation occurred.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) unsafe fn allocate_contiguous_user_pages(
        &mut self,
        count: usize,
        allocate_extent: impl FnOnce(u64) -> u64,
    ) -> Result<Vec<AllocationIdentityV1>, AllocatorProvenanceError> {
        if self.domain != AllocatorDomainV1::UserPage4K {
            return Err(AllocatorProvenanceError::DomainMismatch);
        }
        if self.fresh_issue_reserved {
            return Err(AllocatorProvenanceError::ReturnAlreadyReserved);
        }
        let bytes = u64::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(USER_PAGE_4K_BYTES))
            .filter(|n| *n != 0)
            .ok_or(AllocatorProvenanceError::InvalidRange)?;
        let span = bytes
            .checked_add(USER_BLOCK_2M_BYTES - 1)
            .map(|n| n / USER_BLOCK_2M_BYTES * USER_BLOCK_2M_BYTES)
            .ok_or(AllocatorProvenanceError::InvalidRange)?;
        let extent_pages = usize::try_from(span / USER_PAGE_4K_BYTES)
            .map_err(|_| AllocatorProvenanceError::InvalidRange)?;
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(count)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        // Search without consuming or reordering any existing free credit.
        let mut candidates = Vec::new();
        candidates
            .try_reserve_exact(self.free_indices.len())
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        candidates.extend_from_slice(&self.free_indices);
        candidates.sort_unstable_by_key(|index| self.records[*index].identity.physical_start);
        let mut start = 0;
        for end in 0..candidates.len() {
            if end != 0
                && self.records[candidates[end - 1]]
                    .identity
                    .physical_start
                    .checked_add(USER_PAGE_4K_BYTES)
                    != Some(self.records[candidates[end]].identity.physical_start)
            {
                start = end;
            }
            if end + 1 - start != count {
                continue;
            }
            let selected = &candidates[start..=end];
            // Check the whole transition before changing even one generation.
            for index in selected {
                let record = &self.records[*index];
                if record.state != AllocationStateV1::Free {
                    return Err(AllocatorProvenanceError::AlreadyReturned);
                }
                if record.identity.generation == u64::MAX {
                    return Err(AllocatorProvenanceError::GenerationExhausted);
                }
            }
            for index in selected {
                let record = &mut self.records[*index];
                record.identity.generation += 1;
                record.identity.class = AllocationClassV1::UserData;
                record.origin = AllocationOriginV1::Recycled;
                record.state = AllocationStateV1::Live;
                pages.push(record.identity);
            }
            self.free_indices
                .retain(|index| self.records[*index].state == AllocationStateV1::Free);
            return Ok(pages);
        }
        // Reserve every ID and return credit, including rounded spare pages.
        // There is no fallible allocation or per-page physical call afterwards.
        let next_id = self
            .next_allocation_id
            .checked_add(span / USER_PAGE_4K_BYTES)
            .ok_or(AllocatorProvenanceError::GenerationExhausted)?;
        self.reserve_fresh_issue_capacity(extent_pages)?;
        let base = allocate_extent(span);
        if base == 0 {
            return Err(AllocatorProvenanceError::CapacityExhausted);
        }
        assert!(base % USER_BLOCK_2M_BYTES == 0 && base.checked_add(span).is_some());
        let end = base + span;
        let slot = self
            .free_physical_slot(base, end)
            .expect("fresh extent overlaps an existing physical range");
        assert!(self.records.capacity() - self.records.len() >= extent_pages);
        assert!(self.free_indices.capacity() - self.records.len() >= extent_pages);
        self.append_physical_run(slot, base, end);
        for ordinal in 0..extent_pages {
            let identity = AllocationIdentityV1 {
                allocation_id: self.next_allocation_id + ordinal as u64,
                generation: 1,
                domain: AllocatorDomainV1::UserPage4K,
                class: AllocationClassV1::UserData,
                physical_start: base + ordinal as u64 * USER_PAGE_4K_BYTES,
                byte_len: USER_PAGE_4K_BYTES,
            };
            let state = if ordinal < count {
                pages.push(identity);
                AllocationStateV1::Live
            } else {
                self.free_indices.push(self.records.len());
                AllocationStateV1::Free
            };
            self.records.push_reserved(AllocationRecordV1 {
                identity,
                origin: AllocationOriginV1::FreshExtent,
                state,
            });
        }
        self.next_allocation_id = next_id;
        Ok(pages)
    }

    /// Count invalidations of previously observed live translation-table identities.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn table_retirements(&self) -> u64 {
        self.table_retirements
    }

    pub fn observe_live(&self, physical_start: u64) -> Option<LiveAllocationWitnessV1> {
        self.observe_live_at_slot(self.record_at_physical(physical_start)?, physical_start)
    }

    fn observe_live_at_slot(
        &self,
        index: usize,
        physical_start: u64,
    ) -> Option<LiveAllocationWitnessV1> {
        let record = self.records.get(index)?;
        (record.state == AllocationStateV1::Live
            && record.identity.physical_start == physical_start
            && record.identity.allocation_id.checked_sub(1) == u64::try_from(index).ok())
        .then_some(LiveAllocationWitnessV1 {
            identity: record.identity,
        })
    }

    /// Recheck a 4 KiB table whose class, domain and length were checked at
    /// capture. The sealed address hierarchy supplies the physical address.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn contains_translation_table_at(
        &self,
        physical_start: u64,
        allocation_id: u64,
        generation: u64,
    ) -> bool {
        self.observe_live_exact(AllocationIdentityV1 {
            allocation_id,
            generation,
            domain: AllocatorDomainV1::UserPage4K,
            class: AllocationClassV1::TranslationTable,
            physical_start,
            byte_len: USER_PAGE_4K_BYTES,
        })
        .is_some()
    }

    /// Reobserve one previously captured identity; this is not retained custody.
    pub fn observe_live_exact(
        &self,
        expected: AllocationIdentityV1,
    ) -> Option<LiveAllocationWitnessV1> {
        // IDs are dense, stable record slots; recycling changes the generation,
        // never the slot. A slot match alone grants no observation authority.
        let index = usize::try_from(expected.allocation_id().checked_sub(1)?).ok()?;
        let record = self.records.get(index)?;
        (record.state == AllocationStateV1::Live && record.identity == expected).then_some(
            LiveAllocationWitnessV1 {
                identity: record.identity,
            },
        )
    }

    pub fn reserve_return(
        &mut self,
        witness: LiveAllocationWitnessV1,
    ) -> Result<AllocatorReturnTokenV1<LEDGER_BRAND>, AllocatorProvenanceError> {
        validate_identity_shape(witness.identity, self.domain)?;
        // Allocation IDs are stable dense slots, including after recycling.
        // The slot is only a lookup: all return validation below still applies.
        let Some(record_index) = witness
            .identity
            .allocation_id
            .checked_sub(1)
            .and_then(|index| usize::try_from(index).ok())
        else {
            return Err(AllocatorProvenanceError::UnknownAllocation);
        };
        let Some(record) = self.records.get_mut(record_index) else {
            return Err(AllocatorProvenanceError::UnknownAllocation);
        };
        if record.identity.allocation_id != witness.identity.allocation_id {
            return Err(AllocatorProvenanceError::UnknownAllocation);
        }
        if record.identity.domain != witness.identity.domain
            || record.identity.class != witness.identity.class
        {
            return Err(AllocatorProvenanceError::DomainMismatch);
        }
        if record.identity.physical_start != witness.identity.physical_start
            || record.identity.byte_len != witness.identity.byte_len
        {
            return Err(AllocatorProvenanceError::InvalidRange);
        }
        if record.identity.generation != witness.identity.generation {
            return Err(AllocatorProvenanceError::GenerationMismatch);
        }
        match record.state {
            AllocationStateV1::Live => {
                #[cfg(any(test, target_arch = "aarch64"))]
                if record.identity.class == AllocationClassV1::TranslationTable {
                    self.table_retirements = self.table_retirements.saturating_add(1);
                }
                record.state = AllocationStateV1::ReturnReserved;
                Ok(AllocatorReturnTokenV1 {
                    record_index,
                    identity: witness.identity,
                })
            }
            AllocationStateV1::ReturnReserved => {
                Err(AllocatorProvenanceError::ReturnAlreadyReserved)
            }
            AllocationStateV1::Free => Err(AllocatorProvenanceError::AlreadyReturned),
        }
    }

    pub fn reserve_return_identity(
        &mut self,
        identity: AllocationIdentityV1,
    ) -> Result<AllocatorReturnTokenV1<LEDGER_BRAND>, AllocatorProvenanceError> {
        self.reserve_return(LiveAllocationWitnessV1 { identity })
    }

    /// Arm exactly this vector, or restore the accepted prefix and return the
    /// same allocation in its original order. The ledger's dense allocation id
    /// is the index used by reserve_return, including after generation changes.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn reserve_owned_returns(
        &mut self,
        identities: Vec<AllocationIdentityV1>,
    ) -> Result<
        OwnedAllocatorReturnsV1<LEDGER_BRAND>,
        (AllocatorProvenanceError, Vec<AllocationIdentityV1>),
    > {
        for (index, &identity) in identities.iter().enumerate() {
            if let Err(error) = self.reserve_return_identity(identity) {
                for &reserved in identities[..index].iter().rev() {
                    let token = self.token_for_owned_return(reserved);
                    self.abort_return_infallible(token);
                }
                return Err((error, identities));
            }
        }
        Ok(OwnedAllocatorReturnsV1 { identities })
    }

    /// The accepted prefix or the consumed batch supplies the identity.
    /// A copied identity alone does not expose an abort or commit operation.
    #[cfg(any(test, target_arch = "aarch64"))]
    fn token_for_owned_return(
        &self,
        identity: AllocationIdentityV1,
    ) -> AllocatorReturnTokenV1<LEDGER_BRAND> {
        let record_index = identity
            .allocation_id
            .checked_sub(1)
            .and_then(|id| usize::try_from(id).ok())
            .expect("reserved allocation id");
        let record = &self.records[record_index];
        assert_eq!(record.identity, identity);
        assert_eq!(record.state, AllocationStateV1::ReturnReserved);
        AllocatorReturnTokenV1 {
            record_index,
            identity,
        }
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn abort_owned_returns(&mut self, batch: OwnedAllocatorReturnsV1<LEDGER_BRAND>) {
        for identity in batch.identities.into_iter().rev() {
            let token = self.token_for_owned_return(identity);
            self.abort_return_infallible(token);
        }
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn commit_owned_returns(&mut self, batch: OwnedAllocatorReturnsV1<LEDGER_BRAND>) {
        for identity in batch.identities {
            let token = self.token_for_owned_return(identity);
            self.commit_return_infallible(token);
        }
    }

    pub fn abort_return_infallible(&mut self, token: AllocatorReturnTokenV1<LEDGER_BRAND>) {
        let record = &mut self.records[token.record_index];
        debug_assert_eq!(record.identity, token.identity);
        debug_assert_eq!(record.state, AllocationStateV1::ReturnReserved);
        record.state = AllocationStateV1::Live;
    }

    pub fn commit_return_infallible(&mut self, token: AllocatorReturnTokenV1<LEDGER_BRAND>) {
        let record = &mut self.records[token.record_index];
        debug_assert_eq!(record.identity, token.identity);
        debug_assert_eq!(record.state, AllocationStateV1::ReturnReserved);
        debug_assert!(self.free_indices.len() < self.free_indices.capacity());
        record.state = AllocationStateV1::Free;
        self.free_indices.push(token.record_index);
    }

    #[cfg(test)]
    pub fn issue_fresh(
        &mut self,
        physical_start: u64,
        class: AllocationClassV1,
        origin: AllocationOriginV1,
    ) -> Result<LiveAllocationWitnessV1, AllocatorProvenanceError> {
        let reservation = self.prepare_fresh_issue(class, origin)?;
        if let Err(error) = validate_range_shape(self.domain, physical_start) {
            self.abort_fresh_issue_infallible(reservation);
            return Err(error);
        }
        let byte_len = self.domain.byte_len();
        if self
            .free_physical_slot(physical_start, physical_start + byte_len)
            .is_none()
        {
            self.abort_fresh_issue_infallible(reservation);
            return Err(AllocatorProvenanceError::CrossPoolOverlap);
        }
        Ok(unsafe { self.commit_fresh_issue_infallible(reservation, physical_start) })
    }

    #[cfg(test)]
    pub fn validate_state(&self) -> Result<(), AllocatorProvenanceError> {
        if LEDGER_BRAND == 0
            || self.next_allocation_id == 0
            || self.fresh_issue_reserved
            || self.free_indices.len() > self.free_indices.capacity()
            || self.records.len() > self.free_indices.capacity()
        {
            return Err(AllocatorProvenanceError::CapacityExhausted);
        }
        if self
            .next_allocation_id
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
            != Some(self.records.len())
        {
            return Err(AllocatorProvenanceError::GenerationMismatch);
        }
        let mut extent_records = 0usize;
        let mut previous_end = 0;
        for run in &self.physical_runs {
            validate_range_shape(self.domain, run.start)?;
            if run.start < previous_end
                || run.end <= run.start
                || !run.end.is_multiple_of(self.domain.byte_len())
            {
                return Err(AllocatorProvenanceError::CrossPoolOverlap);
            }
            let count = usize::try_from((run.end - run.start) / self.domain.byte_len())
                .map_err(|_| AllocatorProvenanceError::InvalidRange)?;
            if run
                .first_record
                .checked_add(count)
                .is_none_or(|end| end > self.records.len())
            {
                return Err(AllocatorProvenanceError::InvalidRange);
            }
            extent_records = extent_records
                .checked_add(count)
                .ok_or(AllocatorProvenanceError::InvalidRange)?;
            previous_end = run.end;
        }
        if extent_records != self.records.len() {
            return Err(AllocatorProvenanceError::InvalidRange);
        }
        for (index, record) in self.records.iter().enumerate() {
            if self.record_at_physical(record.identity.physical_start) != Some(index) {
                return Err(AllocatorProvenanceError::CrossPoolOverlap);
            }
            validate_identity_shape(record.identity, self.domain)?;
            if record
                .identity
                .allocation_id
                .checked_sub(1)
                .and_then(|n| usize::try_from(n).ok())
                != Some(index)
                || record.identity.generation == 0
            {
                return Err(AllocatorProvenanceError::GenerationMismatch);
            }
            if self.records.iter().take(index).any(|prior| {
                prior.identity.allocation_id == record.identity.allocation_id
                    || ranges_overlap(prior.identity, record.identity)
            }) {
                return Err(AllocatorProvenanceError::CrossPoolOverlap);
            }
            let free_occurrences = self
                .free_indices
                .iter()
                .filter(|candidate| **candidate == index)
                .count();
            if (record.state == AllocationStateV1::Free && free_occurrences != 1)
                || (record.state != AllocationStateV1::Free && free_occurrences != 0)
            {
                return Err(AllocatorProvenanceError::DuplicateBatchEntry);
            }
        }
        if self
            .free_indices
            .iter()
            .any(|index| *index >= self.records.len())
        {
            return Err(AllocatorProvenanceError::UnknownAllocation);
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    #[cfg(test)]
    pub fn reserved_return_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.state == AllocationStateV1::ReturnReserved)
            .count()
    }
}

fn validate_identity_shape(
    identity: AllocationIdentityV1,
    expected_domain: AllocatorDomainV1,
) -> Result<(), AllocatorProvenanceError> {
    if identity.domain != expected_domain {
        return Err(AllocatorProvenanceError::DomainMismatch);
    }
    if identity.byte_len != expected_domain.byte_len() {
        return Err(AllocatorProvenanceError::InvalidRange);
    }
    validate_class(expected_domain, identity.class)?;
    validate_range_shape(expected_domain, identity.physical_start)
}

fn validate_class(
    domain: AllocatorDomainV1,
    class: AllocationClassV1,
) -> Result<(), AllocatorProvenanceError> {
    let valid = matches!(
        (domain, class),
        (
            AllocatorDomainV1::UserPage4K,
            AllocationClassV1::UserData | AllocationClassV1::TranslationTable
        ) | (
            AllocatorDomainV1::UserBlock2M,
            AllocationClassV1::BootInfoBlock | AllocationClassV1::LowUserBlock
        )
    );
    if valid {
        Ok(())
    } else {
        Err(AllocatorProvenanceError::DomainMismatch)
    }
}

fn validate_range_shape(
    domain: AllocatorDomainV1,
    physical_start: u64,
) -> Result<(), AllocatorProvenanceError> {
    if physical_start == 0 || physical_start & (domain.byte_len() - 1) != 0 {
        return Err(AllocatorProvenanceError::InvalidAlignment);
    }
    physical_start
        .checked_add(domain.byte_len())
        .ok_or(AllocatorProvenanceError::InvalidRange)?;
    Ok(())
}

#[cfg(test)]
fn ranges_overlap(left: AllocationIdentityV1, right: AllocationIdentityV1) -> bool {
    physical_ranges_overlap(
        left.physical_start,
        left.byte_len,
        right.physical_start,
        right.byte_len,
    )
}

#[cfg(test)]
fn physical_ranges_overlap(left: u64, left_len: u64, right: u64, right_len: u64) -> bool {
    let Some(left_end) = left.checked_add(left_len) else {
        return true;
    };
    let Some(right_end) = right.checked_add(right_len) else {
        return true;
    };
    left < right_end && right < left_end
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const TEST_PAGE_LEDGER_BRAND: u64 = 0x5041_4745;
    const TEST_BLOCK_LEDGER_BRAND: u64 = 0x424c_4f43;

    fn page_ledger(capacity: usize) -> AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND> {
        let mut ledger = AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K);
        ledger.reserve_fresh_issue_capacity(capacity).unwrap();
        ledger
    }

    fn block_ledger(capacity: usize) -> AllocationProvenanceLedgerV1<TEST_BLOCK_LEDGER_BRAND> {
        let mut ledger = AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserBlock2M);
        ledger.reserve_fresh_issue_capacity(capacity).unwrap();
        ledger
    }

    fn assert_return_rejected_without_change<const BRAND: u64>(
        ledger: &mut AllocationProvenanceLedgerV1<BRAND>,
        identity: AllocationIdentityV1,
        error: AllocatorProvenanceError,
    ) {
        let records = ledger.records.clone();
        let free = ledger.free_indices.clone();
        let next_id = ledger.next_allocation_id;
        assert_eq!(ledger.reserve_return_identity(identity), Err(error));
        assert_eq!(ledger.records, records);
        assert_eq!(ledger.free_indices, free);
        assert_eq!(ledger.next_allocation_id, next_id);
    }

    fn dense_identity_duplicates(identities: &[AllocationIdentityV1]) -> bool {
        identities
            .iter()
            .enumerate()
            .any(|(index, identity)| identities[index + 1..].contains(identity))
    }

    #[test]
    fn return_identity_duplicates_match_dense_and_preserve_long_journals() {
        let mut pages = page_ledger(0);
        let mut page_ids =
            unsafe { pages.allocate_contiguous_user_pages(4608, |_| 0x4000_0000) }.unwrap();
        let mut blocks = block_ledger(129);
        let mut block_ids: Vec<_> = (0..129)
            .map(|index| {
                blocks
                    .issue_fresh(
                        0x6000_0000 + index * USER_BLOCK_2M_BYTES,
                        AllocationClassV1::LowUserBlock,
                        AllocationOriginV1::FreshExtent,
                    )
                    .unwrap()
                    .identity()
            })
            .collect();
        page_ids.reverse();
        block_ids.rotate_left(37);
        let original_pages = page_ids.clone();
        let original_blocks = block_ids.clone();
        assert_eq!(
            allocation_identity_sets_have_duplicates_v1(&page_ids, &block_ids),
            Ok(false)
        );
        assert!(!dense_identity_duplicates(&page_ids));
        assert!(!dense_identity_duplicates(&block_ids));
        assert_eq!(page_ids, original_pages);
        assert_eq!(block_ids, original_blocks);

        for (first, last) in [(0, 4607), (71, 4097)] {
            let mut duplicate = page_ids.clone();
            duplicate[last] = duplicate[first];
            let before = duplicate.clone();
            assert!(dense_identity_duplicates(&duplicate));
            assert_eq!(
                allocation_identity_sets_have_duplicates_v1(&duplicate, &block_ids),
                Ok(true)
            );
            assert_eq!(duplicate, before);
        }
        let mut duplicate_blocks = block_ids.clone();
        duplicate_blocks[128] = duplicate_blocks[3];
        assert!(dense_identity_duplicates(&duplicate_blocks));
        assert_eq!(
            allocation_identity_sets_have_duplicates_v1(&page_ids, &duplicate_blocks),
            Ok(true)
        );
        assert_eq!(pages.live_count(), 4608);
        assert_eq!(blocks.live_count(), 129);
        pages.validate_state().unwrap();
        blocks.validate_state().unwrap();
    }

    #[test]
    fn compressed_table_observation_checks_address_class_and_incarnation() {
        let mut ledger = page_ledger(2);
        let table = ledger
            .issue_fresh(
                0x2000,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let other = ledger
            .issue_fresh(
                0x3000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let id = table.identity();
        let current = |ledger: &AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND>,
                       at,
                       id: AllocationIdentityV1| {
            ledger.contains_translation_table_at(at, id.allocation_id(), id.generation())
        };
        assert!(current(&ledger, 0x2000, id));
        assert!(!current(&ledger, 0x3000, id));
        assert!(!current(&ledger, 0x3000, other.identity()));
        let token = ledger.reserve_return(table).unwrap();
        assert!(!current(&ledger, 0x2000, id));
        ledger.commit_return_infallible(token);
        let next = ledger
            .issue_recycled(AllocationClassV1::TranslationTable)
            .unwrap();
        assert!(!current(&ledger, 0x2000, id));
        assert!(current(&ledger, 0x2000, next.identity()));
    }

    #[test]
    fn table_retirement_invalidates_at_reservation_even_when_aborted() {
        let mut ledger = page_ledger(2);
        let table = ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let data = ledger
            .issue_fresh(
                0x4000_1000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let initial = ledger.table_retirements();
        let token = ledger.reserve_return(data).unwrap();
        ledger.commit_return_infallible(token);
        assert_eq!(ledger.table_retirements(), initial);
        let token = ledger.reserve_return(table).unwrap();
        let next = ledger.table_retirements();
        assert_eq!(next, initial + 1);
        assert!(ledger.observe_live_exact(table.identity()).is_none());
        assert!(ledger.reserve_return(table).is_err());
        ledger.abort_return_infallible(token);
        assert_eq!(ledger.table_retirements(), next);
        assert!(ledger.observe_live_exact(table.identity()).is_some());
        ledger.table_retirements = u64::MAX - 1;
        let token = ledger.reserve_return(table).unwrap();
        ledger.abort_return_infallible(token);
        assert_eq!(ledger.table_retirements(), u64::MAX);
        let token = ledger.reserve_return(table).unwrap();
        ledger.commit_return_infallible(token);
        let recycled = ledger
            .issue_recycled(AllocationClassV1::TranslationTable)
            .unwrap();
        assert_eq!(
            recycled.identity().physical_start(),
            table.identity().physical_start()
        );
        assert!(ledger.observe_live_exact(table.identity()).is_none());
        assert_eq!(ledger.table_retirements(), u64::MAX);
    }

    #[test]
    fn lookup_hints_match_physical_search_across_live_transitions_and_eviction() {
        let mut ledger = page_ledger(0);
        let first = ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let bucket = LiveAllocationLookupHintsV1::bucket(first.physical_start());
        let collision = (1..=4096)
            .map(|i| first.physical_start() + i * USER_PAGE_4K_BYTES)
            .find(|pa| LiveAllocationLookupHintsV1::bucket(*pa) == bucket)
            .unwrap();
        let other = ledger
            .issue_fresh(
                collision,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let mut hints = LiveAllocationLookupHintsV1::new();
        let check = |hints: &mut LiveAllocationLookupHintsV1,
                     ledger: &AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND>,
                     pa| {
            assert_eq!(hints.observe(ledger, pa), ledger.observe_live(pa));
        };
        for pa in [
            first.physical_start(),
            collision,
            first.physical_start(),
            0,
            0x4000_0001,
            0x7000_0000,
        ] {
            check(&mut hints, &ledger, pa);
        }
        for invalid in [
            usize::MAX,
            usize::MAX - 1,
            (other.allocation_id() - 1) as usize,
        ] {
            hints.slots[bucket] = invalid;
            check(&mut hints, &ledger, first.physical_start());
        }
        let token = ledger.reserve_return_identity(first).unwrap();
        assert!(hints.observe(&ledger, first.physical_start()).is_none());
        ledger.abort_return_infallible(token);
        assert_eq!(
            hints
                .observe(&ledger, first.physical_start())
                .unwrap()
                .identity(),
            first
        );
        let token = ledger.reserve_return_identity(first).unwrap();
        ledger.commit_return_infallible(token);
        assert!(hints.observe(&ledger, first.physical_start()).is_none());
        let recycled = ledger
            .issue_recycled(AllocationClassV1::UserData)
            .unwrap()
            .identity();
        assert_ne!(first, recycled);
        assert_eq!(
            hints
                .observe(&ledger, first.physical_start())
                .unwrap()
                .identity(),
            recycled
        );
        check(&mut hints, &ledger, collision);
        assert_eq!(ledger.record_count(), 2);
        assert_eq!(ledger.free_count(), 0);
    }

    #[test]
    fn exact_observation_preserves_fields_and_live_transitions() {
        let mut ledger = page_ledger(3);
        let first = ledger
            .issue_fresh(
                0x4000_2000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let second = ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let original = first.identity();
        let check =
            |ledger: &AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND>, expected, wanted| {
                assert_eq!(ledger.observe_live_exact(expected), wanted);
                assert_eq!(
                    ledger.observe_live_exact(expected),
                    ledger
                        .observe_live(expected.physical_start())
                        .filter(|w| w.identity() == expected)
                );
            };
        check(&ledger, original, Some(first));
        check(&ledger, second.identity(), Some(second));
        let mut wrong = original;
        for id in [0, 2, 3, u64::MAX] {
            wrong.allocation_id = id;
            check(&ledger, wrong, None);
        }
        for altered in [
            AllocationIdentityV1 {
                generation: 0,
                ..original
            },
            AllocationIdentityV1 {
                generation: 2,
                ..original
            },
            AllocationIdentityV1 {
                domain: AllocatorDomainV1::UserBlock2M,
                ..original
            },
            AllocationIdentityV1 {
                class: AllocationClassV1::TranslationTable,
                ..original
            },
            AllocationIdentityV1 {
                physical_start: second.identity().physical_start(),
                ..original
            },
            AllocationIdentityV1 {
                byte_len: USER_BLOCK_2M_BYTES,
                ..original
            },
        ] {
            check(&ledger, altered, None);
        }
        let reservation = ledger
            .prepare_fresh_issue(AllocationClassV1::UserData, AllocationOriginV1::FreshExtent)
            .unwrap();
        check(&ledger, original, Some(first));
        ledger.abort_fresh_issue_infallible(reservation);
        let token = ledger.reserve_return(first).unwrap();
        check(&ledger, original, None);
        ledger.abort_return_infallible(token);
        check(&ledger, original, Some(first));
        let token = ledger.reserve_return(first).unwrap();
        ledger.commit_return_infallible(token);
        check(&ledger, original, None);
        let recycled = ledger
            .issue_recycled(AllocationClassV1::TranslationTable)
            .unwrap();
        assert_eq!(
            recycled.identity(),
            AllocationIdentityV1 {
                generation: 2,
                class: AllocationClassV1::TranslationTable,
                ..original
            }
        );
        check(&ledger, original, None);
        check(&ledger, recycled.identity(), Some(recycled));
        assert_eq!(ledger.validate_state(), Ok(()));
        let mut blocks = block_ledger(1);
        let block = blocks
            .issue_fresh(
                0x6000_0000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::InitialBootInfo,
            )
            .unwrap();
        assert_eq!(blocks.observe_live_exact(block.identity()), Some(block));
        assert_eq!(blocks.observe_live_exact(original), None);
        assert_eq!(ledger.observe_live_exact(block.identity()), None);
    }

    #[test]
    fn exact_observation_state_rejects_non_dense_ids_and_next_id_drift() {
        let mut ledger = page_ledger(2);
        for pa in [0x4000_2000, 0x4000_0000] {
            ledger
                .issue_fresh(
                    pa,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
        }
        let original = ledger.records.clone();
        let displaced = ledger.records[0];
        ledger.records[0] = ledger.records[1];
        ledger.records[1] = displaced;
        assert!(
            ledger.validate_state().is_err(),
            "reordered IDs cannot validate"
        );
        ledger.records = original.clone();
        ledger.records[1].identity.allocation_id = 3;
        assert!(ledger.validate_state().is_err(), "ID gap cannot validate");
        ledger.records = original;
        ledger.next_allocation_id += 1;
        assert!(
            ledger.validate_state().is_err(),
            "next ID must equal len + 1"
        );
    }

    #[test]
    fn physical_lookup_tracks_disordered_extents_and_current_owners() {
        let mut ledger = page_ledger(0);
        let issue = |ledger: &mut AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND>, addr| {
            ledger.issue_fresh(
                addr,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
        };
        let mut issued = Vec::new();
        for start in [0x5000_0000, 0x4000_0000, 0x5000_2000] {
            issued.push(issue(&mut ledger, start).unwrap().identity());
            issued.push(issue(&mut ledger, start + 4096).unwrap().identity());
        }
        assert_eq!(ledger.physical_runs.len(), 3);
        assert_eq!(ledger.free_physical_slot(0x3fff_f000, 0x4000_1000), None);
        assert_eq!(ledger.free_physical_slot(0x4000_1000, 0x5000_1000), None);
        let mixed = unsafe { ledger.allocate_contiguous_user_pages(3, |_| 0x4800_0000) }.unwrap();
        issued.extend(mixed);
        assert_eq!(ledger.physical_runs.len(), 4);
        for id in &issued {
            assert_eq!(
                ledger.observe_live(id.physical_start()).unwrap().identity(),
                *id
            );
            assert_eq!(ledger.observe_live(id.physical_start() + 1), None);
            assert!(matches!(
                issue(&mut ledger, id.physical_start()),
                Err(AllocatorProvenanceError::CrossPoolOverlap)
            ));
        }
        let id = issued[1];
        let token = ledger.reserve_return_identity(id).unwrap();
        assert_eq!(ledger.observe_live(id.physical_start()), None);
        ledger.commit_return_infallible(token);
        assert!(issue(&mut ledger, id.physical_start()).is_err());
        let recycled = ledger
            .issue_recycled(AllocationClassV1::TranslationTable)
            .unwrap();
        assert_ne!(recycled.identity(), id);
        assert_eq!(ledger.observe_live(id.physical_start()), Some(recycled));
        assert_eq!(ledger.observe_live_exact(id), None);
        assert_eq!(ledger.observe_live(0x4900_0000), None);
        assert_eq!(ledger.validate_state(), Ok(()));
        ledger.physical_runs[0].first_record = usize::MAX;
        assert!(ledger.validate_state().is_err());
        assert_eq!(ledger.observe_live(0x4000_0000), None);
    }

    struct BatchPageAllocator {
        ledger: AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND>,
        next: u64,
        calls: usize,
        fail_at: Option<usize>,
        issued: Vec<AllocationIdentityV1>,
        returned: Vec<AllocationIdentityV1>,
        class: AllocationClassV1,
    }

    impl BatchPageAllocator {
        fn new() -> Self {
            Self {
                ledger: page_ledger(8),
                next: 0x4000_0000,
                calls: 0,
                fail_at: None,
                issued: Vec::new(),
                returned: Vec::new(),
                class: AllocationClassV1::UserData,
            }
        }
    }

    impl UnpublishedUserPageAllocatorV1 for BatchPageAllocator {
        fn allocate_unpublished_page(
            &mut self,
        ) -> Result<AllocationIdentityV1, AllocatorProvenanceError> {
            let call = self.calls;
            self.calls += 1;
            if self.fail_at == Some(call) {
                return Err(AllocatorProvenanceError::CapacityExhausted);
            }
            let witness = if self.ledger.free_count() != 0 {
                self.ledger.issue_recycled(self.class)?
            } else {
                let witness = self.ledger.issue_fresh(
                    self.next,
                    self.class,
                    AllocationOriginV1::FreshExtent,
                )?;
                self.next += USER_PAGE_4K_BYTES;
                witness
            };
            self.issued.push(witness.identity());
            Ok(witness.identity())
        }

        fn return_unpublished_page_infallible(&mut self, identity: AllocationIdentityV1) {
            let token = self.ledger.reserve_return_identity(identity).unwrap();
            self.ledger.commit_return_infallible(token);
            self.returned.push(identity);
        }
    }

    #[test]
    fn contiguous_resource_request_skips_fragmented_free_prefix() {
        let mut allocator = BatchPageAllocator::new();
        let original = collect_unpublished_pages_for_test(&mut allocator, 3).unwrap();
        allocator.return_unpublished_page_infallible(original[0]);
        allocator.return_unpublished_page_infallible(original[2]);
        allocator.next = 0x4020_0000;
        let pages = unsafe {
            allocator
                .ledger
                .allocate_contiguous_user_pages(2, |_| allocator.next)
        }
        .expect("fragmented free pages must not hide a usable fresh extent");
        assert_eq!(pages[0].physical_start(), 0x4020_0000);
        assert_eq!(pages[1].physical_start(), 0x4020_1000);
        assert_eq!(
            allocator
                .ledger
                .observe_live(original[1].physical_start())
                .unwrap()
                .identity(),
            original[1]
        );
    }

    #[test]
    fn contiguous_pool_search_preserves_outside_owner_and_free_list_order() {
        let mut ledger = page_ledger(6);
        let mut all = Vec::new();
        for i in 0..6 {
            all.push(
                ledger
                    .issue_fresh(
                        0x4000_0000 + i * 4096,
                        AllocationClassV1::UserData,
                        AllocationOriginV1::FreshExtent,
                    )
                    .unwrap()
                    .identity(),
            );
        }
        for i in [3, 4, 5, 0, 2] {
            let token = ledger.reserve_return_identity(all[i]).unwrap();
            ledger.commit_return_infallible(token);
        }
        // LIFO's prefix is [2, 0, 5], while the usable run is [2, 3, 4].
        let pages =
            unsafe { ledger.allocate_contiguous_user_pages(3, |_| panic!("free run exists")) }
                .unwrap();
        assert_eq!(
            pages.iter().map(|p| p.physical_start()).collect::<Vec<_>>(),
            vec![0x4000_2000, 0x4000_3000, 0x4000_4000]
        );
        assert_eq!(
            ledger
                .observe_live(all[1].physical_start())
                .unwrap()
                .identity(),
            all[1]
        );
        assert_eq!(ledger.free_indices, vec![5, 0]);
        for (p, old) in pages.iter().zip(&all[2..5]) {
            assert_eq!(p.allocation_id(), old.allocation_id());
            assert_eq!(p.generation(), old.generation() + 1);
            assert_eq!(
                ledger.reserve_return_identity(*old),
                Err(AllocatorProvenanceError::GenerationMismatch)
            );
        }
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn contiguous_pool_failure_does_not_consume_fragmented_credits() {
        let mut ledger = page_ledger(2);
        for pa in [0x4000_0000, 0x4000_2000] {
            let witness = ledger
                .issue_fresh(
                    pa,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let token = ledger.reserve_return(witness).unwrap();
            ledger.commit_return_infallible(token);
        }
        let records = ledger.records.clone();
        let free = ledger.free_indices.clone();
        let next = ledger.next_allocation_id;
        assert_eq!(
            unsafe { ledger.allocate_contiguous_user_pages(2, |_| 0) },
            Err(AllocatorProvenanceError::CapacityExhausted)
        );
        assert_eq!(ledger.records, records);
        assert_eq!(ledger.free_indices, free);
        assert_eq!(ledger.next_allocation_id, next);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn contiguous_pool_generation_exhaustion_is_atomic_for_entire_run() {
        let mut ledger = page_ledger(2);
        for pa in [0x4000_0000, 0x4000_1000] {
            let witness = ledger
                .issue_fresh(
                    pa,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let token = ledger.reserve_return(witness).unwrap();
            ledger.commit_return_infallible(token);
        }
        ledger.records[1].identity.generation = u64::MAX;
        let before = ledger.records.clone();
        let free = ledger.free_indices.clone();
        assert_eq!(
            unsafe { ledger.allocate_contiguous_user_pages(2, |_| panic!("no fresh fallback")) },
            Err(AllocatorProvenanceError::GenerationExhausted)
        );
        assert_eq!(ledger.records, before);
        assert_eq!(ledger.free_indices, free);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn contiguous_pool_invalid_request_or_exhausted_ids_has_no_physical_effect() {
        let mut ledger = page_ledger(0);
        for count in [0, usize::MAX] {
            assert_eq!(
                unsafe { ledger.allocate_contiguous_user_pages(count, |_| panic!("no effect")) },
                Err(AllocatorProvenanceError::InvalidRange)
            );
        }
        ledger.next_allocation_id = u64::MAX - 511;
        assert_eq!(
            unsafe {
                ledger.allocate_contiguous_user_pages(1, |_| panic!("spare IDs also reserved"))
            },
            Err(AllocatorProvenanceError::GenerationExhausted)
        );
        assert_eq!(ledger.record_count(), 0);
        assert_eq!(ledger.free_count(), 0);
        let mut wrong = block_ledger(0);
        assert_eq!(
            unsafe { wrong.allocate_contiguous_user_pages(1, |_| panic!("wrong pool")) },
            Err(AllocatorProvenanceError::DomainMismatch)
        );
    }

    #[test]
    fn contiguous_pool_keeps_existing_fresh_issue_reservation_exclusive() {
        let mut ledger = page_ledger(1);
        let reservation = ledger
            .prepare_fresh_issue(AllocationClassV1::UserData, AllocationOriginV1::FreshExtent)
            .unwrap();
        assert_eq!(
            unsafe { ledger.allocate_contiguous_user_pages(1, |_| panic!("reserved")) },
            Err(AllocatorProvenanceError::ReturnAlreadyReserved)
        );
        ledger.abort_fresh_issue_infallible(reservation);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn owned_returns_reuse_storage_and_roll_back_only_the_accepted_prefix() {
        let mut ledger = page_ledger(3);
        let ids: Vec<_> = [0x4000_2000, 0x4000_0000, 0x4000_1000]
            .into_iter()
            .map(|pa| {
                ledger
                    .issue_fresh(
                        pa,
                        AllocationClassV1::UserData,
                        AllocationOriginV1::FreshExtent,
                    )
                    .unwrap()
                    .identity()
            })
            .collect();
        let wrong_class = AllocationIdentityV1 {
            class: AllocationClassV1::TranslationTable,
            ..ids[1]
        };
        let (error, _) = ledger
            .reserve_owned_returns(vec![ids[0], wrong_class])
            .unwrap_err();
        assert_eq!(error, AllocatorProvenanceError::DomainMismatch);
        assert!(ledger.observe_live(ids[0].physical_start()).is_some());
        let already_held = ledger.reserve_return_identity(ids[2]).unwrap();
        let rejected = vec![ids[0], ids[1], ids[2]];
        let allocation = rejected.as_ptr();
        let (error, rejected) = ledger.reserve_owned_returns(rejected).unwrap_err();
        assert_eq!(error, AllocatorProvenanceError::ReturnAlreadyReserved);
        assert_eq!(rejected.as_ptr(), allocation);
        assert_eq!(rejected, ids);
        assert!(ledger.observe_live(ids[0].physical_start()).is_some());
        assert!(ledger.observe_live(ids[1].physical_start()).is_some());
        assert!(ledger.observe_live(ids[2].physical_start()).is_none());
        ledger.abort_return_infallible(already_held);
        let owner = ledger.reserve_owned_returns(rejected).unwrap();
        assert_eq!(owner.identities().as_ptr(), allocation);
        assert_eq!(owner.identities(), ids.as_slice());
        ledger.abort_owned_returns(owner);
        let original = ids.as_ptr();
        let expected_next = ids[2].physical_start();
        let owner = ledger.reserve_owned_returns(ids).unwrap();
        assert_eq!(owner.identities().as_ptr(), original);
        ledger.commit_owned_returns(owner);
        assert_eq!(ledger.free_count(), 3);
        let next = ledger.issue_recycled(AllocationClassV1::UserData).unwrap();
        assert_eq!(next.identity().physical_start(), expected_next);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn exact_return_dense_slot_keeps_validation_order_and_abort_identity() {
        let mut ledger = page_ledger(3);
        let witnesses: Vec<_> = [0x4000_2000, 0x4000_0000, 0x4000_1000]
            .into_iter()
            .map(|pa| {
                ledger
                    .issue_fresh(
                        pa,
                        AllocationClassV1::UserData,
                        AllocationOriginV1::FreshExtent,
                    )
                    .unwrap()
            })
            .collect();
        let identity = witnesses[1].identity();
        for id in [0, 99, u64::MAX] {
            assert_return_rejected_without_change(
                &mut ledger,
                AllocationIdentityV1 {
                    allocation_id: id,
                    ..identity
                },
                AllocatorProvenanceError::UnknownAllocation,
            );
        }
        for (invalid, error) in [
            (
                AllocationIdentityV1 {
                    allocation_id: 0,
                    domain: AllocatorDomainV1::UserBlock2M,
                    ..identity
                },
                AllocatorProvenanceError::DomainMismatch,
            ),
            (
                AllocationIdentityV1 {
                    allocation_id: 0,
                    byte_len: 0,
                    ..identity
                },
                AllocatorProvenanceError::InvalidRange,
            ),
            (
                AllocationIdentityV1 {
                    allocation_id: 0,
                    class: AllocationClassV1::BootInfoBlock,
                    ..identity
                },
                AllocatorProvenanceError::DomainMismatch,
            ),
            (
                AllocationIdentityV1 {
                    allocation_id: 0,
                    physical_start: identity.physical_start + 1,
                    ..identity
                },
                AllocatorProvenanceError::InvalidAlignment,
            ),
            (
                AllocationIdentityV1 {
                    physical_start: identity.physical_start + USER_PAGE_4K_BYTES,
                    generation: identity.generation + 1,
                    ..identity
                },
                AllocatorProvenanceError::InvalidRange,
            ),
            (
                AllocationIdentityV1 {
                    generation: identity.generation + 1,
                    ..identity
                },
                AllocatorProvenanceError::GenerationMismatch,
            ),
        ] {
            assert_return_rejected_without_change(&mut ledger, invalid, error);
        }
        let original = ledger.records.clone();
        ledger.records[1].identity.domain = AllocatorDomainV1::UserBlock2M;
        assert_return_rejected_without_change(
            &mut ledger,
            identity,
            AllocatorProvenanceError::DomainMismatch,
        );
        ledger.records = original;
        for (index, witness) in witnesses.into_iter().enumerate() {
            let before = ledger.records.clone();
            let token = ledger.reserve_return(witness).unwrap();
            assert_eq!(token.record_index, index);
            assert_eq!(token.identity, witness.identity());
            ledger.abort_return_infallible(token);
            assert_eq!(ledger.records, before);
            assert_eq!(ledger.validate_state(), Ok(()));
        }
    }

    #[test]
    fn stale_duplicate_and_reserved_returns_fail_closed() {
        let mut ledger = page_ledger(1);
        let first = ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let token = ledger.reserve_return(first).unwrap();
        assert_eq!(
            ledger.reserve_return(first),
            Err(AllocatorProvenanceError::ReturnAlreadyReserved)
        );
        ledger.commit_return_infallible(token);
        assert_eq!(
            ledger.reserve_return(first),
            Err(AllocatorProvenanceError::AlreadyReturned)
        );
        let recycled = ledger.issue_recycled(AllocationClassV1::UserData).unwrap();
        assert_eq!(
            ledger.reserve_return(first),
            Err(AllocatorProvenanceError::GenerationMismatch)
        );
        assert!(ledger.reserve_return(recycled).is_ok());
    }

    #[test]
    fn raw_foreign_unaligned_and_overlap_are_rejected() {
        let mut ledger = page_ledger(2);
        ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        assert_eq!(
            ledger.issue_fresh(
                0x4000_0001,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            ),
            Err(AllocatorProvenanceError::InvalidAlignment)
        );
        assert_eq!(ledger.observe_live(0x5000_0000), None);
        assert_eq!(
            ledger.issue_fresh(
                0x4000_0000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            ),
            Err(AllocatorProvenanceError::CrossPoolOverlap)
        );
    }

    #[test]
    fn consecutive_fresh_issues_each_hold_a_return_credit() {
        let mut ledger: AllocationProvenanceLedgerV1<TEST_PAGE_LEDGER_BRAND> =
            AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K);
        let mut witnesses = Vec::new();
        for index in 0..7u64 {
            witnesses.push(
                ledger
                    .issue_fresh(
                        0x4000_0000 + index * USER_PAGE_4K_BYTES,
                        AllocationClassV1::TranslationTable,
                        AllocationOriginV1::FreshExtent,
                    )
                    .unwrap(),
            );
        }
        assert_eq!(ledger.record_count(), 7);
        assert!(ledger.free_indices.capacity() >= 7);
        for witness in witnesses {
            let token = ledger.reserve_return(witness).unwrap();
            ledger.commit_return_infallible(token);
        }
        assert_eq!(ledger.free_count(), 7);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn initial_bootinfo_is_single_adoption_with_one_fresh_pair_sibling() {
        let mut blocks = block_ledger(2);
        let initial = blocks
            .issue_fresh(
                0x5000_0000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::InitialBootInfo,
            )
            .unwrap();
        let sibling = blocks
            .issue_fresh(
                0x5020_0000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        assert_eq!(initial.identity().class(), AllocationClassV1::BootInfoBlock);
        assert_eq!(sibling.identity().class(), AllocationClassV1::BootInfoBlock);
        assert_ne!(
            initial.identity().physical_start(),
            sibling.identity().physical_start()
        );
        assert_eq!(blocks.live_count(), 2);
        assert!(!blocks.can_issue_initial_bootinfo());
        assert_eq!(
            blocks.issue_fresh(
                0x5040_0000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::InitialBootInfo,
            ),
            Err(AllocatorProvenanceError::ConflictingAdoption)
        );
        assert_eq!(blocks.validate_state(), Ok(()));
        let mut pages = page_ledger(1);
        assert_eq!(
            pages.issue_fresh(
                0x6000_0000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::InitialBootInfo,
            ),
            Err(AllocatorProvenanceError::DomainMismatch)
        );
    }

    #[test]
    fn fixed_slot_generation_is_nonzero_monotonic_and_checked() {
        assert_eq!(next_fixed_slot_generation(0), Ok(1));
        assert_eq!(next_fixed_slot_generation(7), Ok(8));
        assert_eq!(
            next_fixed_slot_generation(u64::MAX),
            Err(AllocatorProvenanceError::GenerationExhausted)
        );
    }

    #[test]
    fn fixed_slot_pool_rechecks_changes_and_binds_each_live_owner() {
        let mut pool = FixedSlotPool::<4, 1>::new();
        assert!(!pool.has_current_audit());
        assert!(pool.checked().is_some());
        assert!(pool.has_current_audit());
        pool.next = 1;
        assert!(!pool.has_current_audit());
        assert!(pool.checked().is_none());
        assert!(!pool.has_current_audit());
        pool.owner_roots[0] = 0x1000;
        pool.owner_root_generations[0] = 3;
        pool.issue_generations[0] = 7;
        for _ in 0..2 {
            let view = pool.checked().unwrap();
            assert_eq!(view.owner_issue_generation(0, 0x1000, 3), Some(7));
            assert_eq!(view.owner_issue_generation(0, 0x1000, 2), None);
            assert_eq!(view.owner_issue_generation(0, 0x2000, 3), None);
            assert_eq!(view.owner_issue_generation(1, 0x1000, 3), None);
        }
        pool.free.push(0).unwrap();
        assert!(pool.checked().is_none());
        pool.owner_roots[0] = 0;
        pool.owner_root_generations[0] = 0;
        assert!(
            pool.checked()
                .unwrap()
                .owner_issue_generation(0, 0x1000, 3)
                .is_none()
        );
        pool.free.push(0).unwrap();
        assert!(pool.checked().is_none());
        pool.free.pop();
        assert!(pool.checked().is_some());
        pool.free.pop();
        pool.owner_roots[0] = 0x2000;
        pool.owner_root_generations[0] = 5;
        pool.issue_generations[0] = 8;
        assert_eq!(
            pool.checked().unwrap().owner_issue_generation(0, 0x2000, 5),
            Some(8)
        );
        pool.issue_generations[3] = 1;
        assert!(pool.checked().is_none());
    }

    #[test]
    fn checked_fixed_slot_view_rejects_invalid_partition_and_shape() {
        let owners = [11, 0, 12, 0];
        let roots = [5, 0, 6, 0];
        let issues = [1, 2, 4, 0];
        for free in [&[][..], &[1, 1][..], &[0, 1][..], &[1, 3][..]] {
            assert!(
                ValidatedFixedSlotStateV1::validate::<1>(3, free, &owners, &roots, &issues)
                    .is_none()
            );
        }
        assert!(
            ValidatedFixedSlotStateV1::validate::<1>(5, &[1], &owners, &roots, &issues).is_none()
        );
        assert!(
            ValidatedFixedSlotStateV1::validate::<1>(3, &[1], &owners, &roots[..3], &issues)
                .is_none()
        );
        assert!(
            ValidatedFixedSlotStateV1::validate::<0>(3, &[1], &owners, &roots, &issues).is_none()
        );
        let mut stale = issues;
        stale[2] = 0;
        assert!(
            ValidatedFixedSlotStateV1::validate::<1>(3, &[1], &owners, &roots, &stale).is_none()
        );
        stale = issues;
        stale[3] = 1;
        assert!(
            ValidatedFixedSlotStateV1::validate::<1>(3, &[1], &owners, &roots, &stale).is_none()
        );
    }

    #[test]
    fn fixed_slot_bitmap_checks_all_1024_slots_and_word_boundaries() {
        let mut owners = core::array::from_fn::<_, 1024, _>(|i| i as u64 + 11);
        let mut roots = core::array::from_fn::<_, 1024, _>(|i| i as u64 + 21);
        let mut issues = [u64::MAX; 1024];
        let mut free = vec![0, 63, 64, 65, 511, 512, 1023];
        for &index in &free {
            owners[index] = 0;
            roots[index] = 0;
        }
        assert_eq!(core::mem::size_of::<[u64; 16]>(), 128);
        assert!(validate_fixed_slot_state::<16>(
            1024, &free, &owners, &roots, &issues
        ));
        free.reverse();
        assert!(validate_fixed_slot_state::<16>(
            1024, &free, &owners, &roots, &issues
        ));
        for index in 0..1024 {
            let owner = owners[index];
            owners[index] = if owner == 0 { 1 } else { 0 };
            assert!(!validate_fixed_slot_state::<16>(
                1024, &free, &owners, &roots, &issues
            ));
            owners[index] = owner;
            let root = roots[index];
            roots[index] = if root == 0 { 1 } else { 0 };
            assert!(!validate_fixed_slot_state::<16>(
                1024, &free, &owners, &roots, &issues
            ));
            roots[index] = root;
            issues[index] = 0;
            assert!(!validate_fixed_slot_state::<16>(
                1024, &free, &owners, &roots, &issues
            ));
            issues[index] = u64::MAX;
        }
        free.push(1023);
        assert!(!validate_fixed_slot_state::<16>(
            1024, &free, &owners, &roots, &issues
        ));
        free.pop();
        for outside in [1024, usize::MAX] {
            free.push(outside);
            assert!(!validate_fixed_slot_state::<16>(
                1024, &free, &owners, &roots, &issues
            ));
            free.pop();
        }
        owners.fill(0);
        roots.fill(0);
        let all_free: Vec<_> = (0..1024).rev().collect();
        assert!(validate_fixed_slot_state::<16>(
            1024, &all_free, &owners, &roots, &issues
        ));
    }

    #[test]
    fn fixed_slot_batch_is_canonical_and_binds_physical_owner_generation() {
        let base = 0x7000_0000;
        let valid = [
            FixedSlotWitnessV1 {
                slot_index: 1,
                physical_start: base + USER_PAGE_4K_BYTES,
                owner_identity: 41,
                owner_generation: 7,
                issue_generation: 3,
            },
            FixedSlotWitnessV1 {
                slot_index: 3,
                physical_start: base + 3 * USER_PAGE_4K_BYTES,
                owner_identity: 41,
                owner_generation: 7,
                issue_generation: 9,
            },
        ];
        assert_eq!(
            validate_canonical_fixed_slot_batch(&valid, 4, base, USER_PAGE_4K_BYTES),
            Ok(())
        );
        assert_eq!(
            validate_canonical_fixed_slot_batch(&[valid[1], valid[0]], 4, base, USER_PAGE_4K_BYTES,),
            Err(AllocatorProvenanceError::DuplicateBatchEntry)
        );
        for invalid in [
            FixedSlotWitnessV1 {
                issue_generation: 0,
                ..valid[0]
            },
            FixedSlotWitnessV1 {
                owner_identity: 0,
                ..valid[0]
            },
            FixedSlotWitnessV1 {
                owner_generation: 0,
                ..valid[0]
            },
            FixedSlotWitnessV1 {
                physical_start: base,
                ..valid[0]
            },
            FixedSlotWitnessV1 {
                slot_index: 4,
                physical_start: base + 4 * USER_PAGE_4K_BYTES,
                ..valid[0]
            },
        ] {
            assert!(
                validate_canonical_fixed_slot_batch(&[invalid], 4, base, USER_PAGE_4K_BYTES,)
                    .is_err()
            );
        }
    }

    #[test]
    fn fixed_slot_return_seal_rejects_stale_incomplete_and_over_capacity_plans() {
        let base = 0x7100_0000;
        let live = [
            FixedSlotWitnessV1 {
                slot_index: 0,
                physical_start: base,
                owner_identity: 41,
                owner_generation: 8,
                issue_generation: 3,
            },
            FixedSlotWitnessV1 {
                slot_index: 2,
                physical_start: base + 2 * USER_PAGE_4K_BYTES,
                owner_identity: 41,
                owner_generation: 8,
                issue_generation: 5,
            },
        ];
        assert_eq!(
            validate_fixed_slot_return_seal(&live, &live, 4, base, USER_PAGE_4K_BYTES, 2,),
            Ok(())
        );
        for stale in [
            FixedSlotWitnessV1 {
                owner_generation: 7,
                ..live[0]
            },
            FixedSlotWitnessV1 {
                issue_generation: 2,
                ..live[0]
            },
        ] {
            assert_eq!(
                validate_fixed_slot_return_seal(
                    &[stale, live[1]],
                    &live,
                    4,
                    base,
                    USER_PAGE_4K_BYTES,
                    2,
                ),
                Err(AllocatorProvenanceError::GenerationMismatch)
            );
        }
        assert_eq!(
            validate_fixed_slot_return_seal(&live[..1], &live, 4, base, USER_PAGE_4K_BYTES, 2,),
            Err(AllocatorProvenanceError::GenerationMismatch)
        );
        assert_eq!(
            validate_fixed_slot_return_seal(&live, &live, 4, base, USER_PAGE_4K_BYTES, 3,),
            Err(AllocatorProvenanceError::CapacityExhausted)
        );
    }

    #[test]
    fn a_page_out_of_generations_is_never_handed_out_again() {
        let mut ledger = page_ledger(1);
        let page = ledger
            .issue_fresh(
                0x4000_0000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap();
        let token = ledger.reserve_return(page).unwrap();
        ledger.commit_return_infallible(token);
        ledger.records[0].identity.generation = u64::MAX;
        assert_eq!(
            ledger.issue_recycled(AllocationClassV1::UserData),
            Err(AllocatorProvenanceError::GenerationExhausted)
        );
        assert_eq!((ledger.live_count(), ledger.free_count()), (0, 1));
    }
}

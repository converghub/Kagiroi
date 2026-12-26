use crate::early_println;
use crate::memory::reclaim;
use crate::sync::{Mutex, MutexGuard};
use alloc::{sync::Arc, vec::Vec};
use bootloader_api::info::{MemoryRegion, MemoryRegionKind};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use x86_64::{
    PhysAddr, VirtAddr,
    structures::paging::{
        FrameAllocator, Mapper, OffsetPageTable, Page, PageSize, PageTable, PageTableFlags,
        PhysFrame, Size2MiB, Size4KiB, mapper::MapToError, page_table::PageTableEntry,
    },
};

use crate::memory::allocator_provenance_core::{
    AllocationClassV1, AllocationIdentityV1, AllocationOriginV1, AllocationProvenanceLedgerV1,
    AllocatorDomainV1, AllocatorProvenanceError, AllocatorReturnTokenV1,
};

#[path = "publication_pair_core.rs"]
mod publication_pair_core;
use publication_pair_core::{
    X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1, X86PageTablePublicationPairPreflightEntryV1,
    for_each_x86_page_table_publication_pair_ordinal_after_preflight_v1,
    x86_page_table_publication_pair_reverse_ordinals_v1,
};

const X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1: u64 = 0x5838_3655_5046_5631;

static PAGE_TABLE_MUTATION_LOCK: Mutex<()> = Mutex::new(());
static LIVE_PAGE_TABLE_ROOT_IDENTITIES:
    crate::memory::execution_address_identity_core::ExecutionAddressIdentityMirrorV1<
        { crate::proc::MAX_ENVS },
    > = crate::memory::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::new();
static NEXT_LIVE_PAGE_TABLE_ROOT_INCARNATION: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct UnpublishedPageTableRootRegistryEntryV1 {
    root: u64,
    root_generation: u64,
    endpoint_journal_pid: u32,
    endpoint_journal_count: u16,
}

impl UnpublishedPageTableRootRegistryEntryV1 {
    const EMPTY: Self = Self {
        root: 0,
        root_generation: 0,
        endpoint_journal_pid: 0,
        endpoint_journal_count: 0,
    };

    const fn matches_exact(self, root: u64, root_generation: u64) -> bool {
        root != 0
            && root_generation != 0
            && self.root == root
            && self.root_generation == root_generation
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 protected-endpoint mapping custody before the atomic Phase 6 construction origin"
)]
fn unpublished_page_table_root_registry_slot_exact_v1(
    claims: &[UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS],
    root: u64,
    root_generation: u64,
) -> Option<usize> {
    let mut found = None;
    for (index, claim) in claims.iter().copied().enumerate() {
        if claim.matches_exact(root, root_generation) && found.replace(index).is_some() {
            page_table_mutation_fail_stop();
        }
    }
    found
}

static UNPUBLISHED_PAGE_TABLE_ROOTS: Mutex<
    [UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS],
> = Mutex::new([UnpublishedPageTableRootRegistryEntryV1::EMPTY; crate::proc::MAX_ENVS]);

fn common_published_execution_generation_identity_v1(
    full_pid: u32,
    root: u64,
) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
        full_pid, root,
    )
    .map(|admission| admission.identity())
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 protected-endpoint mapping custody before the atomic Phase 6 construction origin"
)]
fn reserve_unpublished_endpoint_mapping_journal_exact_v1(
    full_pid: u32,
    root: u64,
    root_generation: u64,
) -> bool {
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
        return false;
    }
    let mut claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    let Some(slot) =
        unpublished_page_table_root_registry_slot_exact_v1(&claims, root, root_generation)
    else {
        return false;
    };
    let claim = &mut claims[slot];
    if (claim.endpoint_journal_pid != 0 && claim.endpoint_journal_pid != full_pid)
        || claim.endpoint_journal_count == u16::MAX
    {
        return false;
    }
    claim.endpoint_journal_pid = full_pid;
    claim.endpoint_journal_count += 1;
    true
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 protected-endpoint mapping custody before the atomic Phase 6 construction origin"
)]
fn release_unpublished_endpoint_mapping_journal_exact_v1(
    full_pid: u32,
    root: u64,
    root_generation: u64,
) -> bool {
    let mut claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    let Some(slot) =
        unpublished_page_table_root_registry_slot_exact_v1(&claims, root, root_generation)
    else {
        return false;
    };
    let claim = &mut claims[slot];
    if claim.endpoint_journal_pid != full_pid || claim.endpoint_journal_count == 0 {
        page_table_mutation_fail_stop();
    }
    claim.endpoint_journal_count -= 1;
    if claim.endpoint_journal_count == 0 {
        claim.endpoint_journal_pid = 0;
    }
    true
}
static PUBLISHED_PAGE_TABLE_ROOT_CUSTODIES_V1: Mutex<Vec<PublishedPageTableRootCustodySlotV1>> =
    Mutex::new(Vec::new());
static TLB_SHOOTDOWN_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static TLB_SHOOTDOWN_ROOT: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::x86_64::cpu::MAX_CORE];
static TLB_SHOOTDOWN_VADDR: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::x86_64::cpu::MAX_CORE];
static TLB_SHOOTDOWN_SCOPE: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::x86_64::cpu::MAX_CORE];
static TLB_SHOOTDOWN_REQUEST: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::x86_64::cpu::MAX_CORE];
static TLB_SHOOTDOWN_ACK: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::x86_64::cpu::MAX_CORE];

/// MappingLease exclusion plus one global page-table writer lane. The latter
/// covers legacy x86 writers that do not otherwise share a per-root lock;
/// MappingLease binds the mutation to the exact live address-space root.
#[must_use = "page-table mutation authority must cover the entire write transaction"]
pub struct PageTableMutationAuthorityV1 {
    _lease: crate::memory::mapping_lease::AddressSpaceMutationGuard,
    _writer: MutexGuard<'static, ()>,
    custody: PageTableRootCustodyV1,
    root: u64,
}

type LivePageTableRootPinCoreV1 =
    crate::memory::execution_address_identity_core::ExecutionAddressIdentityPinV1<
        'static,
        { crate::proc::MAX_ENVS },
    >;

/// Move-only custody for one exact Proc generation and live x86 page-table
/// root incarnation. It deliberately exposes observation and revalidation,
/// but no writer upgrade or root mutation authority.
#[must_use = "a live page-table-root identity pin must cover exact CR3 publication"]
pub(crate) struct LivePageTableRootIdentityPinV1 {
    root: LivePageTableRootPinCoreV1,
    proc: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
}

impl LivePageTableRootIdentityPinV1 {
    pub(crate) const fn pid(&self) -> u32 {
        self.proc.pid()
    }

    pub(crate) const fn root(&self) -> u64 {
        self.root.root()
    }

    pub(crate) const fn root_incarnation(&self) -> u64 {
        self.root.incarnation()
    }

    pub(crate) const fn address_revision(&self) -> u64 {
        self.proc.address_revision()
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.proc.pid() == self.root.pid()
            && self.proc.root() == self.root.root()
            && self.proc.revalidate()
            && self.root.revalidate()
    }
}

type LivePageTableRootWriterV1 =
    crate::memory::execution_address_identity_core::ExecutionAddressIdentityWriteGuardV1<
        'static,
        { crate::proc::MAX_ENVS },
    >;

struct UnpublishedPageTableRootClaimV1 {
    root: u64,
    root_generation: u64,
    slot: usize,
    registered: AtomicBool,
}

impl Drop for UnpublishedPageTableRootClaimV1 {
    fn drop(&mut self) {
        if !self.registered.load(Ordering::Acquire) {
            return;
        }
        let mut claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
        let Some(claim) = claims
            .get(self.slot)
            .copied()
            .filter(|claim| claim.matches_exact(self.root, self.root_generation))
        else {
            page_table_mutation_fail_stop();
        };
        // A registered root is still unpublished. Its descriptor journals
        // therefore remain hidden rollback authorities and must be released
        // before the root owner can disappear. Publication transfers both
        // fields into PublishedPageTableRootCustodyV1 before clearing this
        // registry slot.
        if claim.endpoint_journal_pid != 0 || claim.endpoint_journal_count != 0 {
            page_table_mutation_fail_stop();
        }
        claims[self.slot] = UnpublishedPageTableRootRegistryEntryV1::EMPTY;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UnpublishedFrameClassV1 {
    RootTranslationTable,
    ChildTranslationTable,
    BootInfoData,
    UserData,
}

impl UnpublishedFrameClassV1 {
    const fn provenance_class(self) -> AllocationClassV1 {
        match self {
            Self::RootTranslationTable | Self::ChildTranslationTable => {
                AllocationClassV1::TranslationTable
            }
            Self::BootInfoData | Self::UserData => AllocationClassV1::UserData,
        }
    }
}

/// Move-only ownership of one exact allocator issue. `PhysFrame` is only an
/// address observation; return authority remains the generation-bound identity.
#[must_use = "an unpublished frame owner must remain in generation custody until publish or abort"]
struct UnpublishedFrameOwnerV1 {
    frame: PhysFrame<Size4KiB>,
    identity: AllocationIdentityV1,
    class: UnpublishedFrameClassV1,
}

impl UnpublishedFrameOwnerV1 {
    fn frame(&self) -> PhysFrame<Size4KiB> {
        self.frame
    }

    fn matches_exact(&self) -> bool {
        self.identity.physical_start() == self.frame.start_address().as_u64()
            && self.identity.domain() == AllocatorDomainV1::UserPage4K
            && self.identity.class() == self.class.provenance_class()
            && self.identity.allocation_id() != 0
            && self.identity.generation() != 0
    }
}

/// Exact construction allocations in issue order. Aborting consumes the whole
/// address-space owner and returns every allocation in reverse order.
struct UnpublishedFrameCustodyV1 {
    allocations: Vec<UnpublishedFrameOwnerV1>,
    return_tokens: Vec<AllocatorReturnTokenV1<X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1>>,
    terminal: bool,
}

impl UnpublishedFrameCustodyV1 {
    fn try_empty(initial_capacity: usize) -> Result<Self, ()> {
        let mut allocations = Vec::new();
        allocations
            .try_reserve_exact(initial_capacity)
            .map_err(|_| ())?;
        let mut return_tokens = Vec::new();
        return_tokens
            .try_reserve_exact(initial_capacity)
            .map_err(|_| ())?;
        Ok(Self {
            allocations,
            return_tokens,
            terminal: false,
        })
    }

    fn root_frame(&self) -> PhysFrame<Size4KiB> {
        self.allocations
            .first()
            .filter(|owner| owner.class == UnpublishedFrameClassV1::RootTranslationTable)
            .unwrap_or_else(|| page_table_mutation_fail_stop())
            .frame()
    }

    fn owns_root_exact(&self, root: u64) -> bool {
        root != 0
            && self.allocations.first().is_some_and(|owner| {
                owner.class == UnpublishedFrameClassV1::RootTranslationTable
                    && owner.frame.start_address().as_u64() == root
            })
            && self
                .allocations
                .iter()
                .filter(|owner| owner.class == UnpublishedFrameClassV1::RootTranslationTable)
                .count()
                == 1
    }

    fn owns_bootinfo_pages_exact(&self, physical_pages: &[u64]) -> bool {
        !physical_pages.is_empty()
            && self
                .allocations
                .iter()
                .filter(|owner| owner.class == UnpublishedFrameClassV1::BootInfoData)
                .count()
                == physical_pages.len()
            && physical_pages.iter().copied().all(|physical| {
                physical != 0
                    && physical % Size4KiB::SIZE == 0
                    && self
                        .allocations
                        .iter()
                        .filter(|owner| {
                            owner.class == UnpublishedFrameClassV1::BootInfoData
                                && owner.frame.start_address().as_u64() == physical
                        })
                        .count()
                        == 1
            })
    }

    fn reserve_additional(&mut self, additional: usize) -> Result<(), ()> {
        let required = self.allocations.len().checked_add(additional).ok_or(())?;
        self.allocations
            .try_reserve_exact(additional)
            .map_err(|_| ())?;
        if self.return_tokens.capacity() < required {
            self.return_tokens
                .try_reserve_exact(required)
                .map_err(|_| ())?;
        }
        Ok(())
    }

    fn push_infallible(&mut self, owner: UnpublishedFrameOwnerV1) {
        if !owner.matches_exact() || self.allocations.len() == self.allocations.capacity() {
            page_table_mutation_fail_stop();
        }
        self.allocations.push(owner);
    }

    fn reclaim_reverse_infallible(mut self, frame_allocator: &mut SimpleFrameAllocator<'_>) {
        self.terminal = true;
        let allocations = core::mem::take(&mut self.allocations);
        let return_tokens = core::mem::take(&mut self.return_tokens);
        frame_allocator.reclaim_unpublished_frames_reverse_infallible(allocations, return_tokens);
    }
}

impl Drop for UnpublishedFrameCustodyV1 {
    fn drop(&mut self) {
        if !self.terminal && !self.allocations.is_empty() {
            page_table_mutation_fail_stop();
        }
    }
}

struct BootInfoSealCustodyV1 {
    receipt: crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
    bootinfo_uva: u64,
    page_count: u32,
    content_len: usize,
    content_digest: abi::proof::Digest256,
    mapping_receipt_digest: abi::proof::Digest256,
    shootdown_sequence: u64,
    physical_pages: Vec<u64>,
    physical_memory_offset: VirtAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PublishedBootInfoSealQueryV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    bootinfo_uva: u64,
    page_count: u32,
    content_len: usize,
    content_digest: abi::proof::Digest256,
    mapping_receipt_digest: abi::proof::Digest256,
    shootdown_sequence: u64,
}

impl PublishedBootInfoSealQueryV1 {
    #[allow(
        dead_code,
        reason = "Phase 5 cohort publication consumes the exact published-seal query"
    )]
    pub(crate) const fn new(
        full_pid: u32,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
        content_len: usize,
        content_digest: abi::proof::Digest256,
        mapping_receipt_digest: abi::proof::Digest256,
        shootdown_sequence: u64,
    ) -> Self {
        Self {
            full_pid,
            root,
            root_generation,
            bootinfo_uva,
            page_count,
            content_len,
            content_digest,
            mapping_receipt_digest,
            shootdown_sequence,
        }
    }
}

impl BootInfoSealCustodyV1 {
    fn matches_query_exact(&self, query: PublishedBootInfoSealQueryV1) -> bool {
        self.bootinfo_uva == crate::arch::x86_64::usermode::BOOTINFO_UVA
            && self.bootinfo_uva == query.bootinfo_uva
            && self.page_count == query.page_count
            && self.content_len == query.content_len
            && self.physical_pages.len() == query.page_count as usize
            && self.receipt.matches_exact(
                query.full_pid,
                query.root,
                query.root_generation,
                query.bootinfo_uva,
                query.page_count,
                query.content_digest,
                query.mapping_receipt_digest,
                query.shootdown_sequence,
            )
            && self.content_digest == query.content_digest
            && self.mapping_receipt_digest == query.mapping_receipt_digest
            && self.shootdown_sequence == query.shootdown_sequence
    }

    fn revalidate_current_exact(
        &self,
        authority: &impl X86UnpublishedBootInfoPrevalidationAuthorityV1,
        query: PublishedBootInfoSealQueryV1,
    ) -> bool {
        let Some(byte_len) = u64::from(query.page_count).checked_mul(Size4KiB::SIZE) else {
            return false;
        };
        if !self.matches_query_exact(query)
            || !authority.permits_bootinfo_range_exact(query.root, self.bootinfo_uva, byte_len)
        {
            return false;
        }
        let root = PhysAddr::new(query.root);
        for (page_index, expected_physical) in self.physical_pages.iter().copied().enumerate() {
            let Some(va_raw) = self
                .bootinfo_uva
                .checked_add(page_index as u64 * Size4KiB::SIZE)
            else {
                return false;
            };
            let va = VirtAddr::new(va_raw);
            let Some(flags) = get_pte_flags_at(root, va, self.physical_memory_offset) else {
                return false;
            };
            let Some(physical) = translate_addr_at(root, va, self.physical_memory_offset) else {
                return false;
            };
            if physical.as_u64() != expected_physical
                || !flags.contains(
                    PageTableFlags::PRESENT
                        | PageTableFlags::USER_ACCESSIBLE
                        | PageTableFlags::NO_EXECUTE,
                )
                || flags.contains(PageTableFlags::WRITABLE | PageTableFlags::HUGE_PAGE)
            {
                return false;
            }
        }
        unpublished_bootinfo_content_digest_with_authority_v1(
            query.root,
            authority,
            self.bootinfo_uva,
            self.content_len,
            self.physical_memory_offset,
        )
        .is_ok_and(|digest| digest == self.content_digest)
    }
}

/// Kernel-retained allocation custody after root publication. The Proc/root
/// identity may become observable, but no raw root scalar can replace these
/// generation-bound frame owners.
struct PublishedPageTableRootCustodyV1 {
    pid: u32,
    root: u64,
    root_generation: u64,
    endpoint_journal_pid: u32,
    endpoint_journal_count: u16,
    frames: UnpublishedFrameCustodyV1,
    bootinfo_seal: BootInfoSealCustodyV1,
}

impl PublishedPageTableRootCustodyV1 {
    fn live_custody_is_exact(&self) -> bool {
        let seal = &self.bootinfo_seal;
        self.pid != 0
            && self.root != 0
            && self.root_generation != 0
            && ((self.endpoint_journal_count == 0 && self.endpoint_journal_pid == 0)
                || (self.endpoint_journal_count != 0 && self.endpoint_journal_pid == self.pid))
            && self.frames.owns_root_exact(self.root)
            && self.frames.owns_bootinfo_pages_exact(&seal.physical_pages)
            && seal.bootinfo_uva == crate::arch::x86_64::usermode::BOOTINFO_UVA
            && seal.receipt.matches_exact(
                self.pid,
                self.root,
                self.root_generation,
                seal.bootinfo_uva,
                seal.page_count,
                seal.content_digest,
                seal.mapping_receipt_digest,
                seal.shootdown_sequence,
            )
    }
}

enum PublishedPageTableRootCustodySlotV1 {
    Reserved {
        pid: u32,
        root: u64,
        root_generation: u64,
    },
    Owned(PublishedPageTableRootCustodyV1),
}

fn published_page_table_root_custody_conflicts_v1(
    slots: &[PublishedPageTableRootCustodySlotV1],
    pid: u32,
    root: u64,
) -> bool {
    slots.iter().any(|slot| match slot {
        PublishedPageTableRootCustodySlotV1::Reserved {
            pid: reserved_pid,
            root: reserved_root,
            ..
        } => *reserved_pid == pid || *reserved_root == root,
        PublishedPageTableRootCustodySlotV1::Owned(custody) => {
            custody.pid == pid || custody.root == root
        }
    })
}

fn published_page_table_root_custody_index_exact_v1(
    slots: &[PublishedPageTableRootCustodySlotV1],
    pid: u32,
    root: u64,
    root_generation: u64,
) -> Option<usize> {
    let mut match_index = None;
    for (index, slot) in slots.iter().enumerate() {
        let PublishedPageTableRootCustodySlotV1::Owned(custody) = slot else {
            continue;
        };
        if custody.pid == pid
            && custody.root == root
            && custody.root_generation == root_generation
            && match_index.replace(index).is_some()
        {
            page_table_mutation_fail_stop();
        }
    }
    match_index
}

#[must_use = "unpublished root custody must be published or reclaimed through its custody API"]
pub struct UnpublishedPageTableRootV1 {
    frames: UnpublishedFrameCustodyV1,
    claim: Arc<UnpublishedPageTableRootClaimV1>,
}

impl UnpublishedPageTableRootV1 {
    pub(crate) fn root(&self) -> u64 {
        self.claim.root
    }

    pub(crate) fn root_generation(&self) -> u64 {
        self.claim.root_generation
    }

    pub(crate) fn frame(&self) -> PhysFrame<Size4KiB> {
        self.frames.root_frame()
    }

    /// Pre-reserve allocation and return-credit storage before an
    /// `OffsetPageTable`/`map_to` construction attempt. Every frame issued by
    /// the adapter is immediately moved into this root's custody.
    pub(crate) fn tracking_frame_allocator_v1<'owner, 'allocator, 'memory>(
        &'owner mut self,
        frame_allocator: &'allocator mut SimpleFrameAllocator<'memory>,
        class: UnpublishedFrameClassV1,
        max_allocations: usize,
    ) -> Result<
        UnpublishedTrackingFrameAllocatorV1<'owner, 'allocator, 'memory>,
        AllocatorProvenanceError,
    > {
        if class != UnpublishedFrameClassV1::ChildTranslationTable {
            return Err(AllocatorProvenanceError::DomainMismatch);
        }
        self.frames
            .reserve_additional(max_allocations)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        frame_allocator.reserve_unpublished_return_credits_v1(max_allocations)?;
        Ok(UnpublishedTrackingFrameAllocatorV1 {
            frame_allocator,
            custody: &mut self.frames,
            class,
            remaining: max_allocations,
        })
    }

    /// Issue one data frame while retaining its allocation owner in this
    /// unpublished generation. The returned `PhysFrame` is observation-only:
    /// `SimpleFrameAllocator::free_frame` rejects it while this custody is live.
    pub(crate) fn allocate_construction_data_frame_v1(
        &mut self,
        frame_allocator: &mut SimpleFrameAllocator<'_>,
        class: UnpublishedFrameClassV1,
    ) -> Result<PhysFrame<Size4KiB>, AllocatorProvenanceError> {
        if !matches!(
            class,
            UnpublishedFrameClassV1::BootInfoData | UnpublishedFrameClassV1::UserData
        ) {
            return Err(AllocatorProvenanceError::DomainMismatch);
        }
        self.frames
            .reserve_additional(1)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        let owner = frame_allocator.allocate_unpublished_frame_v1(class)?;
        let frame = owner.frame();
        self.frames.push_infallible(owner);
        Ok(frame)
    }

    /// Allocate one mapped data frame under this generation and use a distinct
    /// child-table-only adapter for `Mapper::map_to`. A copied `PhysFrame`
    /// never carries either return authority or a page-table allocation role.
    pub(crate) unsafe fn map_construction_data_page_v1(
        &mut self,
        frame_allocator: &mut SimpleFrameAllocator<'_>,
        class: UnpublishedFrameClassV1,
        authority: &PageTableMutationAuthorityV1,
        mapper_root: u64,
        page: Page<Size4KiB>,
        flags: PageTableFlags,
        mapper: &mut impl Mapper<Size4KiB>,
    ) -> Result<(PhysFrame<Size4KiB>, TlbShootdownReceiptV1), MapToError<Size4KiB>> {
        let frame = self
            .allocate_construction_data_frame_v1(frame_allocator, class)
            .map_err(|_| MapToError::FrameAllocationFailed)?;
        let mut child_table_allocator = self
            .tracking_frame_allocator_v1(
                frame_allocator,
                UnpublishedFrameClassV1::ChildTranslationTable,
                3,
            )
            .map_err(|_| MapToError::FrameAllocationFailed)?;
        let receipt = unsafe {
            map_page(
                authority,
                mapper_root,
                page,
                frame,
                flags,
                mapper,
                &mut child_table_allocator,
            )
        }?;
        Ok((frame, receipt))
    }

    /// Start a bounded contiguous-data allocation attempt. The returned batch
    /// retains the exact move-only owners until the caller either commits them
    /// into this root or reclaims the failed attempt in reverse order.
    pub(crate) fn allocate_contiguous_construction_data_batch_v1(
        &mut self,
        frame_allocator: &mut SimpleFrameAllocator<'_>,
        class: UnpublishedFrameClassV1,
        frame_count: usize,
    ) -> Result<UnpublishedConstructionDataBatchV1, AllocatorProvenanceError> {
        if frame_count == 0
            || !matches!(
                class,
                UnpublishedFrameClassV1::BootInfoData | UnpublishedFrameClassV1::UserData
            )
        {
            return Err(AllocatorProvenanceError::DomainMismatch);
        }
        self.frames
            .reserve_additional(frame_count)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        frame_allocator.reserve_unpublished_return_credits_v1(frame_count)?;

        let mut allocations = Vec::new();
        allocations
            .try_reserve_exact(frame_count)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        let mut return_tokens = Vec::new();
        return_tokens
            .try_reserve_exact(frame_count)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        let mut physical_frames = Vec::new();
        physical_frames
            .try_reserve_exact(frame_count)
            .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;

        for _ in 0..frame_count {
            let owner = match frame_allocator.allocate_unpublished_frame_reserved_v1(class) {
                Ok(owner) => owner,
                Err(error) => {
                    frame_allocator
                        .reclaim_unpublished_frames_reverse_infallible(allocations, return_tokens);
                    return Err(error);
                }
            };
            let frame = owner.frame();
            if physical_frames
                .last()
                .is_some_and(|previous: &PhysFrame<Size4KiB>| {
                    frame.start_address().as_u64()
                        != previous.start_address().as_u64() + Size4KiB::SIZE
                })
            {
                allocations.push(owner);
                frame_allocator
                    .reclaim_unpublished_frames_reverse_infallible(allocations, return_tokens);
                return Err(AllocatorProvenanceError::InvalidRange);
            }
            physical_frames.push(frame);
            allocations.push(owner);
        }

        Ok(UnpublishedConstructionDataBatchV1 {
            root: self.root(),
            root_generation: self.root_generation(),
            allocations,
            return_tokens,
            physical_frames,
            terminal: false,
        })
    }

    pub(crate) fn commit_construction_data_batch_v1(
        &mut self,
        mut batch: UnpublishedConstructionDataBatchV1,
    ) -> Result<(), UnpublishedConstructionDataBatchV1> {
        if batch.root != self.root()
            || batch.root_generation != self.root_generation()
            || batch.allocations.is_empty()
            || batch.allocations.len() != batch.physical_frames.len()
            || batch
                .allocations
                .iter()
                .zip(&batch.physical_frames)
                .any(|(owner, frame)| owner.frame() != *frame || !owner.matches_exact())
        {
            return Err(batch);
        }
        for owner in core::mem::take(&mut batch.allocations) {
            self.frames.push_infallible(owner);
        }
        batch.terminal = true;
        Ok(())
    }

    pub(crate) fn commit_construction_data_batch_infallible_v1(
        &mut self,
        batch: UnpublishedConstructionDataBatchV1,
    ) {
        if self.commit_construction_data_batch_v1(batch).is_err() {
            page_table_mutation_fail_stop();
        }
    }

    /// Release the unpublished identity before returning the physical frame.
    /// A live mutation authority holds another claim reference, so reclaim is
    /// rejected until every writer has left the unpublished root.
    pub(crate) fn reclaim(
        self,
        frame_allocator: &mut SimpleFrameAllocator<'_>,
    ) -> Result<(), Self> {
        if Arc::strong_count(&self.claim) != 1
            || UNPUBLISHED_PAGE_TABLE_ROOTS
                .lock()
                .get(self.claim.slot)
                .copied()
                .is_none_or(|claim| {
                    !claim.matches_exact(self.root(), self.root_generation())
                        || claim.endpoint_journal_pid != 0
                        || claim.endpoint_journal_count != 0
                })
        {
            return Err(self);
        }
        let Self { frames, claim } = self;
        drop(claim);
        frames.reclaim_reverse_infallible(frame_allocator);
        Ok(())
    }
}

/// One non-decomposable writer lane for the two unpublished roots that receive
/// one protected endpoint. The MappingLease batch owner and the x86 global
/// writer mutex are each acquired exactly once; copied root scalars never
/// become mutation authority.
#[must_use = "both unpublished BootInfo roots must remain under one exact pair mutation owner"]
#[allow(
    dead_code,
    reason = "Phase 5 keeps the exact N=2 compositor caller-zero until the Phase 6 lifecycle origin"
)]
pub(crate) struct X86ProtectedEndpointBootInfoPairMutationAuthorityV1 {
    _lease: crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    _writer: MutexGuard<'static, ()>,
    claims: [Arc<UnpublishedPageTableRootClaimV1>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    roots: [u64; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

#[allow(
    dead_code,
    reason = "Phase 5 keeps the exact N=2 compositor caller-zero until the Phase 6 lifecycle origin"
)]
impl X86ProtectedEndpointBootInfoPairMutationAuthorityV1 {
    fn acquire_exact(
        tokens: [&UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ) -> Result<Self, crate::memory::mapping_lease::MappingLeaseKernelError> {
        use crate::memory::mapping_lease::MappingLeaseKernelError;

        let roots = [tokens[0].root(), tokens[1].root()];
        if roots[0] == roots[1]
            || tokens[0].root_generation() == 0
            || tokens[1].root_generation() == 0
            || tokens[0].claim.slot == tokens[1].claim.slot
            || !tokens[0].claim.registered.load(Ordering::Acquire)
            || !tokens[1].claim.registered.load(Ordering::Acquire)
            || (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).any(|index| {
                identities[index].root() != roots[index]
                    || identities[index].root_generation() != tokens[index].root_generation()
            })
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let lease =
            crate::memory::mapping_lease::acquire_deferred_mutation_batch_guard_for_roots_exact_v1(
                roots,
            )?;
        let writer = PAGE_TABLE_MUTATION_LOCK.lock();
        let authority = Self {
            _lease: lease,
            _writer: writer,
            claims: [Arc::clone(&tokens[0].claim), Arc::clone(&tokens[1].claim)],
            roots,
            identities,
            _not_send_sync: core::marker::PhantomData,
        };
        if !authority.revalidate_exact(tokens, identities) {
            return Err(MappingLeaseKernelError::Busy);
        }
        Ok(authority)
    }

    fn revalidate_exact(
        &self,
        tokens: [&UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        expected_identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ) -> bool {
        if expected_identities != self.identities || !self._lease.revalidate_exact(self.roots) {
            return false;
        }
        let registry = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
        (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).all(|index| {
            let token = tokens[index];
            let claim = &self.claims[index];
            let identity = self.identities[index];
            token.root() == self.roots[index]
                && token.root_generation() == claim.root_generation
                && Arc::ptr_eq(&token.claim, claim)
                && claim.root == self.roots[index]
                && claim.registered.load(Ordering::Acquire)
                && registry.get(claim.slot).copied().is_some_and(|resident| {
                    resident.matches_exact(claim.root, claim.root_generation)
                        && resident.endpoint_journal_pid == identity.full_pid()
                        && resident.endpoint_journal_count != 0
                })
        })
    }

    fn permits_range_exact(&self, root: u64, start: u64, len: u64) -> bool {
        self.roots.contains(&root)
            && self._lease.revalidate_exact(self.roots)
            && self._lease.permits_virtual_mutation(root, start, len)
    }

    fn shootdown_page_exact(&self, root: u64, vaddr: VirtAddr) -> TlbShootdownReceiptV1 {
        if !self.roots.contains(&root) || !self._lease.revalidate_exact(self.roots) {
            page_table_mutation_fail_stop();
        }
        let (sequence, target_cpu_bitmap) = shootdown_page(root, vaddr, false);
        TlbShootdownReceiptV1 {
            root,
            first_sequence: sequence,
            last_sequence: sequence,
            target_cpu_bitmap,
            page_count: 1,
        }
    }
}

#[must_use = "a construction-data batch must commit to its exact root or reclaim its exact owners"]
pub(crate) struct UnpublishedConstructionDataBatchV1 {
    root: u64,
    root_generation: u64,
    allocations: Vec<UnpublishedFrameOwnerV1>,
    return_tokens: Vec<AllocatorReturnTokenV1<X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1>>,
    physical_frames: Vec<PhysFrame<Size4KiB>>,
    terminal: bool,
}

impl UnpublishedConstructionDataBatchV1 {
    pub(crate) fn physical_frames(&self) -> &[PhysFrame<Size4KiB>] {
        &self.physical_frames
    }

    pub(crate) fn reclaim(mut self, frame_allocator: &mut SimpleFrameAllocator<'_>) {
        let allocations = core::mem::take(&mut self.allocations);
        let return_tokens = core::mem::take(&mut self.return_tokens);
        self.terminal = true;
        frame_allocator.reclaim_unpublished_frames_reverse_infallible(allocations, return_tokens);
    }

    /// Move endpoint data allocations out of address-space custody.
    ///
    /// The two endpoint roots may map these frames, but neither root owns their
    /// return authority. The returned allocation owner is later nested inside
    /// `ProtectedEndpointExtentOwnerV1`, whose Drop order releases mapping
    /// journals, then RES group custody, then this exact allocator owner.
    #[allow(
        dead_code,
        reason = "Phase 5 stages x86 endpoint extent allocation custody before the atomic Phase 6 construction origin"
    )]
    pub(crate) fn into_protected_endpoint_extent_owner_v1(
        mut self,
        expected_root: u64,
        expected_root_generation: u64,
    ) -> Result<ProtectedEndpointExtentAllocationOwnerV1, Self> {
        let Some(first) = self.physical_frames.first().copied() else {
            return Err(self);
        };
        let Some(base_pfn) = u32::try_from(first.start_address().as_u64() >> 12).ok() else {
            return Err(self);
        };
        let Some(page_count) = u32::try_from(self.physical_frames.len()).ok() else {
            return Err(self);
        };
        if self.root != expected_root
            || self.root_generation != expected_root_generation
            || expected_root == 0
            || expected_root_generation == 0
            || page_count == 0
            || self.allocations.len() != self.physical_frames.len()
            || self.return_tokens.capacity() < self.allocations.len()
            || self
                .allocations
                .iter()
                .zip(&self.physical_frames)
                .enumerate()
                .any(|(index, (owner, frame))| {
                    owner.class != UnpublishedFrameClassV1::UserData
                        || !owner.matches_exact()
                        || owner.frame() != *frame
                        || frame.start_address().as_u64()
                            != first.start_address().as_u64() + index as u64 * Size4KiB::SIZE
                })
        {
            return Err(self);
        }
        let owner = ProtectedEndpointExtentAllocationOwnerV1 {
            allocation_root: self.root,
            allocation_root_generation: self.root_generation,
            base_pfn,
            page_count,
            allocations: core::mem::take(&mut self.allocations),
            return_tokens: core::mem::take(&mut self.return_tokens),
            physical_frames: core::mem::take(&mut self.physical_frames),
            initialized_region_role: 0,
            initialized_endpoint_generation: 0,
            terminal: false,
        };
        self.terminal = true;
        if !owner.resident_exact_v1() {
            core::mem::forget(owner);
            page_table_mutation_fail_stop();
        }
        Ok(owner)
    }
}

impl Drop for UnpublishedConstructionDataBatchV1 {
    fn drop(&mut self) {
        if !self.terminal && !self.allocations.is_empty() {
            page_table_mutation_fail_stop();
        }
    }
}

/// Exact allocation/return custody for one protected-endpoint contiguous
/// extent. Descriptor mappings are intentionally absent from this owner.
#[must_use = "protected endpoint extent allocation custody must remain resident until endpoint teardown"]
pub(crate) struct ProtectedEndpointExtentAllocationOwnerV1 {
    allocation_root: u64,
    allocation_root_generation: u64,
    base_pfn: u32,
    page_count: u32,
    allocations: Vec<UnpublishedFrameOwnerV1>,
    return_tokens: Vec<AllocatorReturnTokenV1<X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1>>,
    physical_frames: Vec<PhysFrame<Size4KiB>>,
    initialized_region_role: u16,
    initialized_endpoint_generation: u64,
    terminal: bool,
}

impl ProtectedEndpointExtentAllocationOwnerV1 {
    fn resident_exact_v1(&self) -> bool {
        if self.terminal
            || self.allocation_root == 0
            || self.allocation_root_generation == 0
            || self.page_count == 0
            || self.allocations.len() != self.page_count as usize
            || self.physical_frames.len() != self.allocations.len()
            || self.return_tokens.capacity() < self.allocations.len()
        {
            return false;
        }
        self.allocations
            .iter()
            .zip(&self.physical_frames)
            .enumerate()
            .all(|(index, (owner, frame))| {
                owner.class == UnpublishedFrameClassV1::UserData
                    && owner.matches_exact()
                    && owner.frame() == *frame
                    && frame.start_address().as_u64() >> 12
                        == u64::from(self.base_pfn) + index as u64
            })
    }
}

impl crate::protected_endpoint::ProtectedEndpointContiguousAllocationCustodyV1
    for ProtectedEndpointExtentAllocationOwnerV1
{
    fn base_pfn(&self) -> u32 {
        self.base_pfn
    }

    fn page_count(&self) -> u32 {
        self.page_count
    }

    fn resident_exact(&self) -> bool {
        self.resident_exact_v1()
    }

    fn initialize_lifecycle_service_admission_region_exact(
        &mut self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool {
        if !self.resident_exact_v1()
            || self.initialized_region_role != 0
            || self.initialized_endpoint_generation != 0
        {
            return false;
        }
        let Some(region_bytes) = usize::try_from(self.page_count)
            .ok()
            .and_then(|pages| pages.checked_mul(Size4KiB::SIZE as usize))
        else {
            return false;
        };
        let Some(boot_info) = crate::BOOT_INFO.get() else {
            return false;
        };
        let physical_memory_offset = VirtAddr::new(boot_info.physical_memory_offset);
        let physical = u64::from(self.base_pfn) << 12;
        let initialized = unsafe {
            crate::protected_endpoint::initialize_lifecycle_service_admission_region_exact_v1(
                phys_to_virt(physical_memory_offset, physical).as_mut_ptr::<u8>(),
                region_bytes,
                region_role,
                endpoint_generation,
            )
        };
        if initialized {
            self.initialized_region_role = region_role;
            self.initialized_endpoint_generation = endpoint_generation;
        }
        initialized
    }

    fn lifecycle_service_admission_region_initialized_exact(
        &self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool {
        self.resident_exact_v1()
            && self.initialized_region_role == region_role
            && self.initialized_endpoint_generation == endpoint_generation
    }
}

impl Drop for ProtectedEndpointExtentAllocationOwnerV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        if !self.resident_exact_v1() {
            self.terminal = true;
            page_table_mutation_fail_stop();
        }
        let allocations = core::mem::take(&mut self.allocations);
        let return_tokens = core::mem::take(&mut self.return_tokens);
        self.physical_frames.clear();
        self.terminal = true;
        let mut allocator = crate::FRAME_ALLOCATOR.lock();
        allocator
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_fail_stop())
            .reclaim_unpublished_frames_reverse_infallible(allocations, return_tokens);
    }
}

/// `FrameAllocator` adapter for unpublished address-space construction.
///
/// The caller supplies a bounded allocation budget before the first mapper
/// mutation. Partial allocation failure leaves all successfully issued frames
/// in the unpublished root owner; consuming `reclaim` makes the externally
/// observable mutation set zero and returns the exact owners in reverse order.
pub(crate) struct UnpublishedTrackingFrameAllocatorV1<'owner, 'allocator, 'memory> {
    frame_allocator: &'allocator mut SimpleFrameAllocator<'memory>,
    custody: &'owner mut UnpublishedFrameCustodyV1,
    class: UnpublishedFrameClassV1,
    remaining: usize,
}

unsafe impl FrameAllocator<Size4KiB> for UnpublishedTrackingFrameAllocatorV1<'_, '_, '_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        if self.remaining == 0 {
            return None;
        }
        let owner = self
            .frame_allocator
            .allocate_unpublished_frame_reserved_v1(self.class)
            .ok()?;
        let frame = owner.frame();
        self.custody.push_infallible(owner);
        self.remaining -= 1;
        Some(frame)
    }
}

#[must_use = "a sealed unpublished root must be published or reclaimed as one owner"]
pub(crate) struct BootInfoSealedUnpublishedPageTableRootV1 {
    root: UnpublishedPageTableRootV1,
    bootinfo_seal: BootInfoSealCustodyV1,
}

fn post_seal_mutation_range_is_disjoint_from_bootinfo_v1(
    bootinfo_uva: u64,
    bootinfo_page_count: u32,
    mutation_start: u64,
    mutation_len: u64,
) -> bool {
    let Some(bootinfo_len) = u64::from(bootinfo_page_count).checked_mul(Size4KiB::SIZE) else {
        return false;
    };
    let Some(bootinfo_end) = bootinfo_uva.checked_add(bootinfo_len) else {
        return false;
    };
    let Some(mutation_end) = mutation_start.checked_add(mutation_len) else {
        return false;
    };
    bootinfo_uva != 0
        && bootinfo_len != 0
        && mutation_start != 0
        && mutation_len != 0
        && (mutation_end <= bootinfo_uva || bootinfo_end <= mutation_start)
}

fn live_published_bootinfo_seal_range_exact_v1(
    pid: u32,
    root: u64,
    root_generation: u64,
) -> Option<(u64, u32)> {
    let slots = PUBLISHED_PAGE_TABLE_ROOT_CUSTODIES_V1.lock();
    let index =
        published_page_table_root_custody_index_exact_v1(&slots, pid, root, root_generation)?;
    let PublishedPageTableRootCustodySlotV1::Owned(custody) = &slots[index] else {
        page_table_mutation_fail_stop();
    };
    let seal = &custody.bootinfo_seal;
    custody
        .live_custody_is_exact()
        .then_some((seal.bootinfo_uva, seal.page_count))
}

fn live_published_bootinfo_mutation_ranges_are_disjoint_v1(
    pid: u32,
    root: u64,
    root_generation: u64,
    ranges: &[(u64, u64)],
) -> bool {
    let Some((bootinfo_uva, bootinfo_page_count)) =
        live_published_bootinfo_seal_range_exact_v1(pid, root, root_generation)
    else {
        return false;
    };
    !ranges.is_empty()
        && ranges.iter().all(|(start, len)| {
            post_seal_mutation_range_is_disjoint_from_bootinfo_v1(
                bootinfo_uva,
                bootinfo_page_count,
                *start,
                *len,
            )
        })
}

impl BootInfoSealedUnpublishedPageTableRootV1 {
    pub(crate) fn root(&self) -> u64 {
        self.root.root()
    }

    pub(crate) fn root_generation(&self) -> u64 {
        self.root.root_generation()
    }

    pub(crate) fn bootinfo_admission_digest_v1(&self) -> [u8; 32] {
        *self.bootinfo_seal.mapping_receipt_digest.as_bytes()
    }

    pub(crate) fn matches_seal_identity_exact(
        &self,
        full_pid: u32,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
    ) -> bool {
        let query = PublishedBootInfoSealQueryV1::new(
            full_pid,
            self.root(),
            root_generation,
            bootinfo_uva,
            page_count,
            self.bootinfo_seal.content_len,
            self.bootinfo_seal.content_digest,
            self.bootinfo_seal.mapping_receipt_digest,
            self.bootinfo_seal.shootdown_sequence,
        );
        self.root_generation() == root_generation
            && self
                .root
                .frames
                .owns_bootinfo_pages_exact(&self.bootinfo_seal.physical_pages)
            && self.bootinfo_seal.matches_query_exact(query)
    }

    fn revalidate_seal_current_exact(
        &self,
        authority: &impl X86UnpublishedBootInfoPrevalidationAuthorityV1,
        full_pid: u32,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
    ) -> bool {
        let query = PublishedBootInfoSealQueryV1::new(
            full_pid,
            self.root(),
            root_generation,
            bootinfo_uva,
            page_count,
            self.bootinfo_seal.content_len,
            self.bootinfo_seal.content_digest,
            self.bootinfo_seal.mapping_receipt_digest,
            self.bootinfo_seal.shootdown_sequence,
        );
        self.root_generation() == root_generation
            && self
                .bootinfo_seal
                .revalidate_current_exact(authority, query)
    }

    pub(crate) fn reclaim(
        self,
        frame_allocator: &mut SimpleFrameAllocator<'_>,
    ) -> Result<(), Self> {
        let Self {
            root,
            bootinfo_seal,
        } = self;
        root.reclaim(frame_allocator).map_err(|root| Self {
            root,
            bootinfo_seal,
        })
    }
}

impl crate::proc::bootinfo_seal::BootInfoSealBindingSourceV1
    for BootInfoSealedUnpublishedPageTableRootV1
{
    fn retained_bootinfo_seal_parts_exact(
        &self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
    ) -> Option<(
        crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
        usize,
        [u8; 32],
    )> {
        let admission_digest = self.bootinfo_admission_digest_v1();
        (admission_digest != [0; 32]
            && root == self.root()
            && root_generation == self.root_generation()
            && self.matches_seal_identity_exact(
                full_pid,
                root_generation,
                crate::arch::x86_64::usermode::BOOTINFO_UVA,
                self.bootinfo_seal.page_count,
            ))
        .then_some((
            self.bootinfo_seal.receipt,
            self.bootinfo_seal.content_len,
            admission_digest,
        ))
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for BootInfoSealedUnpublishedPageTableRootV1
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        crate::proc::bootinfo_seal::bootinfo_seal_binding_from_retained_source_exact_v1(
            self,
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
        )
        .map(|binding| binding.bootinfo_seal_digest())
    }
}

enum PageTableRootCustodyV1 {
    Live(LivePageTableRootIdentityPinV1),
    Kernel,
    Unpublished(Arc<UnpublishedPageTableRootClaimV1>),
    #[allow(
        dead_code,
        reason = "Phase 5 stages unpublished endpoint journal custody before the atomic Phase 6 construction origin"
    )]
    UnpublishedEndpointJournal {
        full_pid: u32,
        root_generation: u64,
    },
}

impl PageTableRootCustodyV1 {
    fn revalidate(&self, root: u64) -> bool {
        match self {
            Self::Live(pin) => pin.revalidate(),
            Self::Kernel => root != 0 && crate::KERNEL_CR3_PHYS.load(Ordering::Acquire) == root,
            Self::Unpublished(claim) => {
                claim.root == root
                    && UNPUBLISHED_PAGE_TABLE_ROOTS
                        .lock()
                        .get(claim.slot)
                        .copied()
                        .is_some_and(|registered| {
                            registered.matches_exact(root, claim.root_generation)
                                && registered.endpoint_journal_pid == 0
                                && registered.endpoint_journal_count == 0
                        })
            }
            Self::UnpublishedEndpointJournal {
                full_pid,
                root_generation,
            } => {
                UNPUBLISHED_PAGE_TABLE_ROOTS
                    .lock()
                    .iter()
                    .copied()
                    .filter(|registered| {
                        registered.matches_exact(root, *root_generation)
                            && registered.endpoint_journal_pid == *full_pid
                            && registered.endpoint_journal_count != 0
                    })
                    .count()
                    == 1
            }
        }
    }
}

impl PageTableMutationAuthorityV1 {
    pub(crate) const fn root(&self) -> u64 {
        self.root
    }

    pub(crate) fn permits_range(&self, start: u64, len: u64) -> bool {
        use crate::memory::mapping_lease::MappingMutationAuthority;
        let sealed_bootinfo_is_disjoint = match &self.custody {
            PageTableRootCustodyV1::Live(pin) => {
                live_published_bootinfo_mutation_ranges_are_disjoint_v1(
                    pin.pid(),
                    self.root,
                    pin.root_incarnation(),
                    &[(start, len)],
                )
            }
            _ => true,
        };
        self.custody.revalidate(self.root)
            && sealed_bootinfo_is_disjoint
            && self._lease.permits_virtual_mutation(self.root, start, len)
    }

    pub(crate) fn permits_physical_reclaim(&self, physical_start: u64, byte_len: u64) -> bool {
        use crate::memory::mapping_lease::MappingMutationAuthority;
        self._lease
            .permits_physical_reclaim(physical_start, byte_len)
    }

    pub(crate) fn shootdown_page(&self, vaddr: VirtAddr) -> TlbShootdownReceiptV1 {
        let shared_kernel_mapping = matches!(&self.custody, PageTableRootCustodyV1::Kernel);
        let (sequence, target_cpu_bitmap) = shootdown_page(self.root, vaddr, shared_kernel_mapping);
        TlbShootdownReceiptV1 {
            root: self.root,
            first_sequence: sequence,
            last_sequence: sequence,
            target_cpu_bitmap,
            page_count: 1,
        }
    }
}

fn next_live_page_table_root_incarnation() -> Option<u64> {
    NEXT_LIVE_PAGE_TABLE_ROOT_INCARNATION
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current.checked_add(1)
        })
        .ok()
}

fn live_page_table_root_exists(root: u64) -> bool {
    root != 0
        && (0..crate::proc::MAX_ENVS).any(|index| {
            LIVE_PAGE_TABLE_ROOT_IDENTITIES
                .observe(index)
                .is_some_and(|(_, live_root, _)| live_root == root)
        })
}

pub(crate) fn allocate_unpublished_page_table_root_v1(
    frame_allocator: &mut SimpleFrameAllocator<'_>,
) -> Option<UnpublishedPageTableRootV1> {
    let mut root_frames = UnpublishedFrameCustodyV1::try_empty(1).ok()?;
    let root_owner = frame_allocator
        .allocate_unpublished_frame_v1(UnpublishedFrameClassV1::RootTranslationTable)
        .ok()?;
    root_frames.push_infallible(root_owner);
    let root = root_frames.root_frame().start_address().as_u64();
    if root == 0
        || root == crate::KERNEL_CR3_PHYS.load(Ordering::Acquire)
        || live_page_table_root_exists(root)
    {
        root_frames.reclaim_reverse_infallible(frame_allocator);
        return None;
    }
    let mut claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    if claims.iter().any(|claim| claim.root == root) {
        drop(claims);
        root_frames.reclaim_reverse_infallible(frame_allocator);
        return None;
    }
    let Some(slot) = claims.iter().position(|candidate| candidate.root == 0) else {
        drop(claims);
        root_frames.reclaim_reverse_infallible(frame_allocator);
        return None;
    };
    let Some(root_generation) = next_live_page_table_root_incarnation() else {
        drop(claims);
        root_frames.reclaim_reverse_infallible(frame_allocator);
        return None;
    };
    claims[slot] = UnpublishedPageTableRootRegistryEntryV1 {
        root,
        root_generation,
        endpoint_journal_pid: 0,
        endpoint_journal_count: 0,
    };
    drop(claims);
    Some(UnpublishedPageTableRootV1 {
        frames: root_frames,
        claim: Arc::new(UnpublishedPageTableRootClaimV1 {
            root,
            root_generation,
            slot,
            registered: AtomicBool::new(true),
        }),
    })
}

fn reserve_published_page_table_root_custody_slot_v1(
    pid: u32,
    root: u64,
    root_generation: u64,
) -> Result<
    (
        MutexGuard<'static, Vec<PublishedPageTableRootCustodySlotV1>>,
        usize,
    ),
    (),
> {
    if pid == 0 || root == 0 || root_generation == 0 {
        return Err(());
    }
    let mut slots = PUBLISHED_PAGE_TABLE_ROOT_CUSTODIES_V1.lock();
    if published_page_table_root_custody_conflicts_v1(&slots, pid, root) {
        return Err(());
    }
    slots.try_reserve_exact(1).map_err(|_| ())?;
    let slot_index = slots.len();
    slots.push(PublishedPageTableRootCustodySlotV1::Reserved {
        pid,
        root,
        root_generation,
    });
    Ok((slots, slot_index))
}

/// Non-decomposable reservation for two exact unpublished root publications.
///
/// The scalar publication owner deliberately retains both global guards. Two
/// scalar preparations therefore cannot be composed without recursively
/// acquiring those guards. This pair owner acquires each global guard once,
/// claims two distinct mirror writers, and keeps the two tail slots stable
/// until a later exact-N compositor either materializes both or rolls both
/// back.
#[must_use = "both root publications must materialize together or roll back in reverse"]
#[allow(
    dead_code,
    reason = "the exact N=2 compositor will consume this caller-zero primitive"
)]
pub(crate) struct PreparedUnpublishedPageTableRootPublicationPairV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    writers: [Option<LivePageTableRootWriterV1>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    custody_slots: Option<MutexGuard<'static, Vec<PublishedPageTableRootCustodySlotV1>>>,
    custody_slot_base: usize,
    unpublished_claims: Option<
        MutexGuard<'static, [UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS]>,
    >,
    unpublished_claim_slots: [usize; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    retained_claims:
        [Option<Arc<UnpublishedPageTableRootClaimV1>>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    armed: bool,
}

fn rollback_unpublished_page_table_root_publication_pair_prefix_infallible_v1(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    writers: &mut [Option<LivePageTableRootWriterV1>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    published_writer_count: usize,
    custody_slots: &mut Vec<PublishedPageTableRootCustodySlotV1>,
    custody_slot_base: usize,
) {
    if published_writer_count > X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1
        || custody_slots.len()
            != custody_slot_base
                .checked_add(X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1)
                .unwrap_or_else(|| page_table_mutation_fail_stop())
    {
        page_table_mutation_fail_stop();
    }
    for index in (0..published_writer_count).rev() {
        let writer = writers[index]
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.clear_claimed(writer, identities[index].full_pid()) {
            page_table_mutation_fail_stop();
        }
    }
    for writer in writers.iter_mut().rev() {
        drop(writer.take());
    }
    for index in x86_page_table_publication_pair_reverse_ordinals_v1() {
        let slot = custody_slots
            .pop()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if !matches!(
            slot,
            PublishedPageTableRootCustodySlotV1::Reserved {
                pid,
                root,
                root_generation,
            } if pid == identities[index].full_pid()
                && root == identities[index].root()
                && root_generation == identities[index].root_generation()
        ) {
            core::mem::forget(slot);
            page_table_mutation_fail_stop();
        }
    }
    if custody_slots.len() != custody_slot_base {
        page_table_mutation_fail_stop();
    }
}

impl Drop for PreparedUnpublishedPageTableRootPublicationPairV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut custody_slots = self
            .custody_slots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        rollback_unpublished_page_table_root_publication_pair_prefix_infallible_v1(
            self.identities,
            &mut self.writers,
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1,
            &mut custody_slots,
            self.custody_slot_base,
        );
        for claim in self.retained_claims.iter_mut().rev() {
            drop(
                claim
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop()),
            );
        }
        drop(
            self.unpublished_claims
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.armed = false;
    }
}

/// Non-decomposable hidden custody for two published roots.
///
/// Both live mirrors and both `Owned` custody cells exist before the selector
/// CAS, while the retained registry guards keep the pair reversible without
/// reacquiring publication state. A CAS loss restores ordinal 1 before
/// ordinal 0; a CAS win only releases these local guards after both exact
/// admissions are visible.
#[must_use = "the hidden pair must become jointly visible or roll back ordinal 1 then 0"]
#[allow(
    dead_code,
    reason = "the Phase 5 exact N=2 compositor consumes this before its Phase 6 production origin"
)]
pub(crate) struct HiddenPublishedPageTableRootCustodyPairV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    custody_slots: Option<MutexGuard<'static, Vec<PublishedPageTableRootCustodySlotV1>>>,
    custody_slot_base: usize,
    unpublished_claims: Option<
        MutexGuard<'static, [UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS]>,
    >,
    unpublished_claim_slots: [usize; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    claims:
        [Option<Arc<UnpublishedPageTableRootClaimV1>>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    armed: bool,
}

#[allow(
    dead_code,
    reason = "the Phase 5 exact N=2 compositor consumes this before its Phase 6 production origin"
)]
impl HiddenPublishedPageTableRootCustodyPairV1 {
    fn guarded_custody_is_exact(&self) -> bool {
        self.armed
            && self.custody_slots.as_ref().is_some_and(|slots| {
                slots.len()
                    == self
                        .custody_slot_base
                        .checked_add(X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1)
                        .unwrap_or_else(|| page_table_mutation_fail_stop())
                    && (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).all(|index| {
                        let identity = self.identities[index];
                        slots
                            .get(self.custody_slot_base + index)
                            .is_some_and(|slot| {
                                matches!(
                                    slot,
                                    PublishedPageTableRootCustodySlotV1::Owned(custody)
                                        if custody.pid == identity.full_pid()
                                            && custody.root == identity.root()
                                            && custody.root_generation
                                                == identity.root_generation()
                                            && custody.live_custody_is_exact()
                                            && custody.endpoint_journal_pid
                                                == identity.full_pid()
                                            && custody.endpoint_journal_count != 0
                                )
                            })
                    })
            })
            && self.unpublished_claims.as_ref().is_some_and(|claims| {
                (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).all(|index| {
                    claims[self.unpublished_claim_slots[index]]
                        == UnpublishedPageTableRootRegistryEntryV1::EMPTY
                })
            })
            && (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).all(|index| {
                let identity = self.identities[index];
                self.claims[index].as_ref().is_some_and(|claim| {
                    claim.root == identity.root()
                        && claim.root_generation == identity.root_generation()
                        && claim.slot == self.unpublished_claim_slots[index]
                        && !claim.registered.load(Ordering::Acquire)
                        && Arc::strong_count(claim) == 1
                })
            })
    }

    fn revalidate_hidden_exact(&self) -> bool {
        self.guarded_custody_is_exact() && self.identities.iter().all(|identity| {
            !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                identity.full_pid(),
                identity.root(),
            )
        })
    }

    pub(crate) fn rollback_to_unpublished_infallible(
        mut self,
    ) -> [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] {
        if !self.revalidate_hidden_exact() {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }

        let mut writers: [Option<LivePageTableRootWriterV1>;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] = [None, None];
        for index in x86_page_table_publication_pair_reverse_ordinals_v1() {
            let identity = self.identities[index];
            let Some(writer) = LIVE_PAGE_TABLE_ROOT_IDENTITIES.claim_write_exact(
                crate::proc::pid_index(identity.full_pid()),
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
            ) else {
                for writer in writers.iter_mut().rev() {
                    drop(writer.take());
                }
                core::mem::forget(self);
                page_table_mutation_fail_stop();
            };
            writers[index] = Some(writer);
        }

        let mut custody_slots = self
            .custody_slots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let mut unpublished_claims = self
            .unpublished_claims
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let mut restored: [Option<BootInfoSealedUnpublishedPageTableRootV1>;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] = [None, None];

        for index in x86_page_table_publication_pair_reverse_ordinals_v1() {
            let identity = self.identities[index];
            let writer = writers[index]
                .as_mut()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.clear_claimed(writer, identity.full_pid()) {
                core::mem::forget(custody_slots);
                core::mem::forget(unpublished_claims);
                core::mem::forget(self);
                page_table_mutation_fail_stop();
            }
            let slot = custody_slots
                .pop()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            let PublishedPageTableRootCustodySlotV1::Owned(custody) = slot else {
                core::mem::forget(slot);
                core::mem::forget(custody_slots);
                core::mem::forget(unpublished_claims);
                core::mem::forget(self);
                page_table_mutation_fail_stop();
            };
            if custody.pid != identity.full_pid()
                || custody.root != identity.root()
                || custody.root_generation != identity.root_generation()
                || !custody.live_custody_is_exact()
                || custody.endpoint_journal_pid != identity.full_pid()
                || custody.endpoint_journal_count == 0
            {
                core::mem::forget(custody);
                core::mem::forget(custody_slots);
                core::mem::forget(unpublished_claims);
                core::mem::forget(self);
                page_table_mutation_fail_stop();
            }
            let claim_slot = self.unpublished_claim_slots[index];
            if unpublished_claims[claim_slot] != UnpublishedPageTableRootRegistryEntryV1::EMPTY {
                core::mem::forget(custody);
                core::mem::forget(custody_slots);
                core::mem::forget(unpublished_claims);
                core::mem::forget(self);
                page_table_mutation_fail_stop();
            }
            unpublished_claims[claim_slot] = UnpublishedPageTableRootRegistryEntryV1 {
                root: identity.root(),
                root_generation: identity.root_generation(),
                endpoint_journal_pid: custody.endpoint_journal_pid,
                endpoint_journal_count: custody.endpoint_journal_count,
            };
            let claim = self.claims[index]
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            claim.registered.store(true, Ordering::Release);
            restored[index] = Some(BootInfoSealedUnpublishedPageTableRootV1 {
                root: UnpublishedPageTableRootV1 {
                    frames: custody.frames,
                    claim,
                },
                bootinfo_seal: custody.bootinfo_seal,
            });
        }
        if custody_slots.len() != self.custody_slot_base {
            core::mem::forget(custody_slots);
            core::mem::forget(unpublished_claims);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        for writer in writers.iter_mut().rev() {
            drop(writer.take());
        }
        drop(unpublished_claims);
        drop(custody_slots);
        self.armed = false;
        let [Some(first), Some(second)] = restored else {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        };
        [first, second]
    }

    /// Post-selector-CAS local handoff only. It cannot publish either selector
    /// and releases no guard until both common admissions match exactly.
    pub(crate) fn enter_visible_retained_ownership_infallible(mut self) {
        let admissions_exact = self.identities.iter().all(|identity| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    identity.full_pid(),
                    identity.root(),
                )
                .is_some_and(|admission| admission.identity() == *identity)
        });
        if !admissions_exact || !self.guarded_custody_is_exact() {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        for claim in self.claims.iter_mut().rev() {
            drop(
                claim
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop()),
            );
        }
        drop(
            self.unpublished_claims
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.custody_slots
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.armed = false;
    }
}

impl Drop for HiddenPublishedPageTableRootCustodyPairV1 {
    fn drop(&mut self) {
        if self.armed {
            page_table_mutation_fail_stop();
        }
    }
}

#[must_use = "prepared root publication must materialize after cohort CAS or roll back exactly"]
pub(crate) struct PreparedUnpublishedPageTableRootPublicationV1 {
    pid: u32,
    root: u64,
    root_generation: u64,
    writer: Option<LivePageTableRootWriterV1>,
    custody_slots: Option<MutexGuard<'static, Vec<PublishedPageTableRootCustodySlotV1>>>,
    custody_slot: usize,
    unpublished_claims: Option<
        MutexGuard<'static, [UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS]>,
    >,
    unpublished_claim_slot: usize,
    armed: bool,
}

impl PreparedUnpublishedPageTableRootPublicationV1 {
    pub(crate) fn revalidate_exact(&self, pid: u32, root: u64, root_generation: u64) -> bool {
        self.armed
            && self.pid == pid
            && self.root == root
            && self.root_generation == root_generation
            && self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.is_bound_exact(pid, root, root_generation))
            && self
                .custody_slots
                .as_ref()
                .and_then(|slots| slots.get(self.custody_slot))
                .is_some_and(|slot| {
                    matches!(
                        slot,
                        PublishedPageTableRootCustodySlotV1::Reserved {
                            pid: reserved_pid,
                            root: reserved_root,
                            root_generation: reserved_generation,
                        } if *reserved_pid == pid
                            && *reserved_root == root
                            && *reserved_generation == root_generation
                    )
                })
            && self
                .unpublished_claims
                .as_ref()
                .and_then(|claims| claims.get(self.unpublished_claim_slot))
                .copied()
                .is_some_and(|claim| claim.matches_exact(root, root_generation))
    }
}

impl Drop for PreparedUnpublishedPageTableRootPublicationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut writer = self
            .writer
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.clear_claimed(&mut writer, self.pid) {
            page_table_mutation_fail_stop();
        }
        let mut slots = self
            .custody_slots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if slots.get(self.custody_slot).is_none_or(|slot| {
            !matches!(
                slot,
                PublishedPageTableRootCustodySlotV1::Reserved {
                    pid,
                    root,
                    root_generation,
                } if *pid == self.pid
                    && *root == self.root
                    && *root_generation == self.root_generation
            )
        }) {
            page_table_mutation_fail_stop();
        }
        slots.remove(self.custody_slot);
        drop(
            self.unpublished_claims
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.armed = false;
    }
}

/// Move-only owner for a root whose live mirror and frame custody are fully
/// installed while the common execution-generation selector still hides it.
/// It retains every reservation guard required to reverse a known selector-CAS
/// loss without reacquiring publication custody.
#[must_use = "hidden root custody must enter visible retention or restore the unpublished root"]
pub(crate) struct HiddenPublishedPageTableRootCustodyV1 {
    pid: u32,
    root: u64,
    root_generation: u64,
    custody_slots: Option<MutexGuard<'static, Vec<PublishedPageTableRootCustodySlotV1>>>,
    custody_slot: usize,
    unpublished_claims: Option<
        MutexGuard<'static, [UnpublishedPageTableRootRegistryEntryV1; crate::proc::MAX_ENVS]>,
    >,
    unpublished_claim_slot: usize,
    claim: Option<Arc<UnpublishedPageTableRootClaimV1>>,
    armed: bool,
}

impl HiddenPublishedPageTableRootCustodyV1 {
    pub(crate) const fn root(&self) -> u64 {
        self.root
    }

    pub(crate) const fn root_generation(&self) -> u64 {
        self.root_generation
    }

    fn revalidate_hidden_exact(&self) -> bool {
        self.armed
            && self
                .custody_slots
                .as_ref()
                .and_then(|slots| slots.get(self.custody_slot))
                .is_some_and(|slot| {
                    matches!(
                        slot,
                        PublishedPageTableRootCustodySlotV1::Owned(custody)
                            if custody.pid == self.pid
                                && custody.root == self.root
                                && custody.root_generation == self.root_generation
                                && custody.live_custody_is_exact()
                                && ((custody.endpoint_journal_count == 0
                                        && custody.endpoint_journal_pid == 0)
                                    || (custody.endpoint_journal_count != 0
                                        && custody.endpoint_journal_pid == self.pid))
                    )
                })
            && self
                .unpublished_claims
                .as_ref()
                .and_then(|claims| claims.get(self.unpublished_claim_slot))
                .copied()
                == Some(UnpublishedPageTableRootRegistryEntryV1::EMPTY)
            && self.claim.as_ref().is_some_and(|claim| {
                claim.root == self.root
                    && claim.root_generation == self.root_generation
                    && claim.slot == self.unpublished_claim_slot
                    && !claim.registered.load(Ordering::Acquire)
                    && Arc::strong_count(claim) == 1
            })
            && !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.pid, self.root,
            )
    }

    pub(crate) fn rollback_to_unpublished_infallible(
        mut self,
    ) -> BootInfoSealedUnpublishedPageTableRootV1 {
        if !self.revalidate_hidden_exact() {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        let mut custody_slots = self
            .custody_slots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let slot = custody_slots.remove(self.custody_slot);
        let PublishedPageTableRootCustodySlotV1::Owned(custody) = slot else {
            core::mem::forget(slot);
            core::mem::forget(custody_slots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        };
        if custody.pid != self.pid
            || custody.root != self.root
            || custody.root_generation != self.root_generation
            || !custody.live_custody_is_exact()
            || (custody.endpoint_journal_count == 0) != (custody.endpoint_journal_pid == 0)
            || (custody.endpoint_journal_count != 0 && custody.endpoint_journal_pid != self.pid)
        {
            core::mem::forget(custody);
            core::mem::forget(custody_slots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        let Some(mut writer) = LIVE_PAGE_TABLE_ROOT_IDENTITIES.claim_write_exact(
            crate::proc::pid_index(self.pid),
            self.pid,
            self.root,
            self.root_generation,
        ) else {
            core::mem::forget(custody);
            core::mem::forget(custody_slots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        };
        if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.clear_claimed(&mut writer, self.pid) {
            core::mem::forget(writer);
            core::mem::forget(custody);
            core::mem::forget(custody_slots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        drop(writer);
        let mut unpublished_claims = self
            .unpublished_claims
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if unpublished_claims[self.unpublished_claim_slot]
            != UnpublishedPageTableRootRegistryEntryV1::EMPTY
        {
            core::mem::forget(custody);
            core::mem::forget(custody_slots);
            core::mem::forget(unpublished_claims);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        unpublished_claims[self.unpublished_claim_slot] = UnpublishedPageTableRootRegistryEntryV1 {
            root: self.root,
            root_generation: self.root_generation,
            endpoint_journal_pid: custody.endpoint_journal_pid,
            endpoint_journal_count: custody.endpoint_journal_count,
        };
        let claim = self
            .claim
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        claim.registered.store(true, Ordering::Release);
        drop(unpublished_claims);
        drop(custody_slots);
        self.armed = false;
        BootInfoSealedUnpublishedPageTableRootV1 {
            root: UnpublishedPageTableRootV1 {
                frames: custody.frames,
                claim,
            },
            bootinfo_seal: custody.bootinfo_seal,
        }
    }

    /// Post-selector-CAS ownership handoff only. All live mirror and frame
    /// custody writes were completed before the selector became current.
    pub(crate) fn enter_visible_retained_ownership_infallible(mut self) {
        let admission = crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_root(self.pid, self.root)
            .map(|admission| admission.identity());
        if !self.armed
            || admission.is_none_or(|identity| {
                identity.full_pid() != self.pid
                    || identity.root() != self.root
                    || identity.root_generation() != self.root_generation
            })
            || self
                .custody_slots
                .as_ref()
                .and_then(|slots| slots.get(self.custody_slot))
                .is_none_or(|slot| {
                    !matches!(
                        slot,
                        PublishedPageTableRootCustodySlotV1::Owned(custody)
                            if custody.pid == self.pid
                                && custody.root == self.root
                                && custody.root_generation == self.root_generation
                                && custody.live_custody_is_exact()
                                && ((custody.endpoint_journal_count == 0
                                        && custody.endpoint_journal_pid == 0)
                                    || (custody.endpoint_journal_count != 0
                                        && custody.endpoint_journal_pid == self.pid))
                    )
                })
        {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        drop(
            self.claim
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.unpublished_claims
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.custody_slots
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.armed = false;
    }
}

impl Drop for HiddenPublishedPageTableRootCustodyV1 {
    fn drop(&mut self) {
        if self.armed {
            page_table_mutation_fail_stop();
        }
    }
}

pub(crate) fn prepare_unpublished_page_table_root_publication_v1(
    pid: u32,
    token: &BootInfoSealedUnpublishedPageTableRootV1,
) -> Option<PreparedUnpublishedPageTableRootPublicationV1> {
    let index = crate::proc::pid_index(pid);
    let root = token.root();
    let Ok(authority) = acquire_unpublished_page_table_mutation_authority_v1(&token.root) else {
        return None;
    };
    let seal_is_current = token.revalidate_seal_current_exact(
        &authority,
        pid,
        token.root_generation(),
        token.bootinfo_seal.bootinfo_uva,
        token.bootinfo_seal.page_count,
    );
    drop(authority);
    if pid == 0
        || index >= crate::proc::MAX_ENVS
        || !seal_is_current
        || !token
            .root
            .frames
            .owns_bootinfo_pages_exact(&token.bootinfo_seal.physical_pages)
        || Arc::strong_count(&token.root.claim) != 1
        || live_page_table_root_exists(root)
    {
        return None;
    }
    let incarnation = token.root_generation();
    let unpublished_claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    if unpublished_claims
        .get(token.root.claim.slot)
        .copied()
        .is_none_or(|claim| !claim.matches_exact(root, incarnation))
    {
        return None;
    }
    let unpublished_claim_slot = token.root.claim.slot;
    let (mut custody_slots, custody_slot) =
        reserve_published_page_table_root_custody_slot_v1(pid, root, incarnation).ok()?;
    let Some(writer) = LIVE_PAGE_TABLE_ROOT_IDENTITIES.claim_write_empty(index) else {
        custody_slots.remove(custody_slot);
        return None;
    };
    if incarnation == 0 {
        drop(writer);
        custody_slots.remove(custody_slot);
        return None;
    }
    let mut writer = writer;
    if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.publish_claimed(&mut writer, pid, root, incarnation) {
        custody_slots.remove(custody_slot);
        return None;
    }
    Some(PreparedUnpublishedPageTableRootPublicationV1 {
        pid,
        root,
        root_generation: incarnation,
        writer: Some(writer),
        custody_slots: Some(custody_slots),
        custody_slot,
        unpublished_claims: Some(unpublished_claims),
        unpublished_claim_slot,
        armed: true,
    })
}

/// Reserve both unpublished-root publications under one acquisition of each
/// global registry guard.
///
/// This is intentionally not implemented as two scalar calls: every scalar
/// owner retains the same guards, so the second call would self-deadlock.
/// Both reserved custody cells are appended while capacity is pre-reserved and
/// the guard remains held; their indices therefore remain the exact tail pair
/// until the pair owner materializes or rolls back in descending ordinal order.
#[allow(
    dead_code,
    reason = "the exact N=2 compositor will consume this caller-zero primitive"
)]
pub(crate) fn prepare_unpublished_page_table_root_publication_pair_exact_v1(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    tokens: [&BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
) -> Option<PreparedUnpublishedPageTableRootPublicationPairV1> {
    if identities[0].full_pid() == identities[1].full_pid()
        || identities[0].root() == identities[1].root()
        || crate::proc::pid_index(identities[0].full_pid())
            == crate::proc::pid_index(identities[1].full_pid())
    {
        return None;
    }
    for index in 0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1 {
        let identity = identities[index];
        let token = tokens[index];
        let pid = identity.full_pid();
        let pid_index = crate::proc::pid_index(pid);
        let identity_is_canonical =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
            ) == Some(identity);
        if !identity_is_canonical
            || pid_index >= crate::proc::MAX_ENVS
            || identity.root() != token.root()
            || identity.root_generation() != token.root_generation()
            || !token
                .root
                .frames
                .owns_bootinfo_pages_exact(&token.bootinfo_seal.physical_pages)
            || Arc::strong_count(&token.root.claim) != 1
            || live_page_table_root_exists(identity.root())
        {
            return None;
        }
    }

    let Ok(authority) = X86ProtectedEndpointBootInfoPairMutationAuthorityV1::acquire_exact(
        [&tokens[0].root, &tokens[1].root],
        identities,
    ) else {
        return None;
    };

    // Lock order is MappingLease batch -> global page-table writer ->
    // unpublished claims -> published custody. The same unpublished guard
    // freezes endpoint-journal residence through both current-seal checks.
    let unpublished_claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    let unpublished_claim_slots: [usize; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] =
        core::array::from_fn(|index| tokens[index].root.claim.slot);
    if unpublished_claim_slots[0] == unpublished_claim_slots[1]
        || (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).any(|index| {
            unpublished_claims
                .get(unpublished_claim_slots[index])
                .copied()
                .is_none_or(|resident| {
                    !resident.matches_exact(
                        identities[index].root(),
                        identities[index].root_generation(),
                    ) || !Arc::ptr_eq(&tokens[index].root.claim, &authority.claims[index])
                        || !tokens[index].root.claim.registered.load(Ordering::Acquire)
                        || Arc::strong_count(&tokens[index].root.claim) != 2
                        || resident.endpoint_journal_pid != identities[index].full_pid()
                        || resident.endpoint_journal_count == 0
                })
        })
    {
        return None;
    }
    for index in 0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1 {
        let identity = identities[index];
        let token = tokens[index];
        if !token.revalidate_seal_current_exact(
            &authority,
            identity.full_pid(),
            identity.root_generation(),
            token.bootinfo_seal.bootinfo_uva,
            token.bootinfo_seal.page_count,
        ) {
            return None;
        }
    }

    let mut custody_slots = PUBLISHED_PAGE_TABLE_ROOT_CUSTODIES_V1.lock();
    if identities.iter().any(|identity| {
        published_page_table_root_custody_conflicts_v1(
            &custody_slots,
            identity.full_pid(),
            identity.root(),
        )
    }) {
        return None;
    }
    custody_slots
        .try_reserve_exact(X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1)
        .ok()?;
    let custody_slot_base = custody_slots.len();
    for identity in identities {
        custody_slots.push(PublishedPageTableRootCustodySlotV1::Reserved {
            pid: identity.full_pid(),
            root: identity.root(),
            root_generation: identity.root_generation(),
        });
    }

    let mut writers: [Option<LivePageTableRootWriterV1>; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] =
        [None, None];
    for index in 0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1 {
        let Some(writer) = LIVE_PAGE_TABLE_ROOT_IDENTITIES
            .claim_write_empty(crate::proc::pid_index(identities[index].full_pid()))
        else {
            rollback_unpublished_page_table_root_publication_pair_prefix_infallible_v1(
                identities,
                &mut writers,
                0,
                &mut custody_slots,
                custody_slot_base,
            );
            return None;
        };
        writers[index] = Some(writer);
    }

    let mut published_writer_count = 0usize;
    for index in 0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1 {
        let identity = identities[index];
        let writer = writers[index]
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if !LIVE_PAGE_TABLE_ROOT_IDENTITIES.publish_claimed(
            writer,
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
        ) {
            rollback_unpublished_page_table_root_publication_pair_prefix_infallible_v1(
                identities,
                &mut writers,
                published_writer_count,
                &mut custody_slots,
                custody_slot_base,
            );
            return None;
        }
        published_writer_count += 1;
    }

    let publication = PreparedUnpublishedPageTableRootPublicationPairV1 {
        identities,
        writers,
        custody_slots: Some(custody_slots),
        custody_slot_base,
        unpublished_claims: Some(unpublished_claims),
        unpublished_claim_slots,
        retained_claims: [
            Some(Arc::clone(&authority.claims[0])),
            Some(Arc::clone(&authority.claims[1])),
        ],
        armed: true,
    };
    drop(authority);
    Some(publication)
}

/// Convert the exact reserved pair into hidden published custody without
/// allowing either root to escape independently.
///
/// The shared pure preflight runs before its commit closure can execute
/// ordinal 0. Consequently a corrupt second participant, swapped identity, or
/// extra claim owner produces zero registry/custody mutations. The returned
/// owner must roll back before the protected-endpoint binding is rolled back;
/// after a selector win it must release its local guards before that binding
/// enters `ActiveRetained`.
#[allow(
    dead_code,
    reason = "the Phase 5 exact N=2 compositor consumes this before its Phase 6 production origin"
)]
pub(crate) fn materialize_unpublished_page_table_root_pair_hidden_before_selector_cas_infallible_v1(
    mut publication: PreparedUnpublishedPageTableRootPublicationPairV1,
    tokens: [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
) -> HiddenPublishedPageTableRootCustodyPairV1 {
    let custody_tail_exact = publication.custody_slots.as_ref().is_some_and(|slots| {
        slots.len()
            == publication
                .custody_slot_base
                .checked_add(X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1)
                .unwrap_or_else(|| page_table_mutation_fail_stop())
    });
    let preflight_entries: [X86PageTablePublicationPairPreflightEntryV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] = core::array::from_fn(|index| {
        let identity = publication.identities[index];
        let token = &tokens[index];
        let resident = publication
            .unpublished_claims
            .as_ref()
            .and_then(|claims| claims.get(publication.unpublished_claim_slots[index]))
            .copied()
            .unwrap_or(UnpublishedPageTableRootRegistryEntryV1::EMPTY);
        let retained_claim = publication.retained_claims[index].as_ref();
        let custody_reserved_exact = publication
            .custody_slots
            .as_ref()
            .and_then(|slots| slots.get(publication.custody_slot_base + index))
            .is_some_and(|slot| {
                matches!(
                    slot,
                    PublishedPageTableRootCustodySlotV1::Reserved {
                        pid,
                        root,
                        root_generation,
                    } if *pid == identity.full_pid()
                        && *root == identity.root()
                        && *root_generation == identity.root_generation()
                )
            });
        X86PageTablePublicationPairPreflightEntryV1 {
            identity_canonical:
                crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                    identity.cap_table_owner_generation(),
                ) == Some(identity),
            full_pid: identity.full_pid(),
            pid_slot: crate::proc::pid_index(identity.full_pid()),
            root: identity.root(),
            root_generation: identity.root_generation(),
            token_root: token.root(),
            token_root_generation: token.root_generation(),
            claim_slot: token.root.claim.slot,
            reserved_claim_slot: publication.unpublished_claim_slots[index],
            claim_ptr_exact: retained_claim
                .is_some_and(|claim| Arc::ptr_eq(&token.root.claim, claim)),
            claim_registered: token.root.claim.registered.load(Ordering::Acquire),
            claim_strong_count: Arc::strong_count(&token.root.claim),
            token_custody_exact: token
                .root
                .frames
                .owns_bootinfo_pages_exact(&token.bootinfo_seal.physical_pages),
            resident_root: resident.root,
            resident_root_generation: resident.root_generation,
            resident_endpoint_pid: resident.endpoint_journal_pid,
            resident_endpoint_count: resident.endpoint_journal_count,
            writer_bound_exact: publication.writers[index].as_ref().is_some_and(|writer| {
                writer.is_bound_exact(
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                )
            }),
            custody_reserved_exact,
        }
    });

    let mut token_slots = tokens.map(Some);
    let mut claims: [Option<Arc<UnpublishedPageTableRootClaimV1>>;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] = [None, None];
    let committed = for_each_x86_page_table_publication_pair_ordinal_after_preflight_v1(
        preflight_entries,
        custody_tail_exact,
        |index| {
            let identity = publication.identities[index];
            let token = token_slots[index]
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            token.root.claim.registered.store(false, Ordering::Release);
            publication
                .unpublished_claims
                .as_mut()
                .unwrap_or_else(|| page_table_mutation_fail_stop())
                [publication.unpublished_claim_slots[index]] =
                UnpublishedPageTableRootRegistryEntryV1::EMPTY;
            let BootInfoSealedUnpublishedPageTableRootV1 {
                root: unpublished_root,
                bootinfo_seal,
            } = token;
            let UnpublishedPageTableRootV1 { frames, claim } = unpublished_root;
            let resident = preflight_entries[index];
            publication
                .custody_slots
                .as_mut()
                .unwrap_or_else(|| page_table_mutation_fail_stop())
                [publication.custody_slot_base + index] =
                PublishedPageTableRootCustodySlotV1::Owned(PublishedPageTableRootCustodyV1 {
                    pid: identity.full_pid(),
                    root: identity.root(),
                    root_generation: identity.root_generation(),
                    endpoint_journal_pid: resident.resident_endpoint_pid,
                    endpoint_journal_count: resident.resident_endpoint_count,
                    frames,
                    bootinfo_seal,
                });
            claims[index] = Some(claim);
        },
    );
    if !committed {
        core::mem::forget(token_slots);
        core::mem::forget(publication);
        page_table_mutation_fail_stop();
    }

    publication.armed = false;
    for writer in publication.writers.iter_mut().rev() {
        drop(
            writer
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
    }
    for retained_claim in publication.retained_claims.iter_mut().rev() {
        drop(
            retained_claim
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
    }
    if claims.iter().any(|claim| {
        claim
            .as_ref()
            .is_none_or(|claim| Arc::strong_count(claim) != 1)
    }) {
        core::mem::forget(publication);
        core::mem::forget(claims);
        page_table_mutation_fail_stop();
    }
    HiddenPublishedPageTableRootCustodyPairV1 {
        identities: publication.identities,
        custody_slots: publication.custody_slots.take(),
        custody_slot_base: publication.custody_slot_base,
        unpublished_claims: publication.unpublished_claims.take(),
        unpublished_claim_slots: publication.unpublished_claim_slots,
        claims,
        armed: true,
    }
}

pub(crate) fn materialize_unpublished_page_table_root_hidden_before_selector_cas_infallible_v1(
    mut publication: PreparedUnpublishedPageTableRootPublicationV1,
    token: BootInfoSealedUnpublishedPageTableRootV1,
) -> HiddenPublishedPageTableRootCustodyV1 {
    let pid = publication.pid;
    let root = publication.root;
    let incarnation = publication.root_generation;
    if token.root() != root
        || token.root_generation() != incarnation
        || !publication.revalidate_exact(pid, root, incarnation)
        || Arc::strong_count(&token.root.claim) != 1
    {
        core::mem::forget(publication);
        core::mem::forget(token);
        page_table_mutation_fail_stop();
    }
    let writer = publication
        .writer
        .take()
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    if !writer.is_bound_exact(pid, root, incarnation) {
        core::mem::forget(publication);
        core::mem::forget(token);
        page_table_mutation_fail_stop();
    }
    publication.armed = false;
    let mut unpublished_claims = publication
        .unpublished_claims
        .take()
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    let Some(unpublished_claim) = unpublished_claims
        .get(publication.unpublished_claim_slot)
        .copied()
        .filter(|claim| claim.matches_exact(root, incarnation))
    else {
        core::mem::forget(unpublished_claims);
        core::mem::forget(publication);
        core::mem::forget(token);
        page_table_mutation_fail_stop();
    };
    if (unpublished_claim.endpoint_journal_count == 0)
        != (unpublished_claim.endpoint_journal_pid == 0)
        || (unpublished_claim.endpoint_journal_count != 0
            && unpublished_claim.endpoint_journal_pid != pid)
    {
        core::mem::forget(unpublished_claims);
        core::mem::forget(publication);
        core::mem::forget(token);
        page_table_mutation_fail_stop();
    }
    token.root.claim.registered.store(false, Ordering::Release);
    unpublished_claims[publication.unpublished_claim_slot] =
        UnpublishedPageTableRootRegistryEntryV1::EMPTY;
    let BootInfoSealedUnpublishedPageTableRootV1 {
        root: unpublished_root,
        bootinfo_seal,
    } = token;
    let UnpublishedPageTableRootV1 { frames, claim } = unpublished_root;
    let custody = PublishedPageTableRootCustodyV1 {
        pid,
        root,
        root_generation: incarnation,
        endpoint_journal_pid: unpublished_claim.endpoint_journal_pid,
        endpoint_journal_count: unpublished_claim.endpoint_journal_count,
        frames,
        bootinfo_seal,
    };
    let mut custody_slots = publication
        .custody_slots
        .take()
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    if custody_slots
        .get(publication.custody_slot)
        .is_none_or(|slot| {
            !matches!(
                slot,
                PublishedPageTableRootCustodySlotV1::Reserved {
                    pid: reserved_pid,
                    root: reserved_root,
                    root_generation: reserved_generation,
                } if *reserved_pid == pid
                    && *reserved_root == root
                    && *reserved_generation == incarnation
            )
        })
    {
        core::mem::forget(custody);
        core::mem::forget(custody_slots);
        core::mem::forget(publication);
        page_table_mutation_fail_stop();
    }
    custody_slots[publication.custody_slot] = PublishedPageTableRootCustodySlotV1::Owned(custody);
    drop(writer);
    HiddenPublishedPageTableRootCustodyV1 {
        pid,
        root,
        root_generation: incarnation,
        custody_slots: Some(custody_slots),
        custody_slot: publication.custody_slot,
        unpublished_claims: Some(unpublished_claims),
        unpublished_claim_slot: publication.unpublished_claim_slot,
        claim: Some(claim),
        armed: true,
    }
}

pub(crate) fn pin_live_page_table_root_identity_v1(
    pid: u32,
) -> Option<LivePageTableRootIdentityPinV1> {
    let proc_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)?;
    let proc = crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
        proc_identity,
    )?;
    let index = crate::proc::pid_index(pid);
    let (root, incarnation) = LIVE_PAGE_TABLE_ROOT_IDENTITIES.observe_exact(index, pid)?;
    if root != proc_identity.root
        || common_published_execution_generation_identity_v1(pid, root)
            .is_none_or(|identity| identity.root_generation() != incarnation)
        || !crate::proc::execution_address_identity::proc_execution_address_identity_matches(
            pid, root,
        )
    {
        return None;
    }
    let root = LIVE_PAGE_TABLE_ROOT_IDENTITIES.pin_exact(index, pid, root, incarnation)?;
    let pin = LivePageTableRootIdentityPinV1 { root, proc };
    pin.revalidate().then_some(pin)
}

/// Operation-scoped read custody for one exact writable user mapping.
///
/// Acquisition is deliberately ordered as exact Proc/root pin ->
/// MappingLease range guard -> the legacy x86 page-table writer lane. Field
/// order releases those authorities in exact reverse order. Keeping the
/// writer lane for the complete operation prevents a MappingLease-unaware
/// legacy writer from changing a page between permission observation and use.
#[must_use = "exact writable user-mapping custody must cover every observed physical address use"]
pub(crate) struct ExactWritableUserMappingReadCustodyV1 {
    _writer: MutexGuard<'static, ()>,
    _mapping: crate::memory::mapping_lease::AddressSpaceMutationGuard,
    root_pin: LivePageTableRootIdentityPinV1,
    pid: u32,
    root: u64,
    address_space_incarnation: u64,
    root_incarnation: u64,
    address_revision: u64,
    start: u64,
    len: u64,
    physical_memory_offset: VirtAddr,
}

impl ExactWritableUserMappingReadCustodyV1 {
    pub(crate) fn capture(
        pid: u32,
        expected_root: u64,
        expected_address_space_incarnation: Option<u64>,
        expected_root_incarnation: Option<u64>,
        expected_address_revision: Option<u64>,
        start: u64,
        len: usize,
    ) -> Result<Self, ()> {
        let len = u64::try_from(len).map_err(|_| ())?;
        let end = start.checked_add(len).ok_or(())?;
        if pid == 0
            || expected_root == 0
            || len == 0
            || start >= USER_CANONICAL_END_EXCLUSIVE
            || end > USER_CANONICAL_END_EXCLUSIVE
        {
            return Err(());
        }
        let proc_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(())?;
        let (mapping_root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid).ok_or(())?;
        if proc_identity.pid != pid
            || proc_identity.root != expected_root
            || mapping_root != expected_root
            || address_space_incarnation == 0
            || proc_identity.address_revision == 0
            || expected_address_space_incarnation
                .is_some_and(|expected| expected != address_space_incarnation)
            || expected_address_revision
                .is_some_and(|expected| expected != proc_identity.address_revision)
        {
            return Err(());
        }

        let root_pin = pin_live_page_table_root_identity_v1(pid).ok_or(())?;
        let root_incarnation = root_pin.root_incarnation();
        if root_pin.pid() != pid
            || root_pin.root() != expected_root
            || root_incarnation == 0
            || root_pin.address_revision() != proc_identity.address_revision
            || expected_root_incarnation.is_some_and(|expected| expected != root_incarnation)
        {
            return Err(());
        }
        let mapping = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            expected_root,
            &[(start, len)],
        )
        .map_err(|_| ())?;
        let writer = PAGE_TABLE_MUTATION_LOCK.lock();
        let physical_memory_offset =
            VirtAddr::new(crate::BOOT_INFO.get().ok_or(())?.physical_memory_offset);
        let custody = Self {
            _writer: writer,
            _mapping: mapping,
            root_pin,
            pid,
            root: expected_root,
            address_space_incarnation,
            root_incarnation,
            address_revision: proc_identity.address_revision,
            start,
            len,
            physical_memory_offset,
        };
        custody.revalidate().then_some(custody).ok_or(())
    }

    pub(crate) const fn address_space_incarnation(&self) -> u64 {
        self.address_space_incarnation
    }

    pub(crate) const fn root_incarnation(&self) -> u64 {
        self.root_incarnation
    }

    pub(crate) const fn address_revision(&self) -> u64 {
        self.address_revision
    }

    pub(crate) fn matches_exact(
        &self,
        pid: u32,
        root: u64,
        address_space_incarnation: u64,
        root_incarnation: u64,
        address_revision: u64,
        start: u64,
        len: usize,
    ) -> bool {
        u64::try_from(len).ok().is_some_and(|len| {
            self.pid == pid
                && self.root == root
                && self.address_space_incarnation == address_space_incarnation
                && self.root_incarnation == root_incarnation
                && self.address_revision == address_revision
                && self.start == start
                && self.len == len
                && self.revalidate()
        })
    }

    pub(crate) fn observe_writable(&self, uva: u64) -> Option<u64> {
        let offset = uva.checked_sub(self.start)?;
        if offset >= self.len || !self.revalidate() {
            return None;
        }
        let physical = translate_user_addr_at_checked(
            PhysAddr::new(self.root),
            uva,
            self.physical_memory_offset,
            true,
        )?
        .as_u64();
        self.revalidate().then_some(physical)
    }

    fn revalidate(&self) -> bool {
        use crate::memory::mapping_lease::MappingMutationAuthority;

        self.pid != 0
            && self.root != 0
            && self.address_space_incarnation != 0
            && self.root_incarnation != 0
            && self.address_revision != 0
            && self.root_pin.pid() == self.pid
            && self.root_pin.root() == self.root
            && self.root_pin.root_incarnation() == self.root_incarnation
            && self.root_pin.address_revision() == self.address_revision
            && self.root_pin.revalidate()
            && self
                ._mapping
                .permits_virtual_mutation(self.root, self.start, self.len)
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.pid,
            )
            .is_some_and(|identity| {
                identity.pid == self.pid
                    && identity.root == self.root
                    && identity.address_revision == self.address_revision
            })
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.pid)
                == Some((self.root, self.address_space_incarnation))
    }
}

pub(crate) fn acquire_deferred_live_page_table_mutation_authority_v1(
    pid: u32,
) -> Result<PageTableMutationAuthorityV1, crate::memory::mapping_lease::MappingLeaseKernelError> {
    let pin = pin_live_page_table_root_identity_v1(pid)
        .ok_or(crate::memory::mapping_lease::MappingLeaseKernelError::Invalid)?;
    let root = pin.root();
    let lease = crate::memory::mapping_lease::acquire_deferred_mutation_guard_for_root(root)?;
    let writer = PAGE_TABLE_MUTATION_LOCK.lock();
    if !pin.revalidate() {
        return Err(crate::memory::mapping_lease::MappingLeaseKernelError::Busy);
    }
    Ok(PageTableMutationAuthorityV1 {
        _lease: lease,
        _writer: writer,
        custody: PageTableRootCustodyV1::Live(pin),
        root,
    })
}

pub fn acquire_live_page_table_mutation_authority_v1(
    pid: u32,
    ranges: &[(u64, u64)],
) -> Result<PageTableMutationAuthorityV1, crate::memory::mapping_lease::MappingLeaseKernelError> {
    let pin = pin_live_page_table_root_identity_v1(pid)
        .ok_or(crate::memory::mapping_lease::MappingLeaseKernelError::Invalid)?;
    let root = pin.root();
    if !live_published_bootinfo_mutation_ranges_are_disjoint_v1(
        pid,
        root,
        pin.root_incarnation(),
        ranges,
    ) {
        return Err(crate::memory::mapping_lease::MappingLeaseKernelError::Invalid);
    }
    let lease = crate::memory::mapping_lease::acquire_mutation_guard_for_root(root, ranges)?;
    let writer = PAGE_TABLE_MUTATION_LOCK.lock();
    if !pin.revalidate()
        || !live_published_bootinfo_mutation_ranges_are_disjoint_v1(
            pid,
            root,
            pin.root_incarnation(),
            ranges,
        )
    {
        return Err(crate::memory::mapping_lease::MappingLeaseKernelError::Busy);
    }
    Ok(PageTableMutationAuthorityV1 {
        _lease: lease,
        _writer: writer,
        custody: PageTableRootCustodyV1::Live(pin),
        root,
    })
}

pub(crate) fn acquire_kernel_page_table_mutation_authority_v1(
    ranges: &[(u64, u64)],
) -> Result<PageTableMutationAuthorityV1, crate::memory::mapping_lease::MappingLeaseKernelError> {
    let root = crate::KERNEL_CR3_PHYS.load(Ordering::Acquire);
    if root == 0 {
        return Err(crate::memory::mapping_lease::MappingLeaseKernelError::Invalid);
    }
    let lease = crate::memory::mapping_lease::acquire_mutation_guard_for_root(root, ranges)?;
    let writer = PAGE_TABLE_MUTATION_LOCK.lock();
    Ok(PageTableMutationAuthorityV1 {
        _lease: lease,
        _writer: writer,
        custody: PageTableRootCustodyV1::Kernel,
        root,
    })
}

pub(crate) fn acquire_unpublished_page_table_mutation_authority_v1(
    token: &UnpublishedPageTableRootV1,
) -> Result<PageTableMutationAuthorityV1, crate::memory::mapping_lease::MappingLeaseKernelError> {
    use crate::memory::mapping_lease::MappingLeaseKernelError;

    let root = token.root();
    let lease = crate::memory::mapping_lease::acquire_deferred_mutation_guard_for_root(root)?;
    let writer = PAGE_TABLE_MUTATION_LOCK.lock();
    let custody = PageTableRootCustodyV1::Unpublished(Arc::clone(&token.claim));
    let scalar_lane_is_exact = {
        let registry = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
        token.claim.registered.load(Ordering::Acquire)
            && Arc::ptr_eq(
                match &custody {
                    PageTableRootCustodyV1::Unpublished(claim) => claim,
                    _ => return Err(MappingLeaseKernelError::Invalid),
                },
                &token.claim,
            )
            && registry
                .get(token.claim.slot)
                .copied()
                .is_some_and(|resident| {
                    resident.matches_exact(root, token.root_generation())
                        && resident.endpoint_journal_pid == 0
                        && resident.endpoint_journal_count == 0
                })
    };
    if !scalar_lane_is_exact || !custody.revalidate(root) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(PageTableMutationAuthorityV1 {
        _lease: lease,
        _writer: writer,
        custody,
        root,
    })
}

#[allow(
    dead_code,
    reason = "Phase 5 stages unpublished endpoint journal authority before the atomic Phase 6 construction origin"
)]
fn acquire_unpublished_endpoint_mapping_journal_authority_v1(
    full_pid: u32,
    root: u64,
    root_generation: u64,
) -> Result<PageTableMutationAuthorityV1, crate::memory::mapping_lease::MappingLeaseKernelError> {
    let lease = crate::memory::mapping_lease::acquire_deferred_mutation_guard_for_root(root)?;
    let writer = PAGE_TABLE_MUTATION_LOCK.lock();
    let custody = PageTableRootCustodyV1::UnpublishedEndpointJournal {
        full_pid,
        root_generation,
    };
    if !custody.revalidate(root) {
        return Err(crate::memory::mapping_lease::MappingLeaseKernelError::Busy);
    }
    Ok(PageTableMutationAuthorityV1 {
        _lease: lease,
        _writer: writer,
        custody,
        root,
    })
}

pub(crate) fn validate_user_writable_contiguous_span_guarded(
    authority: &PageTableMutationAuthorityV1,
    start: u64,
    len: u64,
    physical_memory_offset: VirtAddr,
) -> Option<PhysAddr> {
    const USER_CANONICAL_END: u64 = 0x0000_8000_0000_0000;
    if start == 0 || len == 0 || start >= USER_CANONICAL_END {
        return None;
    }
    let end = start.checked_add(len)?;
    if end > USER_CANONICAL_END || !authority.permits_range(start, len) {
        return None;
    }
    let root = PhysAddr::new(authority.root());
    let first_va = VirtAddr::try_new(start).ok()?;
    let first_pa = translate_addr_at(root, first_va, physical_memory_offset)?;
    let mut cursor = start;
    while cursor < end {
        let va = VirtAddr::try_new(cursor).ok()?;
        let flags = get_pte_flags_at(root, va, physical_memory_offset)?;
        if !flags.contains(
            PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::WRITABLE,
        ) {
            return None;
        }
        let pa = translate_addr_at(root, va, physical_memory_offset)?;
        if pa.as_u64() != first_pa.as_u64().checked_add(cursor.checked_sub(start)?)? {
            return None;
        }
        let next_page = (cursor & !0xfff).checked_add(Size4KiB::SIZE)?;
        cursor = core::cmp::min(next_page, end);
    }
    Some(first_pa)
}

fn exact_bootinfo_page_count_v1(content_len: usize) -> Option<u32> {
    let content_len = u64::try_from(content_len).ok()?;
    if content_len == 0 || content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64 {
        return None;
    }
    let pages = content_len
        .checked_add(Size4KiB::SIZE - 1)?
        .checked_div(Size4KiB::SIZE)?;
    u32::try_from(pages).ok().filter(|pages| *pages != 0)
}

trait X86UnpublishedBootInfoPrevalidationAuthorityV1 {
    fn permits_bootinfo_range_exact(&self, root: u64, start: u64, len: u64) -> bool;
}

impl X86UnpublishedBootInfoPrevalidationAuthorityV1 for PageTableMutationAuthorityV1 {
    fn permits_bootinfo_range_exact(&self, root: u64, start: u64, len: u64) -> bool {
        matches!(
            &self.custody,
            PageTableRootCustodyV1::Unpublished(claim) if claim.root == root
        ) && self.root() == root
            && self.permits_range(start, len)
    }
}

impl X86UnpublishedBootInfoPrevalidationAuthorityV1
    for X86ProtectedEndpointBootInfoPairMutationAuthorityV1
{
    fn permits_bootinfo_range_exact(&self, root: u64, start: u64, len: u64) -> bool {
        self.permits_range_exact(root, start, len)
    }
}

fn prevalidate_unpublished_bootinfo_snapshot_v1(
    token: &UnpublishedPageTableRootV1,
    authority: &impl X86UnpublishedBootInfoPrevalidationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
) -> Result<
    (abi::proof::Digest256, Vec<u64>, Vec<u8>),
    crate::proc::bootinfo_seal::BootInfoSealRejectV1,
> {
    use crate::proc::bootinfo_seal::BootInfoSealRejectV1;
    use sha2::{Digest, Sha256};

    if content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
        return Err(BootInfoSealRejectV1::StructuralInvalid);
    }
    let page_count =
        exact_bootinfo_page_count_v1(content_len).ok_or(BootInfoSealRejectV1::InvalidRange)?;
    let byte_len = u64::from(page_count)
        .checked_mul(Size4KiB::SIZE)
        .ok_or(BootInfoSealRejectV1::InvalidRange)?;
    let root_raw = token.root();
    if bootinfo_uva == 0
        || bootinfo_uva % Size4KiB::SIZE != 0
        || !authority.permits_bootinfo_range_exact(root_raw, bootinfo_uva, byte_len)
    {
        return Err(BootInfoSealRejectV1::InvalidRange);
    }

    let mut snapshot = Vec::new();
    snapshot
        .try_reserve_exact(content_len)
        .map_err(|_| BootInfoSealRejectV1::MutationFailed)?;
    let mut physical_pages = Vec::new();
    physical_pages
        .try_reserve_exact(page_count as usize)
        .map_err(|_| BootInfoSealRejectV1::MutationFailed)?;

    let root = PhysAddr::new(root_raw);
    for page_index in 0..page_count {
        let page_offset = u64::from(page_index)
            .checked_mul(Size4KiB::SIZE)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let va_raw = bootinfo_uva
            .checked_add(page_offset)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let va = VirtAddr::new(va_raw);
        let flags = get_pte_flags_at(root, va, physical_memory_offset)
            .ok_or(BootInfoSealRejectV1::MappingMismatch)?;
        if !flags.contains(
            PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::WRITABLE,
        ) || flags.contains(PageTableFlags::HUGE_PAGE)
        {
            return Err(BootInfoSealRejectV1::PermissionMismatch);
        }
        let physical = translate_addr_at(root, va, physical_memory_offset)
            .ok_or(BootInfoSealRejectV1::MappingMismatch)?;
        let physical_page = physical.as_u64() & !(Size4KiB::SIZE - 1);
        if physical.as_u64() != physical_page || physical_pages.contains(&physical_page) {
            return Err(BootInfoSealRejectV1::MappingMismatch);
        }
        physical_pages.push(physical_page);
    }
    if physical_pages.len() != page_count as usize
        || !token.frames.owns_bootinfo_pages_exact(&physical_pages)
    {
        return Err(BootInfoSealRejectV1::MappingMismatch);
    }

    for (page_index, physical_page) in physical_pages.iter().copied().enumerate() {
        let page_offset = u64::try_from(page_index)
            .ok()
            .and_then(|index| index.checked_mul(Size4KiB::SIZE))
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let destination_start =
            usize::try_from(page_offset).map_err(|_| BootInfoSealRejectV1::InvalidRange)?;
        if destination_start != snapshot.len() {
            return Err(BootInfoSealRejectV1::InvalidRange);
        }
        let remaining = content_len
            .checked_sub(destination_start)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let chunk_len = core::cmp::min(remaining, Size4KiB::SIZE as usize);
        let destination_end = destination_start
            .checked_add(chunk_len)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        if destination_end > content_len {
            return Err(BootInfoSealRejectV1::InvalidRange);
        }
        let page_kva = phys_to_virt(physical_memory_offset, physical_page);
        let source = unsafe { core::slice::from_raw_parts(page_kva.as_ptr::<u8>(), chunk_len) };
        snapshot.extend_from_slice(source);
    }
    if snapshot.len() != content_len {
        return Err(BootInfoSealRejectV1::InvalidRange);
    }
    abi::bootinfo::validate_bootinfo_blob_structure_v1(&snapshot)
        .map_err(|_| BootInfoSealRejectV1::StructuralInvalid)?;

    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.bootinfo-seal.content.v1\0");
    hasher.update((content_len as u64).to_le_bytes());
    hasher.update(&snapshot);
    Ok((
        abi::proof::Digest256::from_bytes(hasher.finalize().into()),
        physical_pages,
        snapshot,
    ))
}

#[must_use = "prepared BootInfo write must return to the same exact unpublished root"]
#[allow(
    dead_code,
    reason = "T1b exact BootInfo writer is connected by the Phase 6 N=2 compositor, not the current N=1 initial generation"
)]
struct X86PreparedProtectedEndpointBootInfoWriteV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_pages: Vec<u64>,
    physical_memory_offset: VirtAddr,
    rendered: crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
}

fn prepare_unpublished_protected_endpoint_bootinfo_write_with_authority_exact_v1<
    Authority: X86UnpublishedBootInfoPrevalidationAuthorityV1,
>(
    token: &UnpublishedPageTableRootV1,
    authority: &Authority,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    bootinfo_uva: u64,
    content_len: usize,
    request: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRequestV1,
    physical_memory_offset: VirtAddr,
) -> Result<
    X86PreparedProtectedEndpointBootInfoWriteV1,
    crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
> {
    use crate::proc::bootinfo_seal::{
        BootInfoProtectedEndpointWriteRejectV1, prepare_bootinfo_protected_endpoint_write_exact_v1,
    };

    if identity.full_pid() != request.full_pid()
        || identity.root() != token.root()
        || identity.root_generation() != token.root_generation()
    {
        return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
    }
    let (content_digest, physical_pages, snapshot) = prevalidate_unpublished_bootinfo_snapshot_v1(
        token,
        authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    )
    .map_err(|_| BootInfoProtectedEndpointWriteRejectV1::StorageInvalid)?;
    let rendered =
        prepare_bootinfo_protected_endpoint_write_exact_v1(&snapshot, request)?.render_exact();
    if rendered.pre_content_digest() != content_digest || rendered.content_len() != content_len {
        return Err(BootInfoProtectedEndpointWriteRejectV1::ContentChanged);
    }
    Ok(X86PreparedProtectedEndpointBootInfoWriteV1 {
        identity,
        bootinfo_uva,
        content_len,
        physical_pages,
        physical_memory_offset,
        rendered,
    })
}

#[derive(Clone, Copy)]
struct X86ProtectedEndpointBootInfoLeafJournalEntryV1 {
    entry: *mut PageTableEntry,
    vaddr: VirtAddr,
    physical_page: PhysAddr,
    before_flags: PageTableFlags,
    after_flags: PageTableFlags,
}

struct X86ProtectedEndpointBootInfoLeafJournalV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
    entries: Vec<X86ProtectedEndpointBootInfoLeafJournalEntryV1>,
}

fn unpublished_bootinfo_leaf_entry_ptr_exact_v1(
    root: u64,
    vaddr: VirtAddr,
    physical_memory_offset: VirtAddr,
) -> Option<*mut PageTableEntry> {
    use x86_64::structures::paging::page_table::FrameError;

    let mut frame = PhysFrame::containing_address(PhysAddr::new(root));
    for (level, index) in [
        vaddr.p4_index(),
        vaddr.p3_index(),
        vaddr.p2_index(),
        vaddr.p1_index(),
    ]
    .into_iter()
    .enumerate()
    {
        let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table = unsafe { &*table_virt.as_ptr::<PageTable>() };
        let entry = &table[index];
        let flags = entry.flags();
        if !flags.contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
            || flags.contains(PageTableFlags::HUGE_PAGE)
        {
            return None;
        }
        if level == 3 {
            return Some(core::ptr::from_ref(entry).cast_mut());
        }
        frame = match entry.frame() {
            Ok(next) => next,
            Err(FrameError::FrameNotPresent | FrameError::HugeFrame) => return None,
        };
    }
    None
}

impl X86ProtectedEndpointBootInfoLeafJournalV1 {
    fn revalidate_exact(&self, prepared: &X86PreparedProtectedEndpointBootInfoWriteV1) -> bool {
        let read_only_flags =
            PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
        self.identity == prepared.identity
            && self.bootinfo_uva == prepared.bootinfo_uva
            && self.content_len == prepared.content_len
            && self.physical_memory_offset == prepared.physical_memory_offset
            && self.entries.len() == prepared.physical_pages.len()
            && self
                .entries
                .iter()
                .zip(prepared.physical_pages.iter().copied())
                .enumerate()
                .all(|(page_index, (journal, expected_physical))| {
                    let Some(vaddr) = self
                        .bootinfo_uva
                        .checked_add(page_index as u64 * Size4KiB::SIZE)
                        .map(VirtAddr::new)
                    else {
                        return false;
                    };
                    let Some(entry) = unpublished_bootinfo_leaf_entry_ptr_exact_v1(
                        self.identity.root(),
                        vaddr,
                        self.physical_memory_offset,
                    ) else {
                        return false;
                    };
                    let observed = unsafe { &*entry };
                    entry == journal.entry
                        && journal.vaddr == vaddr
                        && journal.physical_page.as_u64() == expected_physical
                        && journal.after_flags == read_only_flags
                        && observed.addr() == journal.physical_page
                        && observed.flags() == journal.before_flags
                        && journal.before_flags.contains(
                            PageTableFlags::PRESENT
                                | PageTableFlags::USER_ACCESSIBLE
                                | PageTableFlags::WRITABLE,
                        )
                        && !journal.before_flags.contains(PageTableFlags::HUGE_PAGE)
                        && !journal
                            .after_flags
                            .contains(PageTableFlags::WRITABLE | PageTableFlags::HUGE_PAGE)
                })
    }
}

fn prepare_unpublished_protected_endpoint_bootinfo_leaf_journal_exact_v1(
    prepared: &X86PreparedProtectedEndpointBootInfoWriteV1,
) -> Result<
    X86ProtectedEndpointBootInfoLeafJournalV1,
    crate::proc::bootinfo_seal::BootInfoSealRejectV1,
> {
    use crate::proc::bootinfo_seal::BootInfoSealRejectV1;

    let page_count = exact_bootinfo_page_count_v1(prepared.content_len)
        .ok_or(BootInfoSealRejectV1::InvalidRange)?;
    if prepared.physical_pages.len() != page_count as usize {
        return Err(BootInfoSealRejectV1::MappingMismatch);
    }
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(page_count as usize)
        .map_err(|_| BootInfoSealRejectV1::MutationFailed)?;
    let read_only_flags =
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    for (page_index, physical_page) in prepared.physical_pages.iter().copied().enumerate() {
        let vaddr = prepared
            .bootinfo_uva
            .checked_add(page_index as u64 * Size4KiB::SIZE)
            .map(VirtAddr::new)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let entry = unpublished_bootinfo_leaf_entry_ptr_exact_v1(
            prepared.identity.root(),
            vaddr,
            prepared.physical_memory_offset,
        )
        .ok_or(BootInfoSealRejectV1::MappingMismatch)?;
        if entries.iter().any(
            |existing: &X86ProtectedEndpointBootInfoLeafJournalEntryV1| {
                existing.entry == entry || existing.physical_page.as_u64() == physical_page
            },
        ) {
            return Err(BootInfoSealRejectV1::MappingMismatch);
        }
        let observed = unsafe { &*entry };
        let before_flags = observed.flags();
        if observed.addr().as_u64() != physical_page
            || !before_flags.contains(
                PageTableFlags::PRESENT
                    | PageTableFlags::USER_ACCESSIBLE
                    | PageTableFlags::WRITABLE,
            )
            || before_flags.contains(PageTableFlags::HUGE_PAGE)
        {
            return Err(BootInfoSealRejectV1::PermissionMismatch);
        }
        entries.push(X86ProtectedEndpointBootInfoLeafJournalEntryV1 {
            entry,
            vaddr,
            physical_page: PhysAddr::new(physical_page),
            before_flags,
            after_flags: read_only_flags,
        });
    }
    let journal = X86ProtectedEndpointBootInfoLeafJournalV1 {
        identity: prepared.identity,
        bootinfo_uva: prepared.bootinfo_uva,
        content_len: prepared.content_len,
        physical_memory_offset: prepared.physical_memory_offset,
        entries,
    };
    if !journal.revalidate_exact(prepared) {
        return Err(BootInfoSealRejectV1::ContentChanged);
    }
    Ok(journal)
}

#[derive(Clone, Copy)]
pub(crate) struct X86ProtectedEndpointBootInfoMetadataV1 {
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
}

impl X86ProtectedEndpointBootInfoMetadataV1 {
    #[allow(
        dead_code,
        reason = "Phase 5 exposes exact pair metadata before its Phase 6 construction origin"
    )]
    pub(crate) const fn new(
        bootinfo_uva: u64,
        content_len: usize,
        physical_memory_offset: VirtAddr,
    ) -> Self {
        Self {
            bootinfo_uva,
            content_len,
            physical_memory_offset,
        }
    }

    /// Mutation-zero exact matcher used by the production pair origin before
    /// it claims either CapTable generation.
    ///
    /// No defaulting or normalization is performed: all constructor fields
    /// must match the canonical root-specific BootInfo plan supplied by the
    /// architecture compositor.
    pub(crate) const fn matches_origin_exact(
        &self,
        bootinfo_uva: u64,
        content_len: usize,
        physical_memory_offset: VirtAddr,
    ) -> bool {
        self.bootinfo_uva == bootinfo_uva
            && self.content_len == content_len
            && self.physical_memory_offset.as_u64() == physical_memory_offset.as_u64()
    }

    pub(crate) const fn content_len(&self) -> usize {
        self.content_len
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum X86ProtectedEndpointBootInfoPairPreflightRejectV1 {
    InvalidIdentity,
    InvalidMetadata,
    MutationAuthority(crate::memory::mapping_lease::MappingLeaseKernelError),
    ParticipantWrite {
        ordinal: u8,
        reason: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    },
    ParticipantLeafJournal {
        ordinal: u8,
        reason: crate::proc::bootinfo_seal::BootInfoSealRejectV1,
    },
}

/// Private mutation-zero x86 leaf-journal core for two BootInfo images.
///
/// This owner has not crossed the first-byte frontier. It retains both roots,
/// one exact pair authority, both rendered preimages, and every exact 4 KiB
/// leaf pointer/physical/flag transition. It deliberately does not retain the
/// endpoint prepared owner and therefore is not an apply-ready compositor.
#[must_use = "pair BootInfo leaf journal must be wrapped with endpoint custody or return both roots"]
#[allow(
    dead_code,
    reason = "Phase 5 keeps the x86 leaf-journal core private to its endpoint-bound JournalReady wrapper"
)]
struct X86PreparedProtectedEndpointBootInfoPairLeafJournalV1 {
    roots: Option<[UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1]>,
    authority: Option<X86ProtectedEndpointBootInfoPairMutationAuthorityV1>,
    writes: Option<
        [X86PreparedProtectedEndpointBootInfoWriteV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    leaf_journals: Option<
        [X86ProtectedEndpointBootInfoLeafJournalV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

#[allow(
    dead_code,
    reason = "Phase 5 keeps the x86 leaf-journal core private to its endpoint-bound JournalReady wrapper"
)]
impl X86PreparedProtectedEndpointBootInfoPairLeafJournalV1 {
    fn rollback_unmodified_infallible(
        mut self,
    ) -> [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] {
        let roots = self
            .roots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        drop(
            self.leaf_journals
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.writes
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.authority
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.terminal = true;
        roots
    }

    fn into_effect_parts_infallible(
        mut self,
    ) -> (
        [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
        [X86PreparedProtectedEndpointBootInfoWriteV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        [X86ProtectedEndpointBootInfoLeafJournalV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ) {
        let roots = self
            .roots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority = self
            .authority
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let writes = self
            .writes
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let leaf_journals = self
            .leaf_journals
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        self.terminal = true;
        (roots, authority, writes, leaf_journals)
    }
}

impl Drop for X86PreparedProtectedEndpointBootInfoPairLeafJournalV1 {
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(roots) = self.roots.take() {
                core::mem::forget(roots);
            }
            if let Some(authority) = self.authority.take() {
                core::mem::forget(authority);
            }
            if let Some(writes) = self.writes.take() {
                core::mem::forget(writes);
            }
            if let Some(leaf_journals) = self.leaf_journals.take() {
                core::mem::forget(leaf_journals);
            }
            page_table_mutation_fail_stop();
        }
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 keeps the x86 leaf-journal core private to its endpoint-bound JournalReady wrapper"
)]
fn prepare_unpublished_protected_endpoint_bootinfo_pair_leaf_journal_exact_v1(
    roots: [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    preapply: crate::protected_endpoint::ProtectedEndpointBootInfoPairPreapplyV1,
    metadata: [X86ProtectedEndpointBootInfoMetadataV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
) -> Result<
    X86PreparedProtectedEndpointBootInfoPairLeafJournalV1,
    (
        X86ProtectedEndpointBootInfoPairPreflightRejectV1,
        [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ),
> {
    use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;

    let participant_writes = preapply.participant_writes_exact();
    let identities = [participant_writes[0].0, participant_writes[1].0];
    let identity_is_canonical = |identity: UnpublishedGenerationIdentityV1| {
        UnpublishedGenerationIdentityV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            identity.cap_table_owner_generation(),
        ) == Some(identity)
    };
    if !identity_is_canonical(identities[0])
        || !identity_is_canonical(identities[1])
        || identities[0] == identities[1]
        || identities[0].full_pid() == identities[1].full_pid()
        || crate::proc::pid_index(identities[0].full_pid())
            == crate::proc::pid_index(identities[1].full_pid())
        || identities[0].root() == identities[1].root()
        || (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).any(|ordinal| {
            identities[ordinal].root() != roots[ordinal].root()
                || identities[ordinal].root_generation() != roots[ordinal].root_generation()
                || participant_writes[ordinal].1.full_pid() != identities[ordinal].full_pid()
        })
    {
        return Err((
            X86ProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            roots,
        ));
    }
    if metadata[0].physical_memory_offset != metadata[1].physical_memory_offset
        || metadata.iter().any(|item| {
            item.bootinfo_uva != crate::arch::x86_64::usermode::BOOTINFO_UVA
                || exact_bootinfo_page_count_v1(item.content_len).is_none()
        })
    {
        return Err((
            X86ProtectedEndpointBootInfoPairPreflightRejectV1::InvalidMetadata,
            roots,
        ));
    }
    let authority = match X86ProtectedEndpointBootInfoPairMutationAuthorityV1::acquire_exact(
        [&roots[0], &roots[1]],
        identities,
    ) {
        Ok(authority) => authority,
        Err(error) => {
            return Err((
                X86ProtectedEndpointBootInfoPairPreflightRejectV1::MutationAuthority(error),
                roots,
            ));
        }
    };
    let first = match prepare_unpublished_protected_endpoint_bootinfo_write_with_authority_exact_v1(
        &roots[0],
        &authority,
        identities[0],
        metadata[0].bootinfo_uva,
        metadata[0].content_len,
        participant_writes[0].1,
        metadata[0].physical_memory_offset,
    ) {
        Ok(prepared) => prepared,
        Err(reason) => {
            drop(authority);
            return Err((
                X86ProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantWrite {
                    ordinal: 0,
                    reason,
                },
                roots,
            ));
        }
    };
    let second = match prepare_unpublished_protected_endpoint_bootinfo_write_with_authority_exact_v1(
        &roots[1],
        &authority,
        identities[1],
        metadata[1].bootinfo_uva,
        metadata[1].content_len,
        participant_writes[1].1,
        metadata[1].physical_memory_offset,
    ) {
        Ok(prepared) => prepared,
        Err(reason) => {
            drop(first);
            drop(authority);
            return Err((
                X86ProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantWrite {
                    ordinal: 1,
                    reason,
                },
                roots,
            ));
        }
    };
    let writes = [first, second];
    if writes[0]
        .physical_pages
        .iter()
        .any(|physical| writes[1].physical_pages.contains(physical))
        || !authority.revalidate_exact([&roots[0], &roots[1]], identities)
    {
        drop(writes);
        drop(authority);
        return Err((
            X86ProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            roots,
        ));
    }
    let first_leaf_journal =
        match prepare_unpublished_protected_endpoint_bootinfo_leaf_journal_exact_v1(&writes[0]) {
            Ok(journal) => journal,
            Err(reason) => {
                drop(writes);
                drop(authority);
                return Err((
                    X86ProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantLeafJournal {
                        ordinal: 0,
                        reason,
                    },
                    roots,
                ));
            }
        };
    let second_leaf_journal =
        match prepare_unpublished_protected_endpoint_bootinfo_leaf_journal_exact_v1(&writes[1]) {
            Ok(journal) => journal,
            Err(reason) => {
                drop(first_leaf_journal);
                drop(writes);
                drop(authority);
                return Err((
                    X86ProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantLeafJournal {
                        ordinal: 1,
                        reason,
                    },
                    roots,
                ));
            }
        };
    let leaf_journals = [first_leaf_journal, second_leaf_journal];
    if leaf_journals[0].entries.iter().any(|first| {
        leaf_journals[1]
            .entries
            .iter()
            .any(|second| first.entry == second.entry)
    }) || !authority.revalidate_exact([&roots[0], &roots[1]], identities)
        || !leaf_journals[0].revalidate_exact(&writes[0])
        || !leaf_journals[1].revalidate_exact(&writes[1])
    {
        drop(leaf_journals);
        drop(writes);
        drop(authority);
        return Err((
            X86ProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            roots,
        ));
    }
    Ok(X86PreparedProtectedEndpointBootInfoPairLeafJournalV1 {
        roots: Some(roots),
        authority: Some(authority),
        writes: Some(writes),
        leaf_journals: Some(leaf_journals),
        terminal: false,
    })
}

/// Apply-gated x86 pair custody.
///
/// Unlike the private leaf-journal core, this outer state retains the complete
/// endpoint prepared owner by value. No caller can roll back the endpoint
/// while keeping the participant journal alive.
#[must_use = "endpoint and participant journals must advance or roll back in one order"]
#[allow(
    dead_code,
    reason = "Phase 5 keeps the endpoint-bound x86 JournalReady origin caller-zero until the pair apply suffix exists"
)]
struct X86ProtectedEndpointBootInfoPairJournalReadyV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    journal: Option<X86PreparedProtectedEndpointBootInfoPairLeafJournalV1>,
    terminal: bool,
}

#[allow(
    dead_code,
    reason = "Phase 5 keeps the endpoint-bound x86 JournalReady origin caller-zero until the pair apply suffix exists"
)]
impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> X86ProtectedEndpointBootInfoPairJournalReadyV1<ArchitectureOwner, ExtentOwner>
{
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for X86ProtectedEndpointBootInfoPairJournalReadyV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(journal) = self.journal.take() {
                core::mem::forget(journal);
            }
            page_table_mutation_fail_stop();
        }
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 keeps the endpoint-bound x86 JournalReady origin caller-zero until the pair apply suffix exists"
)]
fn prepare_unpublished_protected_endpoint_bootinfo_pair_journal_ready_exact_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
    roots: [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    metadata: [X86ProtectedEndpointBootInfoMetadataV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
) -> Result<
    X86ProtectedEndpointBootInfoPairJournalReadyV1<ArchitectureOwner, ExtentOwner>,
    (
        X86ProtectedEndpointBootInfoPairPreflightRejectV1,
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
        [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ),
> {
    let Some(preapply) = endpoint.preapply_pair_exact() else {
        return Err((
            X86ProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            endpoint,
            roots,
        ));
    };
    let journal = match prepare_unpublished_protected_endpoint_bootinfo_pair_leaf_journal_exact_v1(
        roots, preapply, metadata,
    ) {
        Ok(journal) => journal,
        Err((reason, roots)) => return Err((reason, endpoint, roots)),
    };
    Ok(X86ProtectedEndpointBootInfoPairJournalReadyV1 {
        endpoint: Some(endpoint),
        journal: Some(journal),
        terminal: false,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair terminal remains caller-zero until the Phase 6 production origin"
)]
enum X86ProtectedEndpointBootInfoPairTerminalRejectV1 {
    PreapplyDrift,
    SealBindingRejected,
}

/// Typed failure boundary for the complete x86 dual-BootInfo handoff.
///
/// Both variants are terminal for the supplied endpoint attempt.  The exact
/// unpublished roots are returned together; no endpoint owner, seal, or
/// single-participant retry handle escapes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum X86ProtectedEndpointBootInfoPairHandoffRejectV1 {
    Preflight,
    Terminal,
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair preflight remains caller-zero until the Phase 6 production origin"
)]
fn x86_bootinfo_segment_is_bounded_exact_v1(
    content_len: usize,
    offset: usize,
    segment_len: usize,
) -> bool {
    offset
        .checked_add(segment_len)
        .is_some_and(|end| end <= content_len)
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair preflight remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_segments_are_bounded_exact_v1(
    rendered: &crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
) -> bool {
    let (grant_offset, grant_bytes) = rendered.grant_write_exact();
    let cap_writes = rendered.cap_writes_exact();
    let (grant_rollback_offset, grant_rollback_bytes) = rendered.grant_rollback_exact();
    let cap_rollbacks = rendered.cap_rollbacks_exact();
    x86_bootinfo_segment_is_bounded_exact_v1(
        rendered.content_len(),
        grant_offset,
        grant_bytes.len(),
    ) && cap_writes.iter().all(|(offset, bytes)| {
        x86_bootinfo_segment_is_bounded_exact_v1(rendered.content_len(), *offset, bytes.len())
    }) && x86_bootinfo_segment_is_bounded_exact_v1(
        rendered.content_len(),
        grant_rollback_offset,
        grant_rollback_bytes.len(),
    ) && cap_rollbacks.iter().all(|(offset, bytes)| {
        x86_bootinfo_segment_is_bounded_exact_v1(rendered.content_len(), *offset, bytes.len())
    })
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair preflight remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_preimage_is_current_exact_v1(
    root: &UnpublishedPageTableRootV1,
    authority: &X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
    prepared: &X86PreparedProtectedEndpointBootInfoWriteV1,
) -> bool {
    prevalidate_unpublished_bootinfo_snapshot_v1(
        root,
        authority,
        prepared.bootinfo_uva,
        prepared.content_len,
        prepared.physical_memory_offset,
    )
    .is_ok_and(|(digest, physical_pages, snapshot)| {
        digest == prepared.rendered.pre_content_digest()
            && physical_pages == prepared.physical_pages
            && prepared.rendered.preimage_matches_exact(&snapshot)
    })
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair preflight remains caller-zero until the Phase 6 production origin"
)]
fn prevalidate_x86_protected_endpoint_bootinfo_pair_before_first_byte_exact_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: &crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
    journal: &X86PreparedProtectedEndpointBootInfoPairLeafJournalV1,
) -> bool {
    let Some(preapply) = endpoint.preapply_pair_exact() else {
        return false;
    };
    let participant_writes = preapply.participant_writes_exact();
    let Some(roots) = journal.roots.as_ref() else {
        return false;
    };
    let Some(authority) = journal.authority.as_ref() else {
        return false;
    };
    let Some(writes) = journal.writes.as_ref() else {
        return false;
    };
    let Some(leaf_journals) = journal.leaf_journals.as_ref() else {
        return false;
    };
    let identities = [writes[0].identity, writes[1].identity];
    participant_writes[0].0 == identities[0]
        && participant_writes[1].0 == identities[1]
        && writes[0]
            .rendered
            .receipt()
            .matches_request_exact(participant_writes[0].1)
        && writes[1]
            .rendered
            .receipt()
            .matches_request_exact(participant_writes[1].1)
        && writes[0].rendered.content_len() == writes[0].content_len
        && writes[1].rendered.content_len() == writes[1].content_len
        && exact_bootinfo_page_count_v1(writes[0].content_len)
            == u32::try_from(writes[0].physical_pages.len()).ok()
        && exact_bootinfo_page_count_v1(writes[1].content_len)
            == u32::try_from(writes[1].physical_pages.len()).ok()
        && x86_protected_endpoint_bootinfo_segments_are_bounded_exact_v1(&writes[0].rendered)
        && x86_protected_endpoint_bootinfo_segments_are_bounded_exact_v1(&writes[1].rendered)
        && authority.revalidate_exact([&roots[0], &roots[1]], identities)
        && leaf_journals[0].revalidate_exact(&writes[0])
        && leaf_journals[1].revalidate_exact(&writes[1])
        && x86_protected_endpoint_bootinfo_preimage_is_current_exact_v1(
            &roots[0], authority, &writes[0],
        )
        && x86_protected_endpoint_bootinfo_preimage_is_current_exact_v1(
            &roots[1], authority, &writes[1],
        )
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair postimage remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
    physical_pages: &[u64],
    content_len: usize,
    physical_memory_offset: VirtAddr,
    rendered: &crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
) -> bool {
    if rendered.content_len() != content_len
        || exact_bootinfo_page_count_v1(content_len) != u32::try_from(physical_pages.len()).ok()
    {
        return false;
    }
    let mut remaining = content_len;
    let mut logical_offset = 0usize;
    for physical_page in physical_pages.iter().copied() {
        let chunk_len = core::cmp::min(remaining, Size4KiB::SIZE as usize);
        let page_kva = phys_to_virt(physical_memory_offset, physical_page);
        let observed = unsafe { core::slice::from_raw_parts(page_kva.as_ptr::<u8>(), chunk_len) };
        let Some(expected) = rendered.expected_snapshot_chunk_exact(logical_offset, chunk_len)
        else {
            return false;
        };
        if observed != expected {
            return false;
        }
        remaining -= chunk_len;
        logical_offset += chunk_len;
    }
    remaining == 0 && logical_offset == content_len
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair rollback remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_segment_matches_exact_v1(
    physical_pages: &[u64],
    content_len: usize,
    logical_offset: usize,
    expected: &[u8],
    physical_memory_offset: VirtAddr,
) -> bool {
    let Some(end) = logical_offset.checked_add(expected.len()) else {
        return false;
    };
    if end > content_len {
        return false;
    }
    let mut expected_offset = 0usize;
    let mut cursor = logical_offset;
    while cursor < end {
        let page_index = cursor / Size4KiB::SIZE as usize;
        let in_page = cursor % Size4KiB::SIZE as usize;
        let Some(physical_page) = physical_pages.get(page_index).copied() else {
            return false;
        };
        let chunk_len = core::cmp::min(end - cursor, Size4KiB::SIZE as usize - in_page);
        let page_kva = phys_to_virt(physical_memory_offset, physical_page);
        let observed =
            unsafe { core::slice::from_raw_parts(page_kva.as_ptr::<u8>().add(in_page), chunk_len) };
        if observed != &expected[expected_offset..expected_offset + chunk_len] {
            return false;
        }
        cursor += chunk_len;
        expected_offset += chunk_len;
    }
    expected_offset == expected.len()
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair digest remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
    root: u64,
    authority: &X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
) -> abi::proof::Digest256 {
    unpublished_bootinfo_content_digest_with_authority_v1(
        root,
        authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    )
    .unwrap_or_else(|_| page_table_mutation_fail_stop())
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair apply remains caller-zero until the Phase 6 production origin"
)]
fn apply_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
    authority: &X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
    prepared: &X86PreparedProtectedEndpointBootInfoWriteV1,
) -> crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1 {
    let (grant_offset, grant_bytes) = prepared.rendered.grant_write_exact();
    write_unpublished_bootinfo_segment_exact_v1(
        &prepared.physical_pages,
        prepared.content_len,
        grant_offset,
        &grant_bytes,
        prepared.physical_memory_offset,
    );
    for (offset, token_bytes) in prepared.rendered.cap_writes_exact() {
        write_unpublished_bootinfo_segment_exact_v1(
            &prepared.physical_pages,
            prepared.content_len,
            offset,
            &token_bytes,
            prepared.physical_memory_offset,
        );
    }
    if !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
        &prepared.physical_pages,
        prepared.content_len,
        prepared.physical_memory_offset,
        &prepared.rendered,
    ) || x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
        prepared.identity.root(),
        authority,
        prepared.bootinfo_uva,
        prepared.content_len,
        prepared.physical_memory_offset,
    ) != prepared.rendered.post_content_digest()
    {
        page_table_mutation_fail_stop();
    }
    let receipt = prepared.rendered.receipt();
    if receipt.full_pid() != prepared.identity.full_pid()
        || receipt.content_len() != prepared.content_len
        || receipt.post_content_digest() != prepared.rendered.post_content_digest()
    {
        page_table_mutation_fail_stop();
    }
    receipt
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair rollback remains caller-zero until the Phase 6 production origin"
)]
fn rollback_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
    root: u64,
    authority: &X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
    physical_pages: &[u64],
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
    rendered: &crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
) {
    if !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
        physical_pages,
        content_len,
        physical_memory_offset,
        rendered,
    ) || x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
        root,
        authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    ) != rendered.post_content_digest()
    {
        page_table_mutation_fail_stop();
    }
    let cap_rollbacks = rendered.cap_rollbacks_exact();
    for (offset, token_bytes) in cap_rollbacks.iter().rev() {
        write_unpublished_bootinfo_segment_exact_v1(
            physical_pages,
            content_len,
            *offset,
            token_bytes,
            physical_memory_offset,
        );
    }
    let (grant_offset, grant_bytes) = rendered.grant_rollback_exact();
    write_unpublished_bootinfo_segment_exact_v1(
        physical_pages,
        content_len,
        grant_offset,
        &grant_bytes,
        physical_memory_offset,
    );
    if x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
        root,
        authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    ) != rendered.pre_content_digest()
        || !x86_protected_endpoint_bootinfo_segment_matches_exact_v1(
            physical_pages,
            content_len,
            grant_offset,
            &grant_bytes,
            physical_memory_offset,
        )
        || cap_rollbacks.iter().any(|(offset, bytes)| {
            !x86_protected_endpoint_bootinfo_segment_matches_exact_v1(
                physical_pages,
                content_len,
                *offset,
                bytes,
                physical_memory_offset,
            )
        })
    {
        page_table_mutation_fail_stop();
    }
}

#[must_use = "both live BootInfo mutations must advance to one pair seal or fail-stop"]
#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 applied custody remains caller-zero until the Phase 6 production origin"
)]
struct X86ProtectedEndpointBootInfoPairAppliedV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    journal: Option<X86PreparedProtectedEndpointBootInfoPairLeafJournalV1>,
    write_receipts: Option<
        [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for X86ProtectedEndpointBootInfoPairAppliedV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(journal) = self.journal.take() {
                core::mem::forget(journal);
            }
            if let Some(write_receipts) = self.write_receipts.take() {
                let _ = write_receipts;
            }
            page_table_mutation_fail_stop();
        }
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> X86ProtectedEndpointBootInfoPairJournalReadyV1<ArchitectureOwner, ExtentOwner>
{
    #[allow(
        dead_code,
        reason = "Phase 5 exact N=2 apply remains caller-zero until the Phase 6 production origin"
    )]
    fn apply_pair_exact(
        mut self,
    ) -> Result<
        X86ProtectedEndpointBootInfoPairAppliedV1<ArchitectureOwner, ExtentOwner>,
        (
            X86ProtectedEndpointBootInfoPairTerminalRejectV1,
            [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        ),
    > {
        let ready = self.endpoint.as_ref().is_some_and(|endpoint| {
            self.journal.as_ref().is_some_and(|journal| {
                prevalidate_x86_protected_endpoint_bootinfo_pair_before_first_byte_exact_v1(
                    endpoint, journal,
                )
            })
        });
        if !ready {
            let roots = self
                .journal
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop())
                .rollback_unmodified_infallible();
            self.endpoint
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop())
                .rollback_endpoint_first_infallible();
            self.terminal = true;
            return Err((
                X86ProtectedEndpointBootInfoPairTerminalRejectV1::PreapplyDrift,
                roots,
            ));
        }
        let journal = self
            .journal
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority = journal
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let writes = journal
            .writes
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let first_receipt = apply_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
            authority, &writes[0],
        );
        let second_receipt = apply_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
            authority, &writes[1],
        );
        self.terminal = true;
        Ok(X86ProtectedEndpointBootInfoPairAppliedV1 {
            endpoint: Some(endpoint),
            journal: Some(journal),
            write_receipts: Some([first_receipt, second_receipt]),
            terminal: false,
        })
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair seal remains caller-zero until the Phase 6 production origin"
)]
fn x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
    journal: &X86ProtectedEndpointBootInfoLeafJournalV1,
    sealed: bool,
) -> bool {
    !journal.entries.is_empty()
        && journal.entries.iter().all(|entry| {
            let Some(current) = unpublished_bootinfo_leaf_entry_ptr_exact_v1(
                journal.identity.root(),
                entry.vaddr,
                journal.physical_memory_offset,
            ) else {
                return false;
            };
            let observed = unsafe { &*current };
            current == entry.entry
                && observed.addr() == entry.physical_page
                && observed.flags()
                    == if sealed {
                        entry.after_flags
                    } else {
                        entry.before_flags
                    }
        })
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair seal remains caller-zero until the Phase 6 production origin"
)]
fn apply_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
    journal: &X86ProtectedEndpointBootInfoLeafJournalV1,
) {
    for mutation in &journal.entries {
        unsafe {
            (*mutation.entry).set_addr(mutation.physical_page, mutation.after_flags);
        }
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair rollback remains caller-zero until the Phase 6 production origin"
)]
fn rollback_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
    journal: &X86ProtectedEndpointBootInfoLeafJournalV1,
) {
    for mutation in journal.entries.iter().rev() {
        unsafe {
            (*mutation.entry).set_addr(mutation.physical_page, mutation.before_flags);
        }
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair seal remains caller-zero until the Phase 6 production origin"
)]
fn shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
    authority: &X86ProtectedEndpointBootInfoPairMutationAuthorityV1,
    journal: &X86ProtectedEndpointBootInfoLeafJournalV1,
) -> TlbShootdownReceiptV1 {
    let page_count = u32::try_from(journal.entries.len())
        .ok()
        .filter(|count| *count != 0)
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    let mut first_sequence = 0;
    let mut last_sequence = 0;
    let mut target_cpu_bitmap = 0;
    for mutation in &journal.entries {
        let receipt = authority.shootdown_page_exact(journal.identity.root(), mutation.vaddr);
        if receipt.root() != journal.identity.root()
            || receipt.page_count() != 1
            || receipt.first_sequence() == 0
            || receipt.first_sequence() != receipt.last_sequence()
            || (last_sequence != 0 && receipt.first_sequence() <= last_sequence)
        {
            page_table_mutation_fail_stop();
        }
        if first_sequence == 0 {
            first_sequence = receipt.first_sequence();
        }
        last_sequence = receipt.last_sequence();
        target_cpu_bitmap |= receipt.target_cpu_bitmap();
    }
    if first_sequence == 0 || last_sequence < first_sequence {
        page_table_mutation_fail_stop();
    }
    TlbShootdownReceiptV1 {
        root: journal.identity.root(),
        first_sequence,
        last_sequence,
        target_cpu_bitmap,
        page_count,
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 pair seal remains caller-zero until the Phase 6 production origin"
)]
fn seal_x86_protected_endpoint_bootinfo_participant_infallible_v1(
    root: UnpublishedPageTableRootV1,
    prepared: X86PreparedProtectedEndpointBootInfoWriteV1,
    leaf_journal: X86ProtectedEndpointBootInfoLeafJournalV1,
    shootdown: TlbShootdownReceiptV1,
) -> (
    BootInfoSealedUnpublishedPageTableRootV1,
    crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
    X86ProtectedEndpointBootInfoLeafJournalV1,
) {
    use crate::proc::bootinfo_seal::BootInfoSealReceiptV1;

    let X86PreparedProtectedEndpointBootInfoWriteV1 {
        identity,
        bootinfo_uva,
        content_len,
        physical_pages,
        physical_memory_offset,
        rendered,
    } = prepared;
    let page_count = exact_bootinfo_page_count_v1(content_len)
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    if identity.root() != root.root()
        || identity.root_generation() != root.root_generation()
        || leaf_journal.identity != identity
        || leaf_journal.bootinfo_uva != bootinfo_uva
        || leaf_journal.content_len != content_len
        || leaf_journal.physical_memory_offset != physical_memory_offset
        || physical_pages.len() != page_count as usize
        || leaf_journal.entries.len() != physical_pages.len()
        || !root.frames.owns_bootinfo_pages_exact(&physical_pages)
        || shootdown.root() != identity.root()
        || shootdown.page_count() != page_count
        || shootdown.first_sequence() == 0
        || shootdown.last_sequence() < shootdown.first_sequence()
    {
        page_table_mutation_fail_stop();
    }
    let content_digest = rendered.post_content_digest();
    let mapping_receipt_digest = exact_bootinfo_mapping_receipt_digest_v1(
        identity.full_pid(),
        identity.root(),
        identity.root_generation(),
        bootinfo_uva,
        page_count,
        content_digest,
        &physical_pages,
        shootdown.first_sequence(),
        shootdown.last_sequence(),
        shootdown.target_cpu_bitmap(),
    );
    let shootdown_sequence = shootdown.last_sequence();
    let receipt = BootInfoSealReceiptV1::try_new(
        identity.full_pid(),
        identity.root(),
        identity.root_generation(),
        bootinfo_uva,
        page_count,
        content_digest,
        mapping_receipt_digest,
        shootdown_sequence,
    )
    .unwrap_or_else(|_| page_table_mutation_fail_stop());
    (
        BootInfoSealedUnpublishedPageTableRootV1 {
            root,
            bootinfo_seal: BootInfoSealCustodyV1 {
                receipt,
                bootinfo_uva,
                page_count,
                content_len,
                content_digest,
                mapping_receipt_digest,
                shootdown_sequence,
                physical_pages,
                physical_memory_offset,
            },
        },
        rendered,
        leaf_journal,
    )
}

#[must_use = "pair seal, rollback plans, endpoint, and mutation authority must bind together"]
#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 sealed custody remains caller-zero until the Phase 6 production origin"
)]
struct X86ProtectedEndpointBootInfoPairSealedV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    authority: Option<X86ProtectedEndpointBootInfoPairMutationAuthorityV1>,
    sealed_roots: Option<
        [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    rollback_writes: Option<
        [crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    leaf_journals: Option<
        [X86ProtectedEndpointBootInfoLeafJournalV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    write_receipts: Option<
        [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for X86ProtectedEndpointBootInfoPairSealedV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(authority) = self.authority.take() {
                core::mem::forget(authority);
            }
            if let Some(sealed_roots) = self.sealed_roots.take() {
                core::mem::forget(sealed_roots);
            }
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(leaf_journals) = self.leaf_journals.take() {
                core::mem::forget(leaf_journals);
            }
            if let Some(write_receipts) = self.write_receipts.take() {
                let _ = write_receipts;
            }
            page_table_mutation_fail_stop();
        }
    }
}

#[must_use = "bound endpoint and both retained seal roots are one non-decomposable owner"]
#[allow(
    dead_code,
    reason = "Phase 5 exact N=2 bound custody remains caller-zero until the Phase 6 production origin"
)]
struct X86ProtectedEndpointBootInfoPairBoundV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
    >,
    authority: Option<X86ProtectedEndpointBootInfoPairMutationAuthorityV1>,
    sealed_roots: Option<
        [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    rollback_writes: Option<
        [crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    leaf_journals: Option<
        [X86ProtectedEndpointBootInfoLeafJournalV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for X86ProtectedEndpointBootInfoPairBoundV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(authority) = self.authority.take() {
                core::mem::forget(authority);
            }
            if let Some(sealed_roots) = self.sealed_roots.take() {
                core::mem::forget(sealed_roots);
            }
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(leaf_journals) = self.leaf_journals.take() {
                core::mem::forget(leaf_journals);
            }
            page_table_mutation_fail_stop();
        }
    }
}

/// Armed rollback journal spanning the root-publication/common-CAS frontier.
///
/// The mutation authority is deliberately not retained here: root publication
/// acquires the same MappingLease batch and global x86 writer. A CAS-loss
/// caller must first restore both sealed roots to unpublished custody; this
/// owner then reacquires the exact pair authority before its first reverse
/// effect. It carries no selector authority and cannot perform another CAS.
#[must_use = "pre-common-CAS BootInfo rollback must be discarded after a win or applied after a loss"]
#[allow(
    dead_code,
    reason = "Phase 5 C3.1 leaves typed pre-common-CAS rollback caller-zero until compositor integration"
)]
pub(crate) struct X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    endpoint_receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    rollback_writes: Option<
        [crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    leaf_journals: Option<
        [X86ProtectedEndpointBootInfoLeafJournalV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

/// Move-only evidence that the exact x86 root pair has completed every
/// architecture-owned rollback effect.
///
/// The retained receipt and ordered identities let the future C3 compositor
/// correlate this witness with the concrete common auxiliary without
/// extracting its endpoint owner or accepting a caller-minted digest proof.
#[must_use = "architecture rollback completion must be consumed before common auxiliary rollback"]
#[allow(
    dead_code,
    reason = "Phase 5 C3.1 leaves the typed architecture rollback witness caller-zero until compositor integration"
)]
pub(crate) struct X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
    endpoint_receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    armed: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>
    crate::protected_endpoint::ProtectedEndpointArchitecturePairRollbackCompleteV1<
        ArchitectureOwner,
        ExtentOwner,
    > for X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1
{
    /// Consume the witness only while borrowing the exact hidden common
    /// auxiliary that will perform endpoint then CapTable rollback.
    ///
    /// No receipt, endpoint, or digest projection escapes. A distinct common
    /// owner or reordered participant pair returns the still-armed witness to
    /// the common terminal, which retains it fail-closed.
    fn consume_for_hidden_common_exact(
        mut self,
        auxiliary: &crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
        _permit: crate::protected_endpoint::ProtectedEndpointCommonRollbackConsumerPermitV1,
    ) -> Result<(), Self> {
        if !self.armed
            || !auxiliary.matches_hidden_endpoint_receipt_and_identities_exact(
                self.endpoint_receipt,
                self.identities,
            )
        {
            return Err(self);
        }
        self.armed = false;
        Ok(())
    }
}

impl Drop for X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
    fn drop(&mut self) {
        if self.armed {
            page_table_mutation_fail_stop();
        }
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 C3.1 leaves rollback/discard terminals caller-zero until compositor integration"
)]
impl X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    /// Common-CAS loss terminal.
    ///
    /// `sealed_roots` must come from exact reverse root-pair publication.
    /// Every identity, journal, postimage, and mutation-authority check
    /// completes before ordinal 1 receives the first reverse descriptor write.
    pub(crate) fn rollback_after_common_cas_loss_infallible(
        mut self,
        sealed_roots: [BootInfoSealedUnpublishedPageTableRootV1;
            X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ) -> (
        [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1,
    ) {
        let identities = self.endpoint_receipt.participants();
        let rollback_writes = self
            .rollback_writes
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let leaf_journals = self
            .leaf_journals
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority = match X86ProtectedEndpointBootInfoPairMutationAuthorityV1::acquire_exact(
            [&sealed_roots[0].root, &sealed_roots[1].root],
            identities,
        ) {
            Ok(authority) => authority,
            Err(_) => {
                core::mem::forget(sealed_roots);
                core::mem::forget(self);
                page_table_mutation_fail_stop()
            }
        };
        if (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).any(|index| {
            sealed_roots[index].root() != identities[index].root()
                || sealed_roots[index].root_generation() != identities[index].root_generation()
                || leaf_journals[index].identity != identities[index]
        }) || !authority
            .revalidate_exact([&sealed_roots[0].root, &sealed_roots[1].root], identities)
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[0],
                true,
            )
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[1],
                true,
            )
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &sealed_roots[0].bootinfo_seal.physical_pages,
                sealed_roots[0].bootinfo_seal.content_len,
                sealed_roots[0].bootinfo_seal.physical_memory_offset,
                &rollback_writes[0],
            )
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &sealed_roots[1].bootinfo_seal.physical_pages,
                sealed_roots[1].bootinfo_seal.content_len,
                sealed_roots[1].bootinfo_seal.physical_memory_offset,
                &rollback_writes[1],
            )
        {
            core::mem::forget(authority);
            core::mem::forget(sealed_roots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }

        rollback_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(&leaf_journals[1]);
        rollback_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(&leaf_journals[0]);
        let second_rollback_shootdown =
            shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                &authority,
                &leaf_journals[1],
            );
        let first_rollback_shootdown =
            shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                &authority,
                &leaf_journals[0],
            );
        if second_rollback_shootdown.root() != identities[1].root()
            || first_rollback_shootdown.root() != identities[0].root()
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[1],
                false,
            )
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[0],
                false,
            )
        {
            core::mem::forget(authority);
            core::mem::forget(sealed_roots);
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }
        rollback_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
            identities[1].root(),
            &authority,
            &sealed_roots[1].bootinfo_seal.physical_pages,
            sealed_roots[1].bootinfo_seal.bootinfo_uva,
            sealed_roots[1].bootinfo_seal.content_len,
            sealed_roots[1].bootinfo_seal.physical_memory_offset,
            &rollback_writes[1],
        );
        rollback_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
            identities[0].root(),
            &authority,
            &sealed_roots[0].bootinfo_seal.physical_pages,
            sealed_roots[0].bootinfo_seal.bootinfo_uva,
            sealed_roots[0].bootinfo_seal.content_len,
            sealed_roots[0].bootinfo_seal.physical_memory_offset,
            &rollback_writes[0],
        );

        let [first_sealed_root, second_sealed_root] = sealed_roots;
        let BootInfoSealedUnpublishedPageTableRootV1 {
            root: first_root,
            bootinfo_seal: first_seal,
        } = first_sealed_root;
        let BootInfoSealedUnpublishedPageTableRootV1 {
            root: second_root,
            bootinfo_seal: second_seal,
        } = second_sealed_root;
        drop(second_seal);
        drop(first_seal);
        drop(
            self.leaf_journals
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.rollback_writes
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(authority);
        let architecture_rollback_complete =
            X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
                endpoint_receipt: self.endpoint_receipt,
                identities,
                armed: true,
            };
        self.terminal = true;
        ([first_root, second_root], architecture_rollback_complete)
    }

    /// Common-CAS win terminal. All fallible/exact checks belong to the
    /// pre-CAS compositor; this performs only local journal disarm and drop.
    pub(crate) fn discard_after_common_cas_infallible(mut self) {
        drop(
            self.leaf_journals
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        drop(
            self.rollback_writes
                .take()
                .unwrap_or_else(|| page_table_mutation_fail_stop()),
        );
        self.terminal = true;
    }
}

impl Drop for X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(leaf_journals) = self.leaf_journals.take() {
                core::mem::forget(leaf_journals);
            }
            page_table_mutation_fail_stop();
        }
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> X86ProtectedEndpointBootInfoPairBoundV1<ArchitectureOwner, ExtentOwner>
{
    /// One-shot pre-common-CAS handoff of all actual owners.
    ///
    /// The pair mutation authority closes every fallible validation before it
    /// is released. Releasing it here is required so exact root-pair
    /// publication can acquire the same MappingLease batch/global writer.
    #[allow(
        dead_code,
        reason = "Phase 5 C3.1 leaves the one-shot handoff caller-zero until compositor integration"
    )]
    pub(crate) fn into_pre_common_cas_handoff_infallible(
        mut self,
    ) -> (
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
        [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    ) {
        let endpoint = self
            .endpoint
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority = self
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let sealed_roots = self
            .sealed_roots
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let rollback_writes = self
            .rollback_writes
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let leaf_journals = self
            .leaf_journals
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let endpoint_receipt = endpoint.receipt();
        let identities = endpoint_receipt.participants();
        if !endpoint.resident_exact()
            || (0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1).any(|index| {
                sealed_roots[index].root() != identities[index].root()
                    || sealed_roots[index].root_generation() != identities[index].root_generation()
                    || leaf_journals[index].identity != identities[index]
            })
            || !authority
                .revalidate_exact([&sealed_roots[0].root, &sealed_roots[1].root], identities)
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[0],
                true,
            )
            || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                &leaf_journals[1],
                true,
            )
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &sealed_roots[0].bootinfo_seal.physical_pages,
                sealed_roots[0].bootinfo_seal.content_len,
                sealed_roots[0].bootinfo_seal.physical_memory_offset,
                &rollback_writes[0],
            )
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &sealed_roots[1].bootinfo_seal.physical_pages,
                sealed_roots[1].bootinfo_seal.content_len,
                sealed_roots[1].bootinfo_seal.physical_memory_offset,
                &rollback_writes[1],
            )
        {
            core::mem::forget(self);
            page_table_mutation_fail_stop();
        }

        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority = self
            .authority
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let sealed_roots = self
            .sealed_roots
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let rollback_writes = self
            .rollback_writes
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let leaf_journals = self
            .leaf_journals
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        drop(authority);
        self.terminal = true;
        (
            endpoint,
            sealed_roots,
            X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
                endpoint_receipt,
                rollback_writes: Some(rollback_writes),
                leaf_journals: Some(leaf_journals),
                terminal: false,
            },
        )
    }
}

/// Complete the architecture-owned dual-BootInfo prefix and hand every
/// pre-common-CAS owner to the x86 cohort compositor in one move.
///
/// The private journal/apply/seal/bind states cannot be recombined by callers.
/// Any recoverable rejection rolls the endpoint back before returning both
/// raw roots.  Success returns the actual endpoint binding, both retained seal
/// roots, and the only journal capable of reversing the architecture effects
/// after a known common-selector CAS loss.
#[allow(
    dead_code,
    reason = "C3.3 connects the exact x86 compositor while Phase 6 retains the caller-zero production origin"
)]
pub(crate) fn prepare_unpublished_protected_endpoint_bootinfo_pair_pre_common_cas_handoff_exact_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
    roots: [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    metadata: [X86ProtectedEndpointBootInfoMetadataV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
) -> Result<
    (
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
        [BootInfoSealedUnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    ),
    (
        X86ProtectedEndpointBootInfoPairHandoffRejectV1,
        [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    ),
> {
    let ready = match prepare_unpublished_protected_endpoint_bootinfo_pair_journal_ready_exact_v1(
        endpoint, roots, metadata,
    ) {
        Ok(ready) => ready,
        Err((_reason, endpoint, roots)) => {
            endpoint.rollback_endpoint_first_infallible();
            return Err((
                X86ProtectedEndpointBootInfoPairHandoffRejectV1::Preflight,
                roots,
            ));
        }
    };
    let applied = match ready.apply_pair_exact() {
        Ok(applied) => applied,
        Err((_reason, roots)) => {
            return Err((
                X86ProtectedEndpointBootInfoPairHandoffRejectV1::Terminal,
                roots,
            ));
        }
    };
    let sealed = applied.seal_pair_exact();
    let bound = match sealed.bind_pair_exact() {
        Ok(bound) => bound,
        Err((_reason, roots)) => {
            return Err((
                X86ProtectedEndpointBootInfoPairHandoffRejectV1::Terminal,
                roots,
            ));
        }
    };
    Ok(bound.into_pre_common_cas_handoff_infallible())
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> X86ProtectedEndpointBootInfoPairAppliedV1<ArchitectureOwner, ExtentOwner>
{
    #[allow(
        dead_code,
        reason = "Phase 5 exact N=2 seal remains caller-zero until the Phase 6 production origin"
    )]
    fn seal_pair_exact(
        mut self,
    ) -> X86ProtectedEndpointBootInfoPairSealedV1<ArchitectureOwner, ExtentOwner> {
        let journal = self
            .journal
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let write_receipts = self
            .write_receipts
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let roots_ref = journal
            .roots
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let authority_ref = journal
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let writes_ref = journal
            .writes
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let leaf_journals_ref = journal
            .leaf_journals
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let identities = [writes_ref[0].identity, writes_ref[1].identity];
        if write_receipts
            != [
                writes_ref[0].rendered.receipt(),
                writes_ref[1].rendered.receipt(),
            ]
            || !authority_ref.revalidate_exact([&roots_ref[0], &roots_ref[1]], identities)
            || !leaf_journals_ref[0].revalidate_exact(&writes_ref[0])
            || !leaf_journals_ref[1].revalidate_exact(&writes_ref[1])
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &writes_ref[0].physical_pages,
                writes_ref[0].content_len,
                writes_ref[0].physical_memory_offset,
                &writes_ref[0].rendered,
            )
            || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                &writes_ref[1].physical_pages,
                writes_ref[1].content_len,
                writes_ref[1].physical_memory_offset,
                &writes_ref[1].rendered,
            )
        {
            core::mem::forget(journal);
            page_table_mutation_fail_stop();
        }
        apply_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(&leaf_journals_ref[0]);
        apply_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(&leaf_journals_ref[1]);
        let first_shootdown = shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
            authority_ref,
            &leaf_journals_ref[0],
        );
        let second_shootdown = shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
            authority_ref,
            &leaf_journals_ref[1],
        );
        if !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
            &leaf_journals_ref[0],
            true,
        ) || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
            &leaf_journals_ref[1],
            true,
        ) || x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
            identities[0].root(),
            authority_ref,
            writes_ref[0].bootinfo_uva,
            writes_ref[0].content_len,
            writes_ref[0].physical_memory_offset,
        ) != writes_ref[0].rendered.post_content_digest()
            || x86_protected_endpoint_bootinfo_content_digest_infallible_v1(
                identities[1].root(),
                authority_ref,
                writes_ref[1].bootinfo_uva,
                writes_ref[1].content_len,
                writes_ref[1].physical_memory_offset,
            ) != writes_ref[1].rendered.post_content_digest()
        {
            core::mem::forget(journal);
            page_table_mutation_fail_stop();
        }
        let (roots, authority, writes, leaf_journals) = journal.into_effect_parts_infallible();
        let [first_root, second_root] = roots;
        let [first_write, second_write] = writes;
        let [first_leaf_journal, second_leaf_journal] = leaf_journals;
        let (first_sealed_root, first_rollback_write, first_leaf_journal) =
            seal_x86_protected_endpoint_bootinfo_participant_infallible_v1(
                first_root,
                first_write,
                first_leaf_journal,
                first_shootdown,
            );
        let (second_sealed_root, second_rollback_write, second_leaf_journal) =
            seal_x86_protected_endpoint_bootinfo_participant_infallible_v1(
                second_root,
                second_write,
                second_leaf_journal,
                second_shootdown,
            );
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        self.terminal = true;
        X86ProtectedEndpointBootInfoPairSealedV1 {
            endpoint: Some(endpoint),
            authority: Some(authority),
            sealed_roots: Some([first_sealed_root, second_sealed_root]),
            rollback_writes: Some([first_rollback_write, second_rollback_write]),
            leaf_journals: Some([first_leaf_journal, second_leaf_journal]),
            write_receipts: Some(write_receipts),
            terminal: false,
        }
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> X86ProtectedEndpointBootInfoPairSealedV1<ArchitectureOwner, ExtentOwner>
{
    #[allow(
        dead_code,
        reason = "Phase 5 exact N=2 bind remains caller-zero until the Phase 6 production origin"
    )]
    fn bind_pair_exact(
        mut self,
    ) -> Result<
        X86ProtectedEndpointBootInfoPairBoundV1<ArchitectureOwner, ExtentOwner>,
        (
            X86ProtectedEndpointBootInfoPairTerminalRejectV1,
            [UnpublishedPageTableRootV1; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
        ),
    > {
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let write_receipts = self
            .write_receipts
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let binding = {
            let sealed_roots = self
                .sealed_roots
                .as_ref()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            endpoint.bind_retained_bootinfo_seal_pair_exact(
                [&sealed_roots[0], &sealed_roots[1]],
                write_receipts,
            )
        };
        match binding {
            Ok(endpoint) => {
                let endpoint = endpoint
                    .bind_for_generation_cohort()
                    .unwrap_or_else(|endpoint| {
                        core::mem::forget(endpoint);
                        page_table_mutation_fail_stop()
                    });
                let authority = self
                    .authority
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let sealed_roots = self
                    .sealed_roots
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let rollback_writes = self
                    .rollback_writes
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let leaf_journals = self
                    .leaf_journals
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                self.terminal = true;
                Ok(X86ProtectedEndpointBootInfoPairBoundV1 {
                    endpoint: Some(endpoint),
                    authority: Some(authority),
                    sealed_roots: Some(sealed_roots),
                    rollback_writes: Some(rollback_writes),
                    leaf_journals: Some(leaf_journals),
                    terminal: false,
                })
            }
            Err(endpoint) => {
                let authority = self
                    .authority
                    .as_ref()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let sealed_roots = self
                    .sealed_roots
                    .as_ref()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let rollback_writes = self
                    .rollback_writes
                    .as_ref()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let leaf_journals = self
                    .leaf_journals
                    .as_ref()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let identities = [leaf_journals[0].identity, leaf_journals[1].identity];
                if !authority
                    .revalidate_exact([&sealed_roots[0].root, &sealed_roots[1].root], identities)
                    || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                        &leaf_journals[0],
                        true,
                    )
                    || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                        &leaf_journals[1],
                        true,
                    )
                    || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                        &sealed_roots[0].bootinfo_seal.physical_pages,
                        sealed_roots[0].bootinfo_seal.content_len,
                        sealed_roots[0].bootinfo_seal.physical_memory_offset,
                        &rollback_writes[0],
                    )
                    || !x86_protected_endpoint_bootinfo_postimage_matches_exact_v1(
                        &sealed_roots[1].bootinfo_seal.physical_pages,
                        sealed_roots[1].bootinfo_seal.content_len,
                        sealed_roots[1].bootinfo_seal.physical_memory_offset,
                        &rollback_writes[1],
                    )
                {
                    core::mem::forget(endpoint);
                    page_table_mutation_fail_stop();
                }
                rollback_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                    &leaf_journals[1],
                );
                rollback_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                    &leaf_journals[0],
                );
                let second_rollback_shootdown =
                    shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                        authority,
                        &leaf_journals[1],
                    );
                let first_rollback_shootdown =
                    shootdown_x86_protected_endpoint_bootinfo_leaf_journal_infallible_v1(
                        authority,
                        &leaf_journals[0],
                    );
                if second_rollback_shootdown.root() != identities[1].root()
                    || first_rollback_shootdown.root() != identities[0].root()
                    || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                        &leaf_journals[1],
                        false,
                    )
                    || !x86_protected_endpoint_bootinfo_leaf_journal_matches_state_exact_v1(
                        &leaf_journals[0],
                        false,
                    )
                {
                    core::mem::forget(endpoint);
                    page_table_mutation_fail_stop();
                }
                rollback_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
                    identities[1].root(),
                    authority,
                    &sealed_roots[1].bootinfo_seal.physical_pages,
                    sealed_roots[1].bootinfo_seal.bootinfo_uva,
                    sealed_roots[1].bootinfo_seal.content_len,
                    sealed_roots[1].bootinfo_seal.physical_memory_offset,
                    &rollback_writes[1],
                );
                rollback_x86_protected_endpoint_bootinfo_write_borrowed_infallible_v1(
                    identities[0].root(),
                    authority,
                    &sealed_roots[0].bootinfo_seal.physical_pages,
                    sealed_roots[0].bootinfo_seal.bootinfo_uva,
                    sealed_roots[0].bootinfo_seal.content_len,
                    sealed_roots[0].bootinfo_seal.physical_memory_offset,
                    &rollback_writes[0],
                );
                let sealed_roots = self
                    .sealed_roots
                    .take()
                    .unwrap_or_else(|| page_table_mutation_fail_stop());
                let [first_sealed_root, second_sealed_root] = sealed_roots;
                let BootInfoSealedUnpublishedPageTableRootV1 {
                    root: first_root,
                    bootinfo_seal: first_seal,
                } = first_sealed_root;
                let BootInfoSealedUnpublishedPageTableRootV1 {
                    root: second_root,
                    bootinfo_seal: second_seal,
                } = second_sealed_root;
                drop(first_seal);
                drop(second_seal);
                drop(
                    self.leaf_journals
                        .take()
                        .unwrap_or_else(|| page_table_mutation_fail_stop()),
                );
                drop(
                    self.rollback_writes
                        .take()
                        .unwrap_or_else(|| page_table_mutation_fail_stop()),
                );
                drop(
                    self.authority
                        .take()
                        .unwrap_or_else(|| page_table_mutation_fail_stop()),
                );
                endpoint.rollback_endpoint_first_infallible();
                self.terminal = true;
                Err((
                    X86ProtectedEndpointBootInfoPairTerminalRejectV1::SealBindingRejected,
                    [first_root, second_root],
                ))
            }
        }
    }
}

fn write_unpublished_bootinfo_segment_exact_v1(
    physical_pages: &[u64],
    content_len: usize,
    logical_offset: usize,
    bytes: &[u8],
    physical_memory_offset: VirtAddr,
) {
    let end = logical_offset
        .checked_add(bytes.len())
        .filter(|end| *end <= content_len)
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    let mut source_offset = 0usize;
    let mut cursor = logical_offset;
    while cursor < end {
        let page_index = cursor / Size4KiB::SIZE as usize;
        let in_page = cursor % Size4KiB::SIZE as usize;
        let physical_page = *physical_pages
            .get(page_index)
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let chunk_len = core::cmp::min(end - cursor, Size4KiB::SIZE as usize - in_page);
        let page_kva = phys_to_virt(physical_memory_offset, physical_page);
        let destination = unsafe {
            core::slice::from_raw_parts_mut(page_kva.as_mut_ptr::<u8>().add(in_page), chunk_len)
        };
        destination.copy_from_slice(&bytes[source_offset..source_offset + chunk_len]);
        cursor += chunk_len;
        source_offset += chunk_len;
    }
    if source_offset != bytes.len() {
        page_table_mutation_fail_stop();
    }
}

fn unpublished_bootinfo_content_digest_with_authority_v1(
    root_raw: u64,
    authority: &impl X86UnpublishedBootInfoPrevalidationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
) -> Result<abi::proof::Digest256, crate::proc::bootinfo_seal::BootInfoSealRejectV1> {
    use sha2::{Digest, Sha256};

    let page_count = exact_bootinfo_page_count_v1(content_len)
        .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange)?;
    let byte_len = u64::from(page_count)
        .checked_mul(Size4KiB::SIZE)
        .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange)?;
    if bootinfo_uva == 0
        || bootinfo_uva % Size4KiB::SIZE != 0
        || !authority.permits_bootinfo_range_exact(root_raw, bootinfo_uva, byte_len)
    {
        return Err(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange);
    }
    let root = PhysAddr::new(root_raw);
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.bootinfo-seal.content.v1\0");
    hasher.update((content_len as u64).to_le_bytes());
    let mut remaining = content_len;
    for page_index in 0..page_count {
        let va = VirtAddr::new(
            bootinfo_uva
                .checked_add(u64::from(page_index) * Size4KiB::SIZE)
                .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange)?,
        );
        let flags = get_pte_flags_at(root, va, physical_memory_offset)
            .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::MappingMismatch)?;
        if !flags.contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
            || flags.contains(PageTableFlags::HUGE_PAGE)
        {
            return Err(crate::proc::bootinfo_seal::BootInfoSealRejectV1::PermissionMismatch);
        }
        let physical = translate_addr_at(root, va, physical_memory_offset)
            .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::MappingMismatch)?;
        let page_base = physical.as_u64() & !(Size4KiB::SIZE - 1);
        let page_kva = phys_to_virt(physical_memory_offset, page_base);
        let chunk_len = core::cmp::min(remaining, Size4KiB::SIZE as usize);
        let bytes = unsafe { core::slice::from_raw_parts(page_kva.as_ptr::<u8>(), chunk_len) };
        hasher.update(bytes);
        remaining -= chunk_len;
    }
    if remaining != 0 {
        return Err(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange);
    }
    Ok(abi::proof::Digest256::from_bytes(hasher.finalize().into()))
}

pub(crate) fn unpublished_bootinfo_content_digest_v1(
    authority: &PageTableMutationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    physical_memory_offset: VirtAddr,
) -> Result<abi::proof::Digest256, crate::proc::bootinfo_seal::BootInfoSealRejectV1> {
    unpublished_bootinfo_content_digest_with_authority_v1(
        authority.root(),
        authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    )
}

fn exact_bootinfo_mapping_receipt_digest_v1(
    full_pid: u32,
    root: u64,
    root_generation: u64,
    bootinfo_uva: u64,
    page_count: u32,
    content_digest: abi::proof::Digest256,
    physical_pages: &[u64],
    first_sequence: u64,
    last_sequence: u64,
    target_cpu_bitmap: u64,
) -> abi::proof::Digest256 {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.bootinfo-seal.mapping-receipt.v1\0");
    hasher.update(full_pid.to_le_bytes());
    hasher.update(root.to_le_bytes());
    hasher.update(root_generation.to_le_bytes());
    hasher.update(bootinfo_uva.to_le_bytes());
    hasher.update(page_count.to_le_bytes());
    hasher.update(content_digest.as_bytes());
    hasher.update(first_sequence.to_le_bytes());
    hasher.update(last_sequence.to_le_bytes());
    hasher.update(target_cpu_bitmap.to_le_bytes());
    for physical in physical_pages {
        hasher.update(physical.to_le_bytes());
    }
    abi::proof::Digest256::from_bytes(hasher.finalize().into())
}

/// Seal the exact unpublished BootInfo range as 4 KiB user read-only leaves.
///
/// Every fallible identity, range, mapping, permission, allocation, and digest
/// check completes before `MapLeafTransactionV1::commit`. A contradiction
/// after that descriptor frontier is an integrity failure and fail-stops; it
/// is never returned as a retryable pre-commit rejection.
unsafe fn seal_unpublished_bootinfo_receipt_exact_v1(
    full_pid: u32,
    token: &UnpublishedPageTableRootV1,
    authority: PageTableMutationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    expected_content_digest: abi::proof::Digest256,
    physical_memory_offset: VirtAddr,
    frame_allocator: &mut SimpleFrameAllocator<'_>,
) -> Result<
    (
        crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
        abi::proof::Digest256,
        u64,
        Vec<u64>,
    ),
    crate::proc::bootinfo_seal::BootInfoSealRejectV1,
> {
    use crate::proc::bootinfo_seal::{BootInfoSealReceiptV1, BootInfoSealRejectV1};

    let root = token.root();
    let root_generation = token.root_generation();
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
        || root == 0
        || root_generation == 0
        || authority.root() != root
    {
        return Err(BootInfoSealRejectV1::InvalidIdentity);
    }
    let page_count =
        exact_bootinfo_page_count_v1(content_len).ok_or(BootInfoSealRejectV1::InvalidRange)?;
    let byte_len = u64::from(page_count)
        .checked_mul(Size4KiB::SIZE)
        .ok_or(BootInfoSealRejectV1::InvalidRange)?;
    if bootinfo_uva == 0
        || bootinfo_uva % Size4KiB::SIZE != 0
        || !authority.permits_range(bootinfo_uva, byte_len)
    {
        return Err(BootInfoSealRejectV1::InvalidRange);
    }
    let (observed_content, physical_pages, _snapshot) =
        prevalidate_unpublished_bootinfo_snapshot_v1(
            token,
            &authority,
            bootinfo_uva,
            content_len,
            physical_memory_offset,
        )?;
    if expected_content_digest.is_zero() || observed_content != expected_content_digest {
        return Err(BootInfoSealRejectV1::DigestMismatch);
    }

    let root_phys = PhysAddr::new(root);
    let mut transaction =
        MapLeafTransactionV1::new(authority, frame_allocator, page_count as usize)
            .map_err(|_| BootInfoSealRejectV1::MutationFailed)?;
    let read_only_flags =
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    for (page_index, physical_page) in physical_pages.iter().copied().enumerate() {
        let va = VirtAddr::new(
            bootinfo_uva
                .checked_add(page_index as u64 * Size4KiB::SIZE)
                .ok_or(BootInfoSealRejectV1::InvalidRange)?,
        );
        if !unsafe {
            transaction.replace_leaf(
                root_phys,
                va,
                PhysAddr::new(physical_page),
                physical_memory_offset,
                read_only_flags,
            )
        } {
            return Err(BootInfoSealRejectV1::MutationFailed);
        }
    }
    let commit = transaction.commit();
    if commit.root() != root
        || commit.page_count() != page_count
        || commit.first_sequence() == 0
        || commit.last_sequence() < commit.first_sequence()
    {
        page_table_mutation_fail_stop();
    }
    for (page_index, expected_physical) in physical_pages.iter().copied().enumerate() {
        let va = VirtAddr::new(bootinfo_uva + page_index as u64 * Size4KiB::SIZE);
        let Some(flags) = get_pte_flags_at(root_phys, va, physical_memory_offset) else {
            page_table_mutation_fail_stop();
        };
        let Some(physical) = translate_addr_at(root_phys, va, physical_memory_offset) else {
            page_table_mutation_fail_stop();
        };
        if physical.as_u64() != expected_physical
            || !flags.contains(
                PageTableFlags::PRESENT
                    | PageTableFlags::USER_ACCESSIBLE
                    | PageTableFlags::NO_EXECUTE,
            )
            || flags.contains(PageTableFlags::WRITABLE | PageTableFlags::HUGE_PAGE)
        {
            page_table_mutation_fail_stop();
        }
    }
    let sealed_content = unpublished_bootinfo_content_digest_v1(
        &commit._authority,
        bootinfo_uva,
        content_len,
        physical_memory_offset,
    )
    .unwrap_or_else(|_| page_table_mutation_fail_stop());
    if sealed_content != expected_content_digest {
        page_table_mutation_fail_stop();
    }
    let mapping_receipt_digest = exact_bootinfo_mapping_receipt_digest_v1(
        full_pid,
        root,
        root_generation,
        bootinfo_uva,
        page_count,
        sealed_content,
        &physical_pages,
        commit.first_sequence(),
        commit.last_sequence(),
        commit.target_cpu_bitmap(),
    );
    let shootdown_sequence = commit.last_sequence();
    let receipt = BootInfoSealReceiptV1::try_new(
        full_pid,
        root,
        root_generation,
        bootinfo_uva,
        page_count,
        sealed_content,
        mapping_receipt_digest,
        shootdown_sequence,
    )
    .unwrap_or_else(|_| page_table_mutation_fail_stop());
    Ok((
        receipt,
        mapping_receipt_digest,
        shootdown_sequence,
        physical_pages,
    ))
}

pub(crate) unsafe fn seal_unpublished_bootinfo_exact_v1(
    full_pid: u32,
    token: UnpublishedPageTableRootV1,
    authority: PageTableMutationAuthorityV1,
    bootinfo_uva: u64,
    content_len: usize,
    expected_content_digest: abi::proof::Digest256,
    physical_memory_offset: VirtAddr,
    frame_allocator: &mut SimpleFrameAllocator<'_>,
) -> Result<
    BootInfoSealedUnpublishedPageTableRootV1,
    (
        crate::proc::bootinfo_seal::BootInfoSealRejectV1,
        UnpublishedPageTableRootV1,
    ),
> {
    if bootinfo_uva != crate::arch::x86_64::usermode::BOOTINFO_UVA {
        return Err((
            crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange,
            token,
        ));
    }
    if content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
        return Err((
            crate::proc::bootinfo_seal::BootInfoSealRejectV1::StructuralInvalid,
            token,
        ));
    }
    let page_count = match exact_bootinfo_page_count_v1(content_len) {
        Some(page_count) => page_count,
        None => {
            return Err((
                crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange,
                token,
            ));
        }
    };
    let (receipt, mapping_receipt_digest, shootdown_sequence, physical_pages) = match unsafe {
        seal_unpublished_bootinfo_receipt_exact_v1(
            full_pid,
            &token,
            authority,
            bootinfo_uva,
            content_len,
            expected_content_digest,
            physical_memory_offset,
            frame_allocator,
        )
    } {
        Ok(receipt) => receipt,
        Err(error) => return Err((error, token)),
    };
    Ok(BootInfoSealedUnpublishedPageTableRootV1 {
        root: token,
        bootinfo_seal: BootInfoSealCustodyV1 {
            receipt,
            bootinfo_uva,
            page_count,
            content_len,
            content_digest: expected_content_digest,
            mapping_receipt_digest,
            shootdown_sequence,
            physical_pages,
            physical_memory_offset,
        },
    })
}

#[must_use = "TLB shootdown receipt must remain coupled to page-table publication"]
pub struct TlbShootdownReceiptV1 {
    root: u64,
    first_sequence: u64,
    last_sequence: u64,
    target_cpu_bitmap: u64,
    page_count: u32,
}

impl TlbShootdownReceiptV1 {
    pub const fn root(&self) -> u64 {
        self.root
    }

    pub const fn first_sequence(&self) -> u64 {
        self.first_sequence
    }

    pub const fn last_sequence(&self) -> u64 {
        self.last_sequence
    }

    pub const fn target_cpu_bitmap(&self) -> u64 {
        self.target_cpu_bitmap
    }

    pub const fn page_count(&self) -> u32 {
        self.page_count
    }
}

/// Committed page-table publication plus the exact mutation authority that
/// produced it. Holding this value keeps MappingLease and the global writer
/// lane pinned through coupled owner publication or backing-frame reclaim.
#[must_use = "committed page-table custody must cover coupled publication and reclaim"]
pub struct PageTableMutationCommitV1 {
    _authority: PageTableMutationAuthorityV1,
    receipt: TlbShootdownReceiptV1,
}

impl PageTableMutationCommitV1 {
    pub const fn root(&self) -> u64 {
        self.receipt.root()
    }

    pub const fn first_sequence(&self) -> u64 {
        self.receipt.first_sequence()
    }

    pub const fn last_sequence(&self) -> u64 {
        self.receipt.last_sequence()
    }

    pub const fn target_cpu_bitmap(&self) -> u64 {
        self.receipt.target_cpu_bitmap()
    }

    pub const fn page_count(&self) -> u32 {
        self.receipt.page_count()
    }
}

#[cold]
#[track_caller]
fn page_table_mutation_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PagingStopReason::X86PageTableMutation,
        &[],
    );
}

fn next_tlb_shootdown_sequence() -> u64 {
    TLB_SHOOTDOWN_SEQUENCE
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |sequence| {
            sequence.checked_add(1)
        })
        .map(|sequence| sequence + 1)
        .unwrap_or_else(|_| page_table_mutation_fail_stop())
}

fn flush_page_for_scope(root: u64, vaddr: VirtAddr, shared_kernel_mapping: bool) {
    use x86_64::registers::control::Cr3;
    if shared_kernel_mapping || Cr3::read().0.start_address().as_u64() == root {
        x86_64::instructions::tlb::flush(vaddr);
    }
}

fn flush_context_for_scope(root: u64, shared_kernel_mapping: bool) {
    use x86_64::registers::control::{Cr3, Cr4, Cr4Flags};
    if !shared_kernel_mapping && Cr3::read().0.start_address().as_u64() != root {
        return;
    }
    x86_64::instructions::interrupts::without_interrupts(|| {
        let flags = Cr4::read();
        if flags.contains(Cr4Flags::PAGE_GLOBAL) {
            unsafe {
                Cr4::write(flags - Cr4Flags::PAGE_GLOBAL);
                Cr4::write(flags);
            }
        } else {
            x86_64::instructions::tlb::flush_all();
        }
    });
}

fn shootdown(root: u64, vaddr: VirtAddr, scope: u64) -> (u64, u64) {
    let sequence = next_tlb_shootdown_sequence();
    let topology_guard = crate::arch::x86_64::cpu::online_cpu_topology_read_v1();
    let topology = topology_guard.snapshot();
    let target_bitmap = topology.bitmap;
    let current_slot = crate::arch::x86_64::cpu::current_topology_slot_v1()
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    for slot in 0..crate::arch::x86_64::cpu::MAX_CORE {
        if target_bitmap & (1u64 << slot) == 0 {
            continue;
        }
        if slot == current_slot {
            if scope & 2 != 0 {
                flush_context_for_scope(root, scope & 1 != 0);
            } else {
                flush_page_for_scope(root, vaddr, scope & 1 != 0);
            }
            continue;
        }
        let apic_id = topology
            .apic_id_for_online_slot(slot)
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        TLB_SHOOTDOWN_ROOT[slot].store(root, Ordering::Relaxed);
        TLB_SHOOTDOWN_VADDR[slot].store(vaddr.as_u64(), Ordering::Relaxed);
        TLB_SHOOTDOWN_SCOPE[slot].store(scope, Ordering::Relaxed);
        TLB_SHOOTDOWN_REQUEST[slot].store(sequence, Ordering::Release);
        crate::arch::x86_64::lapic::fixed_ipi(
            apic_id,
            crate::arch::x86_64::interrupts::InterruptIndex::Doorbell.as_u8(),
        );
    }
    for slot in 0..crate::arch::x86_64::cpu::MAX_CORE {
        if slot == current_slot || target_bitmap & (1u64 << slot) == 0 {
            continue;
        }
        while TLB_SHOOTDOWN_ACK[slot].load(Ordering::Acquire) != sequence {
            core::hint::spin_loop();
        }
    }
    // Do not permit AP topology mutation until every exact destination ACKs.
    drop(topology_guard);
    (sequence, target_bitmap)
}

fn shootdown_page(root: u64, vaddr: VirtAddr, shared_kernel_mapping: bool) -> (u64, u64) {
    shootdown(root, vaddr, u64::from(shared_kernel_mapping))
}

fn shootdown_context(root: u64, shared_kernel_mapping: bool) -> (u64, u64) {
    shootdown(root, VirtAddr::new(0), 2 | u64::from(shared_kernel_mapping))
}

pub(crate) fn service_pending_tlb_shootdown_for_current_core() {
    let slot = crate::arch::x86_64::cpu::current_topology_slot_v1()
        .unwrap_or_else(|| page_table_mutation_fail_stop());
    let request = TLB_SHOOTDOWN_REQUEST[slot].load(Ordering::Acquire);
    if request == 0 || TLB_SHOOTDOWN_ACK[slot].load(Ordering::Acquire) == request {
        return;
    }
    let root = TLB_SHOOTDOWN_ROOT[slot].load(Ordering::Relaxed);
    let vaddr = VirtAddr::new_truncate(TLB_SHOOTDOWN_VADDR[slot].load(Ordering::Relaxed));
    let scope = TLB_SHOOTDOWN_SCOPE[slot].load(Ordering::Relaxed);
    if scope & 2 != 0 {
        flush_context_for_scope(root, scope & 1 != 0);
    } else {
        flush_page_for_scope(root, vaddr, scope & 1 != 0);
    }
    TLB_SHOOTDOWN_ACK[slot].store(request, Ordering::Release);
}

/// IA32_PAT を初期化し、WC(Write-Combining) を有効にする
/// 既定のエンコーディングを以下に変更:
///  - PAT[0] = WB (0)
///  - PAT[1] = WC (1)
///  - PAT[2] = WT (4)
///  - PAT[3] = UC- (2)
///  - PAT[4] = WB (0)
///  - PAT[5] = WC (1)
///  - PAT[6] = WT (4)
///  - PAT[7] = UC  (3)
pub unsafe fn init_pat_wc() {
    unsafe {
        use x86_64::registers::model_specific::Msr;
        const IA32_PAT: u32 = 0x277;

        // PATエンコード: 8エントリ、各1バイト
        // 0: WB(0), 1: WC(1), 2: WT(4), 3: UC-(2), 4: WB(0), 5: WC(1), 6: WT(4), 7: UC(3)
        let pat: u64 = 0x03 << 56 | // PAT7 = UC
        0x04 << 48 | // PAT6 = WT
        0x01 << 40 | // PAT5 = WC
        0x00 << 32 | // PAT4 = WB
        0x02 << 24 | // PAT3 = UC-
        0x04 << 16 | // PAT2 = WT
        0x01 << 8  | // PAT1 = WC
        0x00; // PAT0 = WB

        let mut msr = Msr::new(IA32_PAT);
        msr.write(pat);
    }
}

pub(crate) fn kernel_framebuffer_flags() -> PageTableFlags {
    PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::WRITE_THROUGH
        | PageTableFlags::NO_EXECUTE
}

/// 新しいOffsetPageTableを初期化します。
/// これは将来の動的メモリ割り当てのために使用され、
/// 既存のブートローダによるマッピングには干渉しません。
///
/// # Safety
/// この関数は非常に危険です。呼び出し元は以下を保証する必要があります：
/// - 渡された`physical_memory_offset`が正しく物理メモリ全体をマップしていること
/// - この関数は一度だけ呼び出されること
pub fn init(physical_memory_offset: VirtAddr) -> OffsetPageTable<'static> {
    unsafe {
        let level_4_table = active_level_4_table(physical_memory_offset);
        OffsetPageTable::new(level_4_table, physical_memory_offset)
    }
}

/// 物理メモリオフセットと物理アドレスの和から安全にカノニカルな仮想アドレスを作る
#[inline]
pub fn phys_to_virt(physical_memory_offset: VirtAddr, phys: u64) -> VirtAddr {
    // Guard: detect if a canonical high virtual address is mistakenly passed as `phys`.
    // Canonical high VAs have the upper 16 bits set (0xFFFF...). Physical addresses should not.
    if (phys & 0xFFFF_0000_0000_0000u64) != 0 {
        crate::serial_println!(
            "[GUARD] phys_to_virt suspicious phys=0x{:x} (looks like VA) phys_off=0x{:x}",
            phys,
            physical_memory_offset.as_u64()
        );
    }
    // 上位ビットが壊れていても強制的にカノニカル化する
    VirtAddr::new_truncate(physical_memory_offset.as_u64().wrapping_add(phys))
}

/// 現在アクティブなレベル4テーブルへの可変参照を返します。
///
/// # Safety
/// この関数は非常に危険です。呼び出し元は以下を保証する必要があります：
/// - 渡された`physical_memory_offset`が正しく物理メモリ全体をマップしていること
pub(crate) unsafe fn active_level_4_table(
    physical_memory_offset: VirtAddr,
) -> &'static mut PageTable {
    unsafe {
        use x86_64::registers::control::Cr3;

        let (level_4_table_frame, _) = Cr3::read();
        let phys = level_4_table_frame.start_address();
        let virt = phys_to_virt(physical_memory_offset, phys.as_u64());

        let page_table_ptr: *mut PageTable = virt.as_mut_ptr();
        &mut *page_table_ptr
    }
}

/// 新しいページをフレームにマップします。
/// この関数は動的メモリ割り当てにのみ使用し、
/// 既存のカーネルセグメントやブートローダのマッピングには使用しません。
///
/// # Safety
/// この関数は非常に危険です。呼び出し元は以下を保証する必要があります：
/// - 渡されたフレームが未使用であること（既存マッピングの場合を除く）
/// - マッピング先のアドレスが既存のカーネルセグメントと重複していないこと
pub(crate) unsafe fn map_page(
    authority: &PageTableMutationAuthorityV1,
    mapper_root: u64,
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<TlbShootdownReceiptV1, MapToError<Size4KiB>> {
    if authority.root() != mapper_root
        || !authority.permits_range(page.start_address().as_u64(), Size4KiB::SIZE)
        || !existing_upper_path_allows_leaf_flags(
            PhysAddr::new(mapper_root),
            page.start_address(),
            flags,
        )
    {
        return Err(MapToError::ParentEntryHugePage);
    }
    match replace_present_leaf_guarded(authority, page.start_address(), frame, flags) {
        ExactLeafReplaceOutcomeV1::Replaced(receipt) => return Ok(receipt),
        ExactLeafReplaceOutcomeV1::Absent => {}
        ExactLeafReplaceOutcomeV1::Rejected => return Err(MapToError::ParentEntryHugePage),
    }
    let mut upper_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    if flags.contains(PageTableFlags::USER_ACCESSIBLE) {
        upper_flags |= PageTableFlags::USER_ACCESSIBLE;
    }
    let flush = unsafe {
        mapper.map_to_with_table_flags(page, frame, flags, upper_flags, frame_allocator)?
    };
    flush.ignore();
    Ok(authority.shootdown_page(page.start_address()))
}

enum ExactLeafReplaceOutcomeV1 {
    Replaced(TlbShootdownReceiptV1),
    Absent,
    Rejected,
}

fn replace_present_leaf_guarded(
    authority: &PageTableMutationAuthorityV1,
    addr: VirtAddr,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
) -> ExactLeafReplaceOutcomeV1 {
    use x86_64::structures::paging::page_table::FrameError;
    let physical_memory_offset = boot_physical_window();
    let mut table_frame = PhysFrame::containing_address(PhysAddr::new(authority.root()));
    let indexes = [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ];
    for (level, index) in indexes.into_iter().enumerate() {
        let table_virt = phys_to_virt(physical_memory_offset, table_frame.start_address().as_u64());
        let table = unsafe { &mut *table_virt.as_mut_ptr::<PageTable>() };
        let entry = &mut table[index];
        if level == 3 {
            if !entry.flags().contains(PageTableFlags::PRESENT) {
                return ExactLeafReplaceOutcomeV1::Absent;
            }
            entry.set_addr(frame.start_address(), flags | PageTableFlags::PRESENT);
            return ExactLeafReplaceOutcomeV1::Replaced(authority.shootdown_page(addr));
        }
        table_frame = match entry.frame() {
            Ok(next) => {
                if flags.contains(PageTableFlags::USER_ACCESSIBLE)
                    && !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE)
                {
                    return ExactLeafReplaceOutcomeV1::Rejected;
                }
                next
            }
            Err(FrameError::FrameNotPresent) => return ExactLeafReplaceOutcomeV1::Absent,
            Err(FrameError::HugeFrame) => return ExactLeafReplaceOutcomeV1::Rejected,
        };
    }
    ExactLeafReplaceOutcomeV1::Rejected
}

/// Replaces only the flags of one present 4 KiB leaf under an already-held
/// mutation authority. Existing upper tables must already permit USER access;
/// this helper never broadens an entire subtree after publication.
pub(crate) fn update_leaf_flags_guarded(
    authority: &PageTableMutationAuthorityV1,
    addr: VirtAddr,
    flags: PageTableFlags,
    physical_memory_offset: VirtAddr,
) -> Option<TlbShootdownReceiptV1> {
    use x86_64::structures::paging::page_table::FrameError;
    if !authority.permits_range(addr.as_u64(), Size4KiB::SIZE)
        || !existing_upper_path_allows_leaf_flags(PhysAddr::new(authority.root()), addr, flags)
    {
        return None;
    }
    let mut frame = PhysFrame::containing_address(PhysAddr::new(authority.root()));
    for (level, index) in [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ]
    .into_iter()
    .enumerate()
    {
        let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table = unsafe { &mut *table_virt.as_mut_ptr::<PageTable>() };
        let entry = &mut table[index];
        if level == 3 {
            if !entry.flags().contains(PageTableFlags::PRESENT) {
                return None;
            }
            entry.set_flags(flags | PageTableFlags::PRESENT);
            return Some(authority.shootdown_page(addr));
        }
        frame = match entry.frame() {
            Ok(next) => next,
            Err(FrameError::FrameNotPresent) | Err(FrameError::HugeFrame) => return None,
        };
    }
    None
}

/// Returns leaf flags only when every level of the exact 4 KiB path is present
/// and user-accessible. This is a read-only validation helper; it never repairs
/// upper permissions as a side effect.
pub(crate) fn user_accessible_leaf_flags_at(
    pml4_phys: PhysAddr,
    addr: VirtAddr,
    physical_memory_offset: VirtAddr,
) -> Option<PageTableFlags> {
    use x86_64::structures::paging::page_table::FrameError;
    let mut frame = PhysFrame::containing_address(pml4_phys);
    for (level, index) in [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ]
    .into_iter()
    .enumerate()
    {
        let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table = unsafe { &*table_virt.as_ptr::<PageTable>() };
        let entry = &table[index];
        let flags = entry.flags();
        if !flags.contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE) {
            return None;
        }
        if level == 3 {
            return Some(flags);
        }
        frame = match entry.frame() {
            Ok(next) => next,
            Err(FrameError::FrameNotPresent) | Err(FrameError::HugeFrame) => return None,
        };
    }
    None
}

// Heap page tables must be walked before the heap-backed BootInfo copy exists.
static BOOT_PHYSICAL_WINDOW: spin::Once<VirtAddr> = spin::Once::new();

pub(crate) fn install_boot_physical_window(offset: VirtAddr) {
    assert_eq!(*BOOT_PHYSICAL_WINDOW.call_once(|| offset), offset);
}

fn boot_physical_window() -> VirtAddr {
    *BOOT_PHYSICAL_WINDOW
        .get()
        .expect("boot physical window must precede paging")
}

fn existing_upper_path_allows_leaf_flags(
    root: PhysAddr,
    addr: VirtAddr,
    leaf_flags: PageTableFlags,
) -> bool {
    use x86_64::structures::paging::page_table::FrameError;
    let physical_memory_offset = boot_physical_window();
    let mut frame = PhysFrame::containing_address(root);
    for index in [addr.p4_index(), addr.p3_index(), addr.p2_index()] {
        let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table = unsafe { &*table_virt.as_ptr::<PageTable>() };
        let entry = &table[index];
        match entry.frame() {
            Ok(next) => {
                if leaf_flags.contains(PageTableFlags::USER_ACCESSIBLE)
                    && !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE)
                {
                    return false;
                }
                frame = next;
            }
            Err(FrameError::FrameNotPresent) => return true,
            Err(FrameError::HugeFrame) => return false,
        }
    }
    true
}

/// 物理フレームを仮想アドレスに変換します。
/// これは読み取り専用の操作で、既存マッピングには影響しません。
pub fn translate_addr(addr: VirtAddr, _physical_memory_offset: VirtAddr) -> Option<PhysAddr> {
    use x86_64::PhysAddr;
    use x86_64::registers::control::Cr3;
    use x86_64::structures::paging::page_table::FrameError;

    // 強制的にグローバルの物理メモリオフセットに合わせる（不一致起因のPFを避ける）
    let physical_memory_offset = boot_physical_window();

    let (level_4_table_frame, _) = Cr3::read();

    let table_indexes = [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ];
    let mut frame = level_4_table_frame;

    // ページテーブルを辿って物理アドレスを見つける
    for (level, &index) in table_indexes.iter().enumerate() {
        let virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table_ptr: *const PageTable = virt.as_ptr();
        let table = unsafe { &*table_ptr };

        let entry = &table[index];
        frame = match entry.frame() {
            Ok(frame) => frame,
            Err(FrameError::FrameNotPresent) => return None,
            Err(FrameError::HugeFrame) => {
                // Handle huge pages by computing physical address directly.
                let base = entry.addr().as_u64();
                let size = match level {
                    1 => 1u64 << 30, // 1 GiB page at P3 level
                    2 => 1u64 << 21, // 2 MiB page at P2 level
                    _ => return None,
                };
                let phys = (base & !(size - 1)).wrapping_add(addr.as_u64() & (size - 1));
                return Some(PhysAddr::new(phys));
            }
        };
    }

    Some(frame.start_address() + u64::from(addr.page_offset()))
}

/// 指定したPML4物理アドレスから仮想アドレスを物理に解決する（CR3に依存しない）
pub fn translate_addr_at(
    pml4_phys: PhysAddr,
    addr: VirtAddr,
    _physical_memory_offset: VirtAddr,
) -> Option<PhysAddr> {
    use x86_64::PhysAddr;
    use x86_64::structures::paging::page_table::FrameError;
    // 強制的にグローバルの物理メモリオフセットに合わせる
    let physical_memory_offset = boot_physical_window();
    let mut frame = PhysFrame::containing_address(pml4_phys);

    let table_indexes = [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ];

    for (level, &index) in table_indexes.iter().enumerate() {
        let virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table_ptr: *const PageTable = virt.as_ptr();
        let table = unsafe { &*table_ptr };

        let entry = &table[index];
        frame = match entry.frame() {
            Ok(f) => f,
            Err(FrameError::FrameNotPresent) => return None,
            Err(FrameError::HugeFrame) => {
                let base = entry.addr().as_u64();
                let size = match level {
                    1 => 1u64 << 30,
                    2 => 1u64 << 21,
                    _ => return None,
                };
                let phys = (base & !(size - 1)).wrapping_add(addr.as_u64() & (size - 1));
                return Some(PhysAddr::new(phys));
            }
        };
    }

    Some(frame.start_address() + u64::from(addr.page_offset()))
}

const USER_CANONICAL_END_EXCLUSIVE: u64 = 0x0000_8000_0000_0000;

fn checked_user_copy_range(start: u64, len: usize) -> Option<(u64, u64)> {
    if len == 0 {
        return (start < USER_CANONICAL_END_EXCLUSIVE).then_some((start, start));
    }
    if start >= USER_CANONICAL_END_EXCLUSIVE {
        return None;
    }
    let end = start.checked_add(u64::try_from(len).ok()?)?;
    (end <= USER_CANONICAL_END_EXCLUSIVE).then_some((start, end))
}

/// Resolve one user address while enforcing the effective protection of every
/// page-table level.  `translate_addr_at` is intentionally a generic physical
/// walk and therefore cannot be used as a user-copy authorization check.
fn translate_user_addr_at_checked(
    pml4_phys: PhysAddr,
    addr: u64,
    physical_memory_offset: VirtAddr,
    write: bool,
) -> Option<PhysAddr> {
    use x86_64::structures::paging::page_table::FrameError;

    if addr >= USER_CANONICAL_END_EXCLUSIVE {
        return None;
    }
    let addr = VirtAddr::try_new(addr).ok()?;
    let mut frame = PhysFrame::containing_address(pml4_phys);
    for (level, index) in [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ]
    .into_iter()
    .enumerate()
    {
        let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table = unsafe { &*table_virt.as_ptr::<PageTable>() };
        let entry = &table[index];
        let flags = entry.flags();
        if !flags.contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
            || (write && !flags.contains(PageTableFlags::WRITABLE))
        {
            return None;
        }
        match entry.frame() {
            Ok(next) => frame = next,
            Err(FrameError::FrameNotPresent) => return None,
            Err(FrameError::HugeFrame) => {
                let size = match level {
                    1 => 1u64 << 30,
                    2 => 1u64 << 21,
                    _ => return None,
                };
                let base = entry.addr().as_u64() & !(size - 1);
                return base
                    .checked_add(addr.as_u64() & (size - 1))
                    .map(PhysAddr::new);
            }
        }
    }
    Some(frame.start_address() + u64::from(addr.page_offset()))
}

fn pin_live_user_copy_root(root: PhysAddr) -> Option<LivePageTableRootIdentityPinV1> {
    let expected = root.as_u64();
    for index in 0..crate::proc::MAX_ENVS {
        let Some((pid, observed, _incarnation)) = LIVE_PAGE_TABLE_ROOT_IDENTITIES.observe(index)
        else {
            continue;
        };
        if observed != expected {
            continue;
        }
        let pin = pin_live_page_table_root_identity_v1(pid)?;
        if pin.root() == expected && pin.revalidate() {
            return Some(pin);
        }
    }
    None
}

fn validate_user_copy_span_locked(
    root: PhysAddr,
    start: u64,
    len: usize,
    physical_memory_offset: VirtAddr,
    write: bool,
) -> Option<(u64, u64)> {
    let (start, end) = checked_user_copy_range(start, len)?;
    let mut cursor = start;
    while cursor < end {
        translate_user_addr_at_checked(root, cursor, physical_memory_offset, write)?;
        let page_end = (cursor & !0xfff).checked_add(Size4KiB::SIZE)?;
        cursor = core::cmp::min(page_end, end);
    }
    Some((start, end))
}

#[must_use = "prepared user-copy custody must cover the complete copy pass"]
struct UserCopyAddressCustodyV1 {
    root: PhysAddr,
    physical_memory_offset: VirtAddr,
    start: u64,
    len: usize,
    write: bool,
    _writer: MutexGuard<'static, ()>,
    _mapping: crate::memory::mapping_lease::AddressSpaceMutationGuard,
    _root_pin: LivePageTableRootIdentityPinV1,
}

impl UserCopyAddressCustodyV1 {
    fn capture(
        root: PhysAddr,
        physical_memory_offset: VirtAddr,
        base_uva: usize,
        offset: usize,
        len: usize,
        write: bool,
    ) -> Result<Self, ()> {
        let start = base_uva.checked_add(offset).ok_or(())? as u64;
        checked_user_copy_range(start, len).ok_or(())?;
        let root_pin = pin_live_user_copy_root(root).ok_or(())?;
        let len_u64 = u64::try_from(len).map_err(|_| ())?;
        let mapping = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            root.as_u64(),
            &[(start, len_u64)],
        )
        .map_err(|_| ())?;
        let writer = PAGE_TABLE_MUTATION_LOCK.lock();
        if root_pin.root() != root.as_u64() || !root_pin.revalidate() {
            return Err(());
        }
        validate_user_copy_span_locked(root, start, len, physical_memory_offset, write).ok_or(())?;
        Ok(Self {
            root,
            physical_memory_offset,
            start,
            len,
            write,
            _writer: writer,
            _mapping: mapping,
            _root_pin: root_pin,
        })
    }

    fn copy_from_user(&self, out: &mut [u8]) -> Result<(), ()> {
        if self.write || out.len() != self.len {
            return Err(());
        }
        let mut copied = 0usize;
        while copied < out.len() {
            let addr = self.start.checked_add(copied as u64).ok_or(())?;
            let pa =
                translate_user_addr_at_checked(self.root, addr, self.physical_memory_offset, false)
                    .ok_or(())?;
            let page_offset = (addr & 0xfff) as usize;
            let chunk = core::cmp::min(out.len() - copied, 0x1000usize - page_offset);
            let kva = phys_to_virt(self.physical_memory_offset, pa.as_u64());
            unsafe {
                core::ptr::copy_nonoverlapping(
                    kva.as_ptr::<u8>(),
                    out.as_mut_ptr().add(copied),
                    chunk,
                );
            }
            copied = copied.checked_add(chunk).ok_or(())?;
        }
        Ok(())
    }

    fn copy_to_user(&self, bytes: &[u8]) -> Result<(), ()> {
        if !self.write || bytes.len() != self.len {
            return Err(());
        }
        let mut copied = 0usize;
        while copied < bytes.len() {
            let addr = self.start.checked_add(copied as u64).ok_or(())?;
            let pa =
                translate_user_addr_at_checked(self.root, addr, self.physical_memory_offset, true)
                    .ok_or(())?;
            let page_offset = (addr & 0xfff) as usize;
            let chunk = core::cmp::min(bytes.len() - copied, 0x1000usize - page_offset);
            let kva = phys_to_virt(self.physical_memory_offset, pa.as_u64());
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add(copied),
                    kva.as_mut_ptr::<u8>(),
                    chunk,
                );
            }
            copied = copied.checked_add(chunk).ok_or(())?;
        }
        Ok(())
    }
}

/// Preflight and retain one exact writable user span.  Syscalls that stage
/// other authority after validating their output use this owner to make the
/// eventual copy a no-fault, no-remap operation.
#[must_use = "prepared user output must remain live until copyout completes"]
pub(crate) struct PreparedUserWriteV1(UserCopyAddressCustodyV1);

impl PreparedUserWriteV1 {
    pub(crate) fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
        self.0.copy_to_user(bytes)
    }
}

pub(crate) fn prepare_user_write_at_checked(
    root: PhysAddr,
    physical_memory_offset: VirtAddr,
    dst_uva: usize,
    len: usize,
) -> Result<PreparedUserWriteV1, ()> {
    if len == 0 {
        return Err(());
    }
    UserCopyAddressCustodyV1::capture(root, physical_memory_offset, dst_uva, 0, len, true)
        .map(PreparedUserWriteV1)
}

/// Copy from one exact live user root.  The live-root pin excludes retirement
/// and the global page-table writer lane excludes mapping drift between the
/// complete permission preflight and the copy pass.
pub(crate) fn copy_bytes_from_user_at_checked(
    root: PhysAddr,
    physical_memory_offset: VirtAddr,
    src_uva: usize,
    offset: usize,
    out: &mut [u8],
) -> Result<(), ()> {
    if out.is_empty() {
        return Ok(());
    }
    UserCopyAddressCustodyV1::capture(
        root,
        physical_memory_offset,
        src_uva,
        offset,
        out.len(),
        false,
    )?
    .copy_from_user(out)
}

/// Copy to one exact live user root under the same pin and writer exclusion as
/// the read path.  The full writable span is checked before the first byte is
/// changed, so an invalid later page cannot cause a partial publication.
pub(crate) fn copy_bytes_to_user_at_checked(
    root: PhysAddr,
    physical_memory_offset: VirtAddr,
    dst_uva: usize,
    offset: usize,
    bytes: &[u8],
) -> Result<(), ()> {
    if bytes.is_empty() {
        return Ok(());
    }
    UserCopyAddressCustodyV1::capture(
        root,
        physical_memory_offset,
        dst_uva,
        offset,
        bytes.len(),
        true,
    )?
    .copy_to_user(bytes)
}

/// 指定したPML4物理アドレスからPTEフラグを取得する（CR3に依存しない）
pub fn get_pte_flags_at(
    pml4_phys: PhysAddr,
    addr: VirtAddr,
    _physical_memory_offset: VirtAddr,
) -> Option<PageTableFlags> {
    use x86_64::structures::paging::page_table::FrameError;
    let physical_memory_offset = boot_physical_window();
    let mut frame = PhysFrame::containing_address(pml4_phys);
    let table_indexes = [
        addr.p4_index(),
        addr.p3_index(),
        addr.p2_index(),
        addr.p1_index(),
    ];

    for (depth, &index) in table_indexes.iter().enumerate() {
        let virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
        let table_ptr: *const PageTable = virt.as_ptr();
        let table = unsafe { &*table_ptr };

        let entry = &table[index];
        if depth == 3 {
            return Some(entry.flags());
        }

        frame = match entry.frame() {
            Ok(f) => f,
            Err(FrameError::FrameNotPresent) => return None,
            Err(FrameError::HugeFrame) => return Some(entry.flags()),
        };
    }
    None
}

/// 指定したPML4配下で、与えた仮想アドレスのleaf PTEにPresentビットを立てる（他のビットは維持）
pub unsafe fn ensure_present_leaf_at(
    authority: &PageTableMutationAuthorityV1,
    pml4_phys: PhysAddr,
    addr: VirtAddr,
    physical_memory_offset: VirtAddr,
) -> bool {
    if authority.root() != pml4_phys.as_u64()
        || !authority.permits_range(addr.as_u64(), Size4KiB::SIZE)
    {
        return false;
    }
    unsafe {
        use x86_64::structures::paging::page_table::FrameError;
        let mut frame = PhysFrame::containing_address(pml4_phys);
        let idx = [
            addr.p4_index(),
            addr.p3_index(),
            addr.p2_index(),
            addr.p1_index(),
        ];

        for (level, &i) in idx.iter().enumerate() {
            let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
            let table: &mut PageTable = &mut *table_virt.as_mut_ptr();
            let entry = &mut table[i];
            if level == 3 {
                let mut flags = entry.flags();
                if !flags.contains(PageTableFlags::PRESENT) {
                    flags |= PageTableFlags::PRESENT;
                    entry.set_flags(flags);
                }
                let _shootdown = authority.shootdown_page(addr);
                return true;
            }
            match entry.frame() {
                Ok(f) => frame = f,
                Err(FrameError::FrameNotPresent) | Err(FrameError::HugeFrame) => return false,
            }
        }
        false
    }
}

/// Manually map a single 4KiB leaf at `addr` in the page tables rooted at `pml4_phys`
/// to the given physical `frame_phys`, creating intermediate page tables as needed.
/// Flags must include at least PRESENT; USER_ACCESSIBLE is propagated on upper levels.
/// Returns true on success.
pub unsafe fn map_leaf_to_frame_for_pid_v1(
    pid: u32,
    pml4_phys: PhysAddr,
    addr: VirtAddr,
    frame_phys: PhysAddr,
    physical_memory_offset: VirtAddr,
    flags: PageTableFlags,
) -> bool {
    let Ok(authority) =
        acquire_live_page_table_mutation_authority_v1(pid, &[(addr.as_u64(), Size4KiB::SIZE)])
    else {
        return false;
    };
    if authority.root() != pml4_phys.as_u64() {
        return false;
    }
    let mut allocator = crate::FRAME_ALLOCATOR.lock();
    let Some(frame_allocator) = allocator.as_mut() else {
        return false;
    };
    let Ok(mut transaction) = MapLeafTransactionV1::new(authority, frame_allocator, 1) else {
        return false;
    };
    if !unsafe {
        transaction.replace_leaf(pml4_phys, addr, frame_phys, physical_memory_offset, flags)
    } {
        return false;
    }
    let receipt = transaction.commit();
    receipt.root() == pml4_phys.as_u64()
        && receipt.page_count() == 1
        && receipt.first_sequence() != 0
        && receipt.first_sequence() == receipt.last_sequence()
}

#[derive(Clone, Copy)]
#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint descriptor rollback before the atomic Phase 6 construction origin"
)]
struct X86ProtectedEndpointMappingJournalEntryV1 {
    entry: *mut PageTableEntry,
    original_addr: PhysAddr,
    original_flags: PageTableFlags,
    mapped_addr: PhysAddr,
    mapped_flags: PageTableFlags,
    leaf_vaddr: Option<VirtAddr>,
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint descriptor rollback before the atomic Phase 6 construction origin"
)]
impl X86ProtectedEndpointMappingJournalEntryV1 {
    unsafe fn remains_mapped_exact(&self) -> bool {
        let entry = unsafe { &*self.entry };
        let hardware_mutable = PageTableFlags::ACCESSED | PageTableFlags::DIRTY;
        entry.addr() == self.mapped_addr
            && entry.flags() & !hardware_mutable == self.mapped_flags & !hardware_mutable
    }
}

/// Exact reversible descriptor custody for one target of a protected endpoint.
///
/// Endpoint data allocations are owned by
/// `ProtectedEndpointExtentAllocationOwnerV1`; child translation-table frames
/// are absorbed into the unpublished generation root through
/// `UnpublishedTrackingFrameAllocatorV1`. This journal therefore owns only the
/// descriptor rollback sequence and never becomes frame-return authority.
#[must_use = "protected endpoint mappings must remain in exact journal custody"]
#[allow(
    dead_code,
    reason = "Phase 5 stages x86 endpoint mapping journal custody before the atomic Phase 6 construction origin"
)]
pub(crate) struct X86ProtectedEndpointUnpublishedMappingJournalV1 {
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    mutations: Vec<X86ProtectedEndpointMappingJournalEntryV1>,
    final_shootdown_sequence: u64,
    active: bool,
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint range validation before the atomic Phase 6 construction origin"
)]
fn x86_protected_endpoint_spec_ranges_v1(
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
) -> [(u64, u64); crate::memory::mapping_lease::PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1] {
    spec.ranges().map(|range| (range.start_va, range.byte_len))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(
    dead_code,
    reason = "Phase 5 stages x86 endpoint journal residence proof before the atomic Phase 6 lifecycle origin"
)]
enum X86ProtectedEndpointJournalResidenceV1 {
    Unpublished,
    PublishedLive,
}

#[allow(
    dead_code,
    reason = "Phase 5 stages x86 endpoint journal residence proof before the atomic Phase 6 lifecycle origin"
)]
fn x86_protected_endpoint_journal_residence_exact_v1(
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
) -> Option<X86ProtectedEndpointJournalResidenceV1> {
    let target = spec.target();
    // Publication takes these locks in this same order and retains both until
    // the unpublished slot has been cleared and published custody installed.
    // The joint snapshot therefore cannot fabricate a dual or missing
    // journal residence while custody is transferring.
    let claims = UNPUBLISHED_PAGE_TABLE_ROOTS.lock();
    let slots = PUBLISHED_PAGE_TABLE_ROOT_CUSTODIES_V1.lock();
    let unpublished = unpublished_page_table_root_registry_slot_exact_v1(
        &claims,
        target.root(),
        target.root_generation(),
    )
    .and_then(|slot| claims.get(slot).copied())
    .is_some_and(|claim| {
        claim.endpoint_journal_pid == target.full_pid() && claim.endpoint_journal_count != 0
    });
    let published = published_page_table_root_custody_index_exact_v1(
        &slots,
        target.full_pid(),
        target.root(),
        target.root_generation(),
    )
    .and_then(|index| slots.get(index))
    .is_some_and(|slot| {
        matches!(
            slot,
            PublishedPageTableRootCustodySlotV1::Owned(custody)
                if custody.live_custody_is_exact()
                    && custody.endpoint_journal_pid == target.full_pid()
                    && custody.endpoint_journal_count != 0
        )
    }) && LIVE_PAGE_TABLE_ROOT_IDENTITIES
        .observe_exact(crate::proc::pid_index(target.full_pid()), target.full_pid())
        == Some((target.root(), target.root_generation()));
    match (unpublished, published) {
        (true, false) => Some(X86ProtectedEndpointJournalResidenceV1::Unpublished),
        (false, true) => Some(X86ProtectedEndpointJournalResidenceV1::PublishedLive),
        (false, false) | (true, true) => None,
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint leaf permissions before the atomic Phase 6 construction origin"
)]
fn x86_protected_endpoint_mapping_flags_v1(perms: u32) -> Option<PageTableFlags> {
    let read = abi::mapping_lease::MAPPING_LEASE_PERM_READ;
    let write = abi::mapping_lease::MAPPING_LEASE_PERM_WRITE;
    if perms & read == 0 || perms & !(read | write) != 0 {
        return None;
    }
    let mut flags =
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    if perms & write != 0 {
        flags |= PageTableFlags::WRITABLE;
    }
    Some(flags)
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint rollback authority before the atomic Phase 6 lifecycle origin"
)]
trait X86ProtectedEndpointDescriptorRollbackAuthorityV1 {
    fn protected_endpoint_root(&self) -> u64;
    fn protected_endpoint_shootdown_page(&self, vaddr: VirtAddr) -> TlbShootdownReceiptV1;
}

impl X86ProtectedEndpointDescriptorRollbackAuthorityV1 for PageTableMutationAuthorityV1 {
    fn protected_endpoint_root(&self) -> u64 {
        self.root()
    }

    fn protected_endpoint_shootdown_page(&self, vaddr: VirtAddr) -> TlbShootdownReceiptV1 {
        self.shootdown_page(vaddr)
    }
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint descriptor rollback before the atomic Phase 6 lifecycle origin"
)]
fn rollback_x86_protected_endpoint_descriptor_entries_infallible_v1(
    authority: &impl X86ProtectedEndpointDescriptorRollbackAuthorityV1,
    mutations: &[X86ProtectedEndpointMappingJournalEntryV1],
) -> u64 {
    for mutation in mutations.iter().rev() {
        if !unsafe { mutation.remains_mapped_exact() } {
            page_table_mutation_fail_stop();
        }
        unsafe {
            (*mutation.entry).set_addr(mutation.original_addr, mutation.original_flags);
        }
    }
    let mut final_sequence = 0;
    for vaddr in mutations.iter().filter_map(|mutation| mutation.leaf_vaddr) {
        let receipt = authority.protected_endpoint_shootdown_page(vaddr);
        if receipt.root() != authority.protected_endpoint_root()
            || receipt.page_count() != 1
            || receipt.first_sequence() == 0
            || receipt.first_sequence() != receipt.last_sequence()
        {
            page_table_mutation_fail_stop();
        }
        final_sequence = receipt.last_sequence();
    }
    final_sequence
}

#[allow(
    dead_code,
    reason = "Phase 5 stages exact x86 endpoint leaf mutation before the atomic Phase 6 construction origin"
)]
unsafe fn stage_x86_protected_endpoint_leaf_v1(
    authority: &PageTableMutationAuthorityV1,
    child_tables: &mut UnpublishedTrackingFrameAllocatorV1<'_, '_, '_>,
    mutations: &mut Vec<X86ProtectedEndpointMappingJournalEntryV1>,
    root: PhysAddr,
    vaddr: VirtAddr,
    physical: PhysAddr,
    physical_memory_offset: VirtAddr,
    leaf_flags: PageTableFlags,
) -> bool {
    if authority.root() != root.as_u64()
        || !authority.permits_range(vaddr.as_u64(), Size4KiB::SIZE)
        || physical.as_u64() % Size4KiB::SIZE != 0
    {
        return false;
    }
    unsafe {
        use x86_64::structures::paging::page_table::FrameError;

        let mut frame = PhysFrame::containing_address(root);
        for (level, index) in [
            vaddr.p4_index(),
            vaddr.p3_index(),
            vaddr.p2_index(),
            vaddr.p1_index(),
        ]
        .into_iter()
        .enumerate()
        {
            let table_virt = phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
            let table: &mut PageTable = &mut *table_virt.as_mut_ptr();
            let entry = &mut table[index];
            if level == 3 {
                if entry.flags().contains(PageTableFlags::PRESENT)
                    || mutations.len() == mutations.capacity()
                {
                    return false;
                }
                let mapped_flags = leaf_flags | PageTableFlags::PRESENT;
                mutations.push(X86ProtectedEndpointMappingJournalEntryV1 {
                    entry,
                    original_addr: entry.addr(),
                    original_flags: entry.flags(),
                    mapped_addr: physical,
                    mapped_flags,
                    leaf_vaddr: Some(vaddr),
                });
                entry.set_addr(physical, mapped_flags);
                return true;
            }
            match entry.frame() {
                Ok(next) => {
                    let flags = entry.flags();
                    if flags.contains(PageTableFlags::HUGE_PAGE)
                        || !flags.contains(PageTableFlags::PRESENT)
                        || (leaf_flags.contains(PageTableFlags::USER_ACCESSIBLE)
                            && !flags.contains(PageTableFlags::USER_ACCESSIBLE))
                    {
                        return false;
                    }
                    frame = next;
                }
                Err(FrameError::FrameNotPresent) => {
                    if mutations.len() == mutations.capacity() {
                        return false;
                    }
                    let Some(new_table) = child_tables.allocate_frame() else {
                        return false;
                    };
                    let new_table_va =
                        phys_to_virt(physical_memory_offset, new_table.start_address().as_u64());
                    let sub: &mut PageTable = &mut *new_table_va.as_mut_ptr();
                    for child in sub.iter_mut() {
                        child.set_unused();
                    }
                    let mut upper_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
                    if leaf_flags.contains(PageTableFlags::USER_ACCESSIBLE) {
                        upper_flags |= PageTableFlags::USER_ACCESSIBLE;
                    }
                    mutations.push(X86ProtectedEndpointMappingJournalEntryV1 {
                        entry,
                        original_addr: entry.addr(),
                        original_flags: entry.flags(),
                        mapped_addr: new_table.start_address(),
                        mapped_flags: upper_flags,
                        leaf_vaddr: None,
                    });
                    entry.set_addr(new_table.start_address(), upper_flags);
                    frame = new_table;
                }
                Err(FrameError::HugeFrame) => return false,
            }
        }
    }
    false
}

/// Map all four exact endpoint ranges into one pre-seal unpublished x86 root.
///
/// All vector capacity, root authority, child-table return credits, spec, and
/// BootInfo-reservation disjointness checks complete before the first
/// descriptor write. Any later allocation failure restores descriptors in
/// reverse; child-table owners stay inside the generation root and are
/// reclaimed only by whole-root rollback.
#[allow(
    dead_code,
    reason = "Phase 5 stages x86 endpoint mapping journal construction before the atomic Phase 6 construction origin"
)]
pub(crate) unsafe fn prepare_x86_protected_endpoint_unpublished_mapping_journal_v1(
    token: &mut UnpublishedPageTableRootV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    physical_memory_offset: VirtAddr,
    frame_allocator: &mut SimpleFrameAllocator<'_>,
) -> Result<
    X86ProtectedEndpointUnpublishedMappingJournalV1,
    crate::memory::mapping_lease::MappingLeaseKernelError,
> {
    use crate::memory::mapping_lease::MappingLeaseKernelError;

    let target = spec.target();
    let ranges = spec.ranges();
    let bootinfo_page_count = exact_bootinfo_page_count_v1(abi::bootinfo::BOOTINFO_MAX_BYTES_V1)
        .ok_or(MappingLeaseKernelError::Invalid)?;
    if target != identity
        || identity.root() != token.root()
        || identity.root_generation() != token.root_generation()
        || identity.cap_table_owner_generation() != u64::from(identity.full_pid())
        || target.root_generation() != token.root_generation()
        || spec.page_count() == 0
        || ranges.iter().any(|range| {
            !post_seal_mutation_range_is_disjoint_from_bootinfo_v1(
                crate::arch::x86_64::usermode::BOOTINFO_UVA,
                bootinfo_page_count,
                range.start_va,
                range.byte_len,
            )
        })
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let page_count =
        usize::try_from(spec.page_count()).map_err(|_| MappingLeaseKernelError::Invalid)?;
    let mutation_capacity = page_count
        .checked_mul(4)
        .ok_or(MappingLeaseKernelError::NoMemory)?;
    let child_table_capacity = page_count
        .checked_mul(3)
        .ok_or(MappingLeaseKernelError::NoMemory)?;
    let mut mutations = Vec::new();
    mutations
        .try_reserve_exact(mutation_capacity)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    let authority = acquire_unpublished_page_table_mutation_authority_v1(token)?;
    let spans = spec.spans();
    for index in 0..ranges.len() {
        let range = ranges[index];
        let span = spans[index];
        if x86_protected_endpoint_mapping_flags_v1(range.required_perms).is_none()
            || !authority.permits_range(range.start_va, range.byte_len)
            || span.range_index != index as u32
            || span.first_page_index != 0
            || span.actual_perms != range.required_perms
            || u64::from(span.page_count).checked_mul(Size4KiB::SIZE) != Some(range.byte_len)
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
    }
    if !reserve_unpublished_endpoint_mapping_journal_exact_v1(
        target.full_pid(),
        target.root(),
        target.root_generation(),
    ) {
        return Err(MappingLeaseKernelError::Busy);
    }
    drop(authority);
    let authority = match acquire_unpublished_endpoint_mapping_journal_authority_v1(
        target.full_pid(),
        target.root(),
        target.root_generation(),
    ) {
        Ok(authority) => authority,
        Err(error) => {
            if !release_unpublished_endpoint_mapping_journal_exact_v1(
                target.full_pid(),
                target.root(),
                target.root_generation(),
            ) {
                page_table_mutation_fail_stop();
            }
            return Err(error);
        }
    };
    let mut child_tables = match token.tracking_frame_allocator_v1(
        frame_allocator,
        UnpublishedFrameClassV1::ChildTranslationTable,
        child_table_capacity,
    ) {
        Ok(child_tables) => child_tables,
        Err(_) => {
            if !release_unpublished_endpoint_mapping_journal_exact_v1(
                target.full_pid(),
                target.root(),
                target.root_generation(),
            ) {
                page_table_mutation_fail_stop();
            }
            return Err(MappingLeaseKernelError::NoMemory);
        }
    };
    let mut mapping_failed = false;
    for range_index in 0..ranges.len() {
        let range = ranges[range_index];
        let span = spans[range_index];
        let leaf_flags = x86_protected_endpoint_mapping_flags_v1(range.required_perms)
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        for page_index in 0..span.page_count {
            let Some(vaddr) = range
                .start_va
                .checked_add(u64::from(page_index) * Size4KiB::SIZE)
            else {
                mapping_failed = true;
                break;
            };
            let Some(physical) = span
                .physical_base
                .checked_add(u64::from(page_index) * Size4KiB::SIZE)
            else {
                mapping_failed = true;
                break;
            };
            if !unsafe {
                stage_x86_protected_endpoint_leaf_v1(
                    &authority,
                    &mut child_tables,
                    &mut mutations,
                    PhysAddr::new(target.root()),
                    VirtAddr::new(vaddr),
                    PhysAddr::new(physical),
                    physical_memory_offset,
                    leaf_flags,
                )
            } {
                mapping_failed = true;
                break;
            }
        }
        if mapping_failed {
            break;
        }
    }
    if mapping_failed
        || mutations
            .iter()
            .filter(|mutation| mutation.leaf_vaddr.is_some())
            .count()
            != page_count
    {
        let _ = rollback_x86_protected_endpoint_descriptor_entries_infallible_v1(
            &authority, &mutations,
        );
        drop(child_tables);
        drop(authority);
        if !release_unpublished_endpoint_mapping_journal_exact_v1(
            target.full_pid(),
            target.root(),
            target.root_generation(),
        ) {
            page_table_mutation_fail_stop();
        }
        return Err(MappingLeaseKernelError::Busy);
    }
    let mut final_shootdown_sequence = 0;
    for vaddr in mutations.iter().filter_map(|mutation| mutation.leaf_vaddr) {
        let receipt = authority.shootdown_page(vaddr);
        if receipt.root() != target.root()
            || receipt.page_count() != 1
            || receipt.first_sequence() == 0
            || receipt.first_sequence() != receipt.last_sequence()
        {
            page_table_mutation_fail_stop();
        }
        final_shootdown_sequence = receipt.last_sequence();
    }
    drop(child_tables);
    drop(authority);
    let journal = X86ProtectedEndpointUnpublishedMappingJournalV1 {
        spec,
        mutations,
        final_shootdown_sequence,
        active: true,
    };
    if !crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1::
        protected_endpoint_mapping_resident_exact(&journal)
    {
        core::mem::forget(journal);
        page_table_mutation_fail_stop();
    }
    Ok(journal)
}

impl crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1
    for X86ProtectedEndpointUnpublishedMappingJournalV1
{
    fn protected_endpoint_mapping_spec(
        &self,
    ) -> crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1 {
        self.spec
    }

    fn protected_endpoint_mapping_resident_exact(&self) -> bool {
        self.active
            && self.final_shootdown_sequence != 0
            && x86_protected_endpoint_journal_residence_exact_v1(self.spec).is_some()
            && self
                .mutations
                .iter()
                .filter(|mutation| mutation.leaf_vaddr.is_some())
                .count()
                == self.spec.page_count() as usize
            && self
                .mutations
                .iter()
                .all(|mutation| unsafe { mutation.remains_mapped_exact() })
    }
}

impl Drop for X86ProtectedEndpointUnpublishedMappingJournalV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let target = self.spec.target();
        if x86_protected_endpoint_journal_residence_exact_v1(self.spec)
            != Some(X86ProtectedEndpointJournalResidenceV1::Unpublished)
        {
            self.active = false;
            page_table_mutation_fail_stop();
        }
        let ranges = x86_protected_endpoint_spec_ranges_v1(self.spec);
        let authority = acquire_unpublished_endpoint_mapping_journal_authority_v1(
            target.full_pid(),
            target.root(),
            target.root_generation(),
        )
        .unwrap_or_else(|_| page_table_mutation_fail_stop());
        if x86_protected_endpoint_journal_residence_exact_v1(self.spec)
            != Some(X86ProtectedEndpointJournalResidenceV1::Unpublished)
            || ranges
                .iter()
                .any(|(start, len)| !authority.permits_range(*start, *len))
        {
            self.active = false;
            page_table_mutation_fail_stop();
        }
        let rollback_sequence = rollback_x86_protected_endpoint_descriptor_entries_infallible_v1(
            &authority,
            &self.mutations,
        );
        if rollback_sequence == 0 || rollback_sequence <= self.final_shootdown_sequence {
            self.active = false;
            page_table_mutation_fail_stop();
        }
        drop(authority);
        if !release_unpublished_endpoint_mapping_journal_exact_v1(
            target.full_pid(),
            target.root(),
            target.root_generation(),
        ) {
            self.active = false;
            page_table_mutation_fail_stop();
        }
        self.active = false;
    }
}

struct MapLeafMutationV1 {
    entry: *mut PageTableEntry,
    original_addr: PhysAddr,
    original_flags: PageTableFlags,
    allocated_table: Option<PhysFrame<Size4KiB>>,
    leaf_vaddr: Option<VirtAddr>,
}

/// Exact rollback journal for a bounded set of leaf mappings in one page-table
/// root. It owns every upper-entry permission change and intermediate table
/// allocation until `commit`, so a failed IRQ ring publication cannot leave
/// hidden mappings, broadened USER access, or leaked table frames behind.
#[must_use = "page-table mutations must be committed or rolled back"]
pub struct MapLeafTransactionV1<'allocator, 'memory> {
    authority: Option<PageTableMutationAuthorityV1>,
    frame_allocator: &'allocator mut SimpleFrameAllocator<'memory>,
    mutations: Vec<MapLeafMutationV1>,
    committed: bool,
}

impl<'allocator, 'memory> MapLeafTransactionV1<'allocator, 'memory> {
    pub fn new(
        authority: PageTableMutationAuthorityV1,
        frame_allocator: &'allocator mut SimpleFrameAllocator<'memory>,
        max_leaf_mappings: usize,
    ) -> Result<Self, ()> {
        let capacity = max_leaf_mappings.checked_mul(4).ok_or(())?;
        let mut mutations = Vec::new();
        mutations.try_reserve_exact(capacity).map_err(|_| ())?;
        Ok(Self {
            authority: Some(authority),
            frame_allocator,
            mutations,
            committed: false,
        })
    }

    pub unsafe fn map_leaf(
        &mut self,
        pml4_phys: PhysAddr,
        addr: VirtAddr,
        frame_phys: PhysAddr,
        physical_memory_offset: VirtAddr,
        flags: PageTableFlags,
    ) -> bool {
        unsafe {
            self.map_leaf_inner(
                pml4_phys,
                addr,
                frame_phys,
                physical_memory_offset,
                flags,
                false,
            )
        }
    }

    /// Replace or create one exact 4KiB leaf while journaling the entire walk.
    /// Existing upper entries are never broadened to USER; they must already
    /// satisfy the requested leaf accessibility.
    pub unsafe fn replace_leaf(
        &mut self,
        pml4_phys: PhysAddr,
        addr: VirtAddr,
        frame_phys: PhysAddr,
        physical_memory_offset: VirtAddr,
        flags: PageTableFlags,
    ) -> bool {
        unsafe {
            self.map_leaf_inner(
                pml4_phys,
                addr,
                frame_phys,
                physical_memory_offset,
                flags,
                true,
            )
        }
    }

    /// Remove one exact 4KiB leaf while retaining its complete rollback
    /// journal. Unlike the legacy one-shot unmap helper, a later batch failure
    /// restores this descriptor before releasing the mutation authority.
    pub unsafe fn unmap_leaf(
        &mut self,
        pml4_phys: PhysAddr,
        addr: VirtAddr,
        physical_memory_offset: VirtAddr,
    ) -> UnmapLeafOutcome {
        let authority = self
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if authority.root != pml4_phys.as_u64()
            || !authority.permits_range(addr.as_u64(), Size4KiB::SIZE)
        {
            page_table_mutation_fail_stop();
        }
        unsafe {
            use x86_64::structures::paging::page_table::FrameError;

            let mut frame = PhysFrame::containing_address(pml4_phys);
            for (level, index) in [
                addr.p4_index(),
                addr.p3_index(),
                addr.p2_index(),
                addr.p1_index(),
            ]
            .into_iter()
            .enumerate()
            {
                let table_virt =
                    phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
                let table: &mut PageTable = &mut *table_virt.as_mut_ptr();
                let entry = &mut table[index];
                if level == 3 {
                    if !entry.flags().contains(PageTableFlags::PRESENT) {
                        return UnmapLeafOutcome::AlreadyUnmapped;
                    }
                    self.mutations.push(MapLeafMutationV1 {
                        entry,
                        original_addr: entry.addr(),
                        original_flags: entry.flags(),
                        allocated_table: None,
                        leaf_vaddr: Some(addr),
                    });
                    entry.set_unused();
                    return UnmapLeafOutcome::Unmapped;
                }
                frame = match entry.frame() {
                    Ok(next) => next,
                    Err(FrameError::FrameNotPresent) => {
                        return UnmapLeafOutcome::AlreadyUnmapped;
                    }
                    Err(FrameError::HugeFrame) => return UnmapLeafOutcome::HugePage,
                };
            }
        }
        UnmapLeafOutcome::AlreadyUnmapped
    }

    /// Map one exact 4KiB leaf and journal the entire walk.
    ///
    /// # Safety
    /// The authority must bind the exact root and leaf range, and the physical
    /// memory offset must provide a valid direct mapping.
    unsafe fn map_leaf_inner(
        &mut self,
        pml4_phys: PhysAddr,
        addr: VirtAddr,
        frame_phys: PhysAddr,
        physical_memory_offset: VirtAddr,
        flags: PageTableFlags,
        replace_existing: bool,
    ) -> bool {
        let authority = self
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        if authority.root != pml4_phys.as_u64()
            || !authority.permits_range(addr.as_u64(), Size4KiB::SIZE)
        {
            page_table_mutation_fail_stop();
        }
        unsafe {
            use x86_64::structures::paging::page_table::FrameError;

            let mut frame = PhysFrame::containing_address(pml4_phys);
            let idx = [
                addr.p4_index(),
                addr.p3_index(),
                addr.p2_index(),
                addr.p1_index(),
            ];

            for (level, &i) in idx.iter().enumerate() {
                let table_virt =
                    phys_to_virt(physical_memory_offset, frame.start_address().as_u64());
                let table: &mut PageTable = &mut *table_virt.as_mut_ptr();
                let entry = &mut table[i];

                if level == 3 {
                    if entry.flags().contains(PageTableFlags::PRESENT) && !replace_existing {
                        return false;
                    }
                    self.mutations.push(MapLeafMutationV1 {
                        entry,
                        original_addr: entry.addr(),
                        original_flags: entry.flags(),
                        allocated_table: None,
                        leaf_vaddr: Some(addr),
                    });
                    entry.set_addr(frame_phys, flags | PageTableFlags::PRESENT);
                    return true;
                }

                match entry.frame() {
                    Ok(next) => {
                        let original_flags = entry.flags();
                        if flags.contains(PageTableFlags::USER_ACCESSIBLE)
                            && !original_flags.contains(PageTableFlags::USER_ACCESSIBLE)
                        {
                            // An upper USER transition changes the accessibility
                            // of the entire subtree, not merely this leased leaf.
                            // Existing upper entries therefore fail closed; new
                            // tables establish USER at creation time below.
                            return false;
                        }
                        frame = next;
                    }
                    Err(FrameError::FrameNotPresent) => {
                        let Some(new_table) = self.frame_allocator.allocate_frame() else {
                            return false;
                        };
                        self.mutations.push(MapLeafMutationV1 {
                            entry,
                            original_addr: entry.addr(),
                            original_flags: entry.flags(),
                            allocated_table: Some(new_table),
                            leaf_vaddr: None,
                        });
                        let new_table_va = phys_to_virt(
                            physical_memory_offset,
                            new_table.start_address().as_u64(),
                        );
                        let sub: &mut PageTable = &mut *new_table_va.as_mut_ptr();
                        for child in sub.iter_mut() {
                            child.set_unused();
                        }
                        let mut upper_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
                        if flags.contains(PageTableFlags::USER_ACCESSIBLE) {
                            upper_flags |= PageTableFlags::USER_ACCESSIBLE;
                        }
                        entry.set_addr(new_table.start_address(), upper_flags);
                        frame = new_table;
                    }
                    Err(FrameError::HugeFrame) => {
                        // A 2 MiB leaf may be split into a private 4 KiB table so
                        // the requested leaf can be replaced without changing
                        // the other 511 mappings. 1 GiB splits remain rejected.
                        if level != 2 {
                            return false;
                        }
                        let raw = core::ptr::read_volatile(entry as *const _ as *const u64);
                        if raw & (1 << 12) != 0 {
                            // Bit 12 is the huge-page PAT selector, which is not
                            // represented by PageTableFlags for 4 KiB leaves.
                            return false;
                        }
                        let original_addr = entry.addr();
                        let original_flags = entry.flags();
                        if flags.contains(PageTableFlags::USER_ACCESSIBLE)
                            && !original_flags.contains(PageTableFlags::USER_ACCESSIBLE)
                        {
                            return false;
                        }
                        let Some(new_table) = self.frame_allocator.allocate_frame() else {
                            return false;
                        };
                        let new_table_va = phys_to_virt(
                            physical_memory_offset,
                            new_table.start_address().as_u64(),
                        );
                        let sub: &mut PageTable = &mut *new_table_va.as_mut_ptr();
                        let mut leaf_flags = original_flags;
                        leaf_flags.remove(PageTableFlags::HUGE_PAGE);
                        let base = original_addr.as_u64() & !(Size2MiB::SIZE - 1);
                        for (child_index, child) in sub.iter_mut().enumerate() {
                            child.set_addr(
                                PhysAddr::new(base + child_index as u64 * Size4KiB::SIZE),
                                leaf_flags,
                            );
                        }
                        self.mutations.push(MapLeafMutationV1 {
                            entry,
                            original_addr,
                            original_flags,
                            allocated_table: Some(new_table),
                            leaf_vaddr: None,
                        });
                        let mut upper_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
                        if original_flags.contains(PageTableFlags::USER_ACCESSIBLE) {
                            upper_flags |= PageTableFlags::USER_ACCESSIBLE;
                        }
                        if original_flags.contains(PageTableFlags::NO_EXECUTE) {
                            upper_flags |= PageTableFlags::NO_EXECUTE;
                        }
                        entry.set_addr(new_table.start_address(), upper_flags);
                        frame = new_table;
                    }
                }
            }
            false
        }
    }

    fn shootdown_touched(&self) -> TlbShootdownReceiptV1 {
        let authority = self
            .authority
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        let mut first_sequence = 0;
        let mut last_sequence = 0;
        let mut target_cpu_bitmap = 0;
        let mut page_count = 0u32;
        for vaddr in self
            .mutations
            .iter()
            .filter_map(|mutation| mutation.leaf_vaddr)
        {
            let receipt = authority.shootdown_page(vaddr);
            let sequence = receipt.first_sequence();
            let targets = receipt.target_cpu_bitmap();
            if first_sequence == 0 {
                first_sequence = sequence;
            }
            last_sequence = sequence;
            target_cpu_bitmap |= targets;
            page_count = page_count
                .checked_add(1)
                .unwrap_or_else(|| page_table_mutation_fail_stop());
        }
        TlbShootdownReceiptV1 {
            root: authority.root,
            first_sequence,
            last_sequence,
            target_cpu_bitmap,
            page_count,
        }
    }

    pub fn commit(mut self) -> PageTableMutationCommitV1 {
        let receipt = self.shootdown_touched();
        self.committed = true;
        let authority = self
            .authority
            .take()
            .unwrap_or_else(|| page_table_mutation_fail_stop());
        PageTableMutationCommitV1 {
            _authority: authority,
            receipt,
        }
    }
}

impl Drop for MapLeafTransactionV1<'_, '_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for mutation in self.mutations.iter().rev() {
            unsafe {
                (*mutation.entry).set_addr(mutation.original_addr, mutation.original_flags);
            }
        }
        let requires_context_invalidation = self
            .mutations
            .iter()
            .any(|mutation| mutation.allocated_table.is_some());
        let _rollback_shootdown = self.shootdown_touched();
        if requires_context_invalidation {
            let authority = self
                .authority
                .as_ref()
                .unwrap_or_else(|| page_table_mutation_fail_stop());
            let shared_kernel_mapping =
                matches!(&authority.custody, PageTableRootCustodyV1::Kernel);
            let _context_receipt = shootdown_context(authority.root, shared_kernel_mapping);
        }
        for mutation in self.mutations.iter().rev() {
            if let Some(frame) = mutation.allocated_table {
                self.frame_allocator.free_frame(frame);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnmapLeafOutcome {
    Unmapped,
    AlreadyUnmapped,
    HugePage,
    Busy,
}

static ALLOC_CALL_COUNT: AtomicUsize = AtomicUsize::new(0);

/// シンプルなフレームアロケータ。
/// `kernel_end` より下の物理アドレスは使わないようにし、衝突を回避。
pub struct SimpleFrameAllocator<'a> {
    pub memory_regions: &'a [MemoryRegion],
    pub current_region: usize,
    pub next_free_frame: PhysAddr,
    kernel_end: u64, // kernel_endを保持して常にチェックできるようにする
    reclaimed: Vec<PhysFrame<Size4KiB>>,
    unpublished_reclaimed: Vec<PhysFrame<Size4KiB>>,
    unpublished_provenance: AllocationProvenanceLedgerV1<X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1>,
    total_usable_frames: u64,
    allocated_frames: u64,
}

impl<'a> SimpleFrameAllocator<'a> {
    pub fn new(kernel_end: u64, memory_regions: &'a [MemoryRegion]) -> Self {
        // カーネル終端アドレスを4KiB境界に切り上げる
        let aligned_kernel_end = (kernel_end + 0xfff) & !0xfff;
        let total_usable_frames = count_usable_frames(aligned_kernel_end, memory_regions);
        crate::memory::reclaim::set_total_frames(total_usable_frames);
        /*
        early_println!(
            "[DEBUG] Kernel end aligned: 0x{:x} -> 0x{:x}",
            kernel_end,
            aligned_kernel_end
        );
        */

        Self {
            next_free_frame: PhysAddr::new(aligned_kernel_end),
            current_region: 0,
            memory_regions,
            kernel_end: aligned_kernel_end,
            reclaimed: Vec::new(),
            unpublished_reclaimed: Vec::new(),
            unpublished_provenance: AllocationProvenanceLedgerV1::new(
                AllocatorDomainV1::UserPage4K,
            ),
            total_usable_frames,
            allocated_frames: 0,
        }
    }

    pub(crate) fn free_frames(&self) -> u64 {
        self.total_usable_frames
            .saturating_sub(self.allocated_frames)
    }

    fn note_allocation(&mut self) {
        self.allocated_frames = self.allocated_frames.saturating_add(1);
    }

    fn note_free(&mut self) {
        self.allocated_frames = self.allocated_frames.saturating_sub(1);
    }

    fn advance_region_if_needed(&mut self) -> bool {
        while self.current_region < self.memory_regions.len() {
            let region = &self.memory_regions[self.current_region];

            // デバッグ出力を無効化
            /*
            early_println!("[DEBUG] Moving to next region");
            early_println!(
                "[DEBUG] Checking region {}: {:?} (0x{:x}..0x{:x})",
                self.current_region,
                region.kind,
                region.start,
                region.end
            );
            */

            // 現在のフレームがこの領域の範囲内かチェック
            if self.next_free_frame.as_u64() >= region.start
                && self.next_free_frame.as_u64() < region.end
            {
                // Usable領域のみ使用
                if region.kind == MemoryRegionKind::Usable {
                    // kernel_endより前の領域は使用しない
                    if region.start < self.kernel_end {
                        self.next_free_frame =
                            PhysAddr::new(core::cmp::max(self.kernel_end, region.start));
                        /*
                        early_println!(
                            "[DEBUG] Adjusted next_free_frame to 0x{:x} (kernel_end boundary)",
                            self.next_free_frame.as_u64()
                        );
                        */
                    }
                    return true;
                }
            }

            // 次の領域へ進む前に、現在の位置がkernel_endより前なら調整
            if self.current_region + 1 < self.memory_regions.len() {
                let next_region = &self.memory_regions[self.current_region + 1];
                let next_start =
                    core::cmp::max(self.kernel_end, (next_region.start + 0xfff) & !0xfff);
                self.next_free_frame = PhysAddr::new(next_start);
                /*
                early_println!(
                    "[DEBUG] Moving to next region, adjusted start to 0x{:x}",
                    next_start
                );
                */
            }

            self.current_region += 1;
        }
        false
    }

    fn reserve_unpublished_return_credits_v1(
        &mut self,
        additional: usize,
    ) -> Result<(), AllocatorProvenanceError> {
        self.unpublished_provenance
            .reserve_fresh_issue_capacity(additional)?;
        let required = self
            .unpublished_reclaimed
            .len()
            .checked_add(self.unpublished_provenance.live_count())
            .and_then(|count| count.checked_add(additional))
            .ok_or(AllocatorProvenanceError::CapacityExhausted)?;
        if self.unpublished_reclaimed.capacity() < required {
            self.unpublished_reclaimed
                .try_reserve_exact(required - self.unpublished_reclaimed.len())
                .map_err(|_| AllocatorProvenanceError::CapacityExhausted)?;
        }
        Ok(())
    }

    fn allocate_unpublished_frame_v1(
        &mut self,
        class: UnpublishedFrameClassV1,
    ) -> Result<UnpublishedFrameOwnerV1, AllocatorProvenanceError> {
        self.reserve_unpublished_return_credits_v1(1)?;
        self.allocate_unpublished_frame_reserved_v1(class)
    }

    /// Allocate after the construction owner and allocator have already
    /// reserved both identity storage and one infallible return credit.
    fn allocate_unpublished_frame_reserved_v1(
        &mut self,
        class: UnpublishedFrameClassV1,
    ) -> Result<UnpublishedFrameOwnerV1, AllocatorProvenanceError> {
        let provenance_class = class.provenance_class();
        let (frame, witness) = if let Some(frame) = self.unpublished_reclaimed.pop() {
            let witness = match self.unpublished_provenance.issue_recycled(provenance_class) {
                Ok(witness) => witness,
                Err(error) => {
                    self.unpublished_reclaimed.push(frame);
                    return Err(error);
                }
            };
            if witness.identity().physical_start() != frame.start_address().as_u64() {
                page_table_mutation_fail_stop();
            }
            self.note_allocation();
            crate::memory::reclaim::notify_low_watermark(
                self.free_frames(),
                self.total_usable_frames,
            );
            (frame, witness)
        } else {
            let reservation = self
                .unpublished_provenance
                .prepare_fresh_issue(provenance_class, AllocationOriginV1::FreshExtent)?;
            let Some(frame) = <Self as FrameAllocator<Size4KiB>>::allocate_frame(self) else {
                self.unpublished_provenance
                    .abort_fresh_issue_infallible(reservation);
                return Err(AllocatorProvenanceError::CapacityExhausted);
            };
            let witness = unsafe {
                self.unpublished_provenance
                    .commit_fresh_issue_infallible(reservation, frame.start_address().as_u64())
            };
            (frame, witness)
        };
        let owner = UnpublishedFrameOwnerV1 {
            frame,
            identity: witness.identity(),
            class,
        };
        if !owner.matches_exact() {
            page_table_mutation_fail_stop();
        }
        Ok(owner)
    }

    fn reclaim_unpublished_frames_reverse_infallible(
        &mut self,
        mut allocations: Vec<UnpublishedFrameOwnerV1>,
        mut reserved: Vec<AllocatorReturnTokenV1<X86_UNPUBLISHED_FRAME_LEDGER_BRAND_V1>>,
    ) {
        if allocations.iter().any(|owner| !owner.matches_exact())
            || !reserved.is_empty()
            || reserved.capacity() < allocations.len()
            || self
                .unpublished_reclaimed
                .len()
                .checked_add(allocations.len())
                .is_none_or(|required| required > self.unpublished_reclaimed.capacity())
        {
            page_table_mutation_fail_stop();
        }
        allocations.reverse();
        for owner in &allocations {
            match self
                .unpublished_provenance
                .reserve_return_identity(owner.identity)
            {
                Ok(token) => reserved.push(token),
                Err(_) => {
                    for token in reserved.into_iter().rev() {
                        self.unpublished_provenance.abort_return_infallible(token);
                    }
                    page_table_mutation_fail_stop();
                }
            }
        }
        for (owner, token) in allocations.into_iter().zip(reserved) {
            self.unpublished_reclaimed.push(owner.frame);
            self.note_free();
            self.unpublished_provenance.commit_return_infallible(token);
        }
    }

    fn physical_frame_is_generation_tracked_v1(&self, frame: PhysFrame<Size4KiB>) -> bool {
        let physical = frame.start_address().as_u64();
        self.unpublished_provenance.observe_live(physical).is_some()
            || self.unpublished_reclaimed.contains(&frame)
    }
}

unsafe impl<'a> FrameAllocator<Size4KiB> for SimpleFrameAllocator<'a> {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        if let Some(frame) = self.reclaimed.pop() {
            self.note_allocation();
            crate::memory::reclaim::notify_low_watermark(
                self.free_frames(),
                self.total_usable_frames,
            );
            return Some(frame);
        }
        // logging disabled in allocator to avoid re-entrancy during PT updates
        // デバッグ用に最初の数回だけ詳細なログを出力する
        let call_idx = ALLOC_CALL_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        if call_idx <= 10 {
            early_println!(
                "[DEBUG] Frame allocation attempt #{}: next_free_frame=0x{:x}, current_region={}, kernel_end=0x{:x}",
                call_idx,
                self.next_free_frame.as_u64(),
                self.current_region,
                self.kernel_end
            );
        }

        if self.current_region >= self.memory_regions.len() {
            if call_idx <= 10 {
                early_println!("[DEBUG] No more regions available");
            }
            reclaim::notify_allocation_failure();
            return None;
        }

        let current_region = &self.memory_regions[self.current_region];
        if call_idx <= 10 {
            early_println!(
                "[DEBUG] Current region: 0x{:x}..0x{:x} ({:?})",
                current_region.start,
                current_region.end,
                current_region.kind
            );
        }

        // 現在の領域が使用不可または終端に達した場合
        if current_region.kind != MemoryRegionKind::Usable
            || self.next_free_frame.as_u64() >= current_region.end
        {
            if call_idx <= 10 {
                early_println!("[DEBUG] Current region unusable or exhausted, advancing");
            }
            self.current_region += 1;
            if !self.advance_region_if_needed() {
                if call_idx <= 10 {
                    early_println!("[DEBUG] No more usable regions available");
                }
                reclaim::notify_allocation_failure();
                return None;
            }
            // advance_region_if_needed から再帰的に呼び出されるが、
            // 正常なケースでは深い再帰にはならないため制限を設けない
            return self.allocate_frame();
        }

        // kernel_endより前のアドレスは使用しない
        if self.next_free_frame.as_u64() < self.kernel_end {
            if call_idx <= 10 {
                early_println!("[WARN] Attempted to allocate frame before kernel_end, adjusting");
            }
            self.next_free_frame = PhysAddr::new(self.kernel_end);
            return self.allocate_frame();
        }

        // Guard: next_free_frame must be a plausible PA and 4KiB aligned (no logging)
        let nff = self.next_free_frame.as_u64();
        let _ = nff; // keep check local-only to avoid side effects
        let frame = PhysFrame::containing_address(self.next_free_frame);
        self.next_free_frame += Size4KiB::SIZE;

        if call_idx <= 10 {
            early_println!(
                "[DEBUG] Allocated frame at 0x{:x}",
                frame.start_address().as_u64()
            );
        }
        // logging disabled in allocator to avoid re-entrancy
        self.note_allocation();
        crate::memory::reclaim::notify_low_watermark(self.free_frames(), self.total_usable_frames);
        Some(frame)
    }
}

impl<'a> SimpleFrameAllocator<'a> {
    pub fn free_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        // A copied physical address is never sufficient to return a frame that
        // has ever entered generation custody. A tracked frame is either live
        // in the canonical provenance ledger or free in its dedicated recycle
        // pool; the ReturnReserved transition is only reachable while this
        // allocator is exclusively borrowed by exact reclaim. It therefore
        // never becomes eligible for the generic reclaimed pool.
        if self.physical_frame_is_generation_tracked_v1(frame) {
            page_table_mutation_fail_stop();
        }
        self.reclaimed.push(frame);
        self.note_free();
    }
}

fn count_usable_frames(start: u64, memory_regions: &[MemoryRegion]) -> u64 {
    let mut total = 0u64;
    for region in memory_regions {
        if region.kind != MemoryRegionKind::Usable {
            continue;
        }
        let mut region_start = core::cmp::max(region.start, start);
        if region_start & 0xfff != 0 {
            region_start = (region_start + 0xfff) & !0xfff;
        }
        let region_end = region.end & !0xfff;
        if region_end <= region_start {
            continue;
        }
        total = total.saturating_add((region_end - region_start) / 4096);
    }
    total
}

/// 身体アドレス=仮想アドレスで 0〜1MiB を恒等写像する。
/// AP トランポリンや BIOS EBDA などがページング有効後にも
/// 実メモリを直接実行できるようにするため。
/// 必ず BSP 上で一度だけ呼び出すこと。
pub unsafe fn identity_map_low_1m(
    authority: &PageTableMutationAuthorityV1,
    mapper_root: u64,
    mapper: &mut OffsetPageTable<'static>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) {
    unsafe {
        use x86_64::structures::paging::PageTableFlags as Flags;

        let flags = Flags::PRESENT | Flags::WRITABLE;
        let start: u64 = 0x0000_0000;
        let end: u64 = 0x0010_0000; // 1 MiB

        let mut addr = start;
        while addr < end {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(addr));
            let frame = PhysFrame::containing_address(PhysAddr::new(addr));
            // ignore error if already mapped
            let _ = map_page(
                authority,
                mapper_root,
                page,
                frame,
                flags,
                mapper,
                frame_allocator,
            );
            addr += 0x1000;
        }
    }
}

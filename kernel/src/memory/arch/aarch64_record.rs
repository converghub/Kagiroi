// Pure ProcMem metadata shared verbatim by the AArch64 adapter and host tests.
// This file creates no mapping or resource authority.

// The old upper guard and the fixed Linux stack stay in their own window.
// The extension contains only private process memory. Device and IPC projections
// retain their original address geometry.
const MMAP_BASE: u64 = abi::linux_memory::MMAP_BASE_V1;
const MMAP_PRIMARY_END: u64 = abi::linux_memory::MMAP_PRIMARY_END_V1;
const MMAP_PRIVATE_START: u64 = abi::aarch64_private_memory::FIRST_PRIVATE_SLOT as u64
    * abi::aarch64_private_memory::SLOT_BYTES;
const USER_LIMIT: u64 = abi::aarch64_private_memory::PRIVATE_END_SLOT as u64
    * abi::aarch64_private_memory::SLOT_BYTES
    - PAGE_SIZE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MmapPlacement {
    Require,
    Prefer,
    NoReplace,
}

fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    let a_end = a_end.max(a_start);
    let b_end = b_end.max(b_start);
    !(a_end <= b_start || b_end <= a_start)
}

fn mmap_span_permitted(start: u64, len: u64, private_mapping: bool) -> bool {
    let Some(end) = start.checked_add(len) else {
        return false;
    };
    // The break window below the mapping window holds the private pages the
    // Linux libOS maps for brk (stage B3).
    len != 0
        && ((start >= MMAP_BASE && end <= MMAP_PRIMARY_END)
            || (private_mapping && start >= MMAP_PRIVATE_START && end <= USER_LIMIT)
            || (private_mapping
                && start >= abi::linux_memory::BREAK_BASE_V1
                && end <= abi::linux_memory::BREAK_END_V1))
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) mod fork_rejection {
    include!("aarch64_fork_rejection.rs");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MappingBackingOwnership {
    UserPagePoolOwned,
    UserBlockPoolOwned,
    ExternalBorrowed,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A declaration can only be extended by fresh stack-map descriptors from the
/// retained loader. Its complete span and the entry SP must agree before seal.
#[derive(Clone, Copy, Default)]
struct InitialExecStackPages {
    start: u64,
    end: u64,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl InitialExecStackPages {
    fn with_next(self, page: u64) -> Result<Self, Errno> {
        let end = page
            .checked_add(PAGE_SIZE)
            .ok_or(abi::errno::EINVAL as Errno)?;
        let start = if self.start == self.end {
            page
        } else {
            self.start
        };
        if self.start != self.end && page != self.end
            || end - start > abi::image_replacement::INITIAL_STACK_PAGES_V1 as u64 * PAGE_SIZE
        {
            return Err(abi::errno::EINVAL as Errno);
        }
        Ok(Self { start, end })
    }
    fn contains(self, page: u64) -> bool {
        self.start <= page && page < self.end
    }
    fn permits_entry(self, sp: u64) -> bool {
        self.start == self.end
            || self.end - self.start
                == abi::image_replacement::INITIAL_STACK_PAGES_V1 as u64 * PAGE_SIZE
                && self.start < sp
                && sp < self.end
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Vma {
    start: u64,
    len: usize,
    prot: u32,
    flags: u32,
    zero_fill_on_discard: bool,
    initial_exec_stack: bool,
    backing_ownership: MappingBackingOwnership,
}

#[cfg(any(kagiroi_linux_personality_active, test))]
pub(crate) struct UserRegionInfo {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) prot: u32,
    pub(crate) flags: u32,
    pub(crate) file_offset: u64,
}

impl Vma {
    fn private_writable(&self) -> bool {
        self.private_data_with_protection(self.prot)
    }

    fn private_data_with_protection(&self, prot: u32) -> bool {
        !self.initial_exec_stack
            && self.flags & MAP_TYPE_MASK == MAP_PRIVATE
            && prot & PROT_WRITE != 0
    }

    fn bytes_within(&self, start: u64, end: u64) -> u64 {
        self.end().min(end).saturating_sub(self.start.max(start))
    }

    fn end(&self) -> u64 {
        self.start.saturating_add(self.len as u64)
    }

    fn can_merge_with(&self, next: &Vma) -> bool {
        self.prot == next.prot
            && self.flags == next.flags
            && self.initial_exec_stack == next.initial_exec_stack
            && self.zero_fill_on_discard == next.zero_fill_on_discard
            && self.backing_ownership == next.backing_ownership
            && self.end() == next.start
    }
}

const PROT_READ: u32 = 0x1;
const PROT_WRITE: u32 = 0x2;
const PROT_EXEC: u32 = 0x4;
const MAP_PRIVATE: u32 = 0x02;
const MAP_ANONYMOUS: u32 = 0x20;
const MAP_TYPE_MASK: u32 = 0x0f;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FilePageFill {
    src_ptr: *const u8,
    src_off: usize,
    copy_len: usize,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn validate_read_only_file_span(
    len: usize,
    prot: u32,
    file_len: usize,
    offset: usize,
) -> Result<(), Errno> {
    let page = PAGE_SIZE as usize;
    if len == 0 || offset % page != 0 {
        return Err(abi::errno::EINVAL);
    }
    if prot & !PROT_READ != 0 {
        return Err(abi::errno::EACCES);
    }
    let remaining = file_len.checked_sub(offset).ok_or(abi::errno::EOPNOTSUPP)?;
    if len
        > remaining
            .checked_next_multiple_of(page)
            .ok_or(abi::errno::EINVAL)?
    {
        return Err(abi::errno::EOPNOTSUPP);
    }
    Ok(())
}

fn file_mapping_at(file_maps: &[FileLazyMap], va: u64) -> Option<&FileLazyMap> {
    // The two registration paths insert disjoint mappings in address order.
    // Splitting and unmapping keep that order, also in retained fork snapshots.
    let last = file_maps.last()?;
    let map = if va >= last.start {
        last
    } else {
        let start = file_maps.partition_point(|map| map.start <= va);
        file_maps.get(start.checked_sub(1)?)?
    };
    if va >= map.start.saturating_add(map.len as u64) {
        return None;
    }
    Some(map)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn file_fill_for_page_from_maps(file_maps: &[FileLazyMap], va: u64) -> Option<FilePageFill> {
    file_mapping_at(file_maps, va)?.page_fill(va)
}

#[derive(Clone, Eq, PartialEq)]
struct FileLazyMap {
    maximum_prot: Option<u32>,
    snapshot: Option<crate::memory::image_copy::SnapshotSource>,
    start: u64,
    len: usize,
    file_addr: usize,
    file_len: usize,
    file_off: usize,
    valid_len: usize,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Private VMA bytes at fork, independent of the parent and its frame lifetime.
struct ForkPrivateSnapshots {
    blocks: Vec<(crate::memory::image_copy::ForkSnapshotBlock, Vec<u64>)>,
    exhausted: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkPrivateSnapshots {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            exhausted: false,
        }
    }

    fn eligible(area: &Vma, va: u64, maps: &[FileLazyMap]) -> bool {
        const MAP_LOCKED: u32 = 0x2000;
        const MAP_HUGETLB: u32 = 0x40000;
        let Some(end) = va.checked_add(PAGE_SIZE) else {
            return false;
        };
        if va < LOW_USER_LIMIT
            || va < area.start
            || end > area.end()
            || area.flags & (MAP_TYPE_MASK | MAP_LOCKED | MAP_HUGETLB) != MAP_PRIVATE
            || area.prot != (PROT_READ | PROT_WRITE)
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
        {
            return false;
        }
        match file_mapping_at(maps, va) {
            None => area.zero_fill_on_discard,
            Some(map) => {
                end <= map.start.saturating_add(map.len as u64)
                    && map.page_fill(va).is_some()
                    && (!area.zero_fill_on_discard || map.is_fork_page())
            }
        }
    }

    fn prepare(&mut self, child: &mut ProcMemRecord, release_parent: impl FnOnce()) {
        use crate::memory::image_copy::ForkSnapshotBlock;
        const PAGES: usize = ForkSnapshotBlock::BYTES / PAGE_SIZE as usize;
        if self.exhausted || self.blocks.last().is_some_and(|(_, vas)| vas.len() < PAGES) {
            return;
        }
        release_parent();
        let mut vas = Vec::new();
        // Each replacement of a live file projection adds at most two rows.
        // Reserve the complete split budget before retaining any new bytes.
        let extra_rows = self
            .blocks
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(2 * PAGES));
        if extra_rows.is_some_and(|n| child.file_maps.try_reserve(n).is_ok())
            && self.blocks.try_reserve(1).is_ok()
            && vas.try_reserve_exact(PAGES).is_ok()
            && let Some(block) = ForkSnapshotBlock::try_new()
        {
            self.blocks.push((block, vas));
        } else {
            // An optimization allowance never turns a supported eager fork into ENOMEM.
            self.exhausted = true;
        }
    }

    fn capture(&mut self, va: u64, bytes: &[u8]) -> bool {
        if self.exhausted {
            return false;
        }
        let Some((block, vas)) = self.blocks.last_mut() else {
            return false;
        };
        block.write_page(vas.len() * PAGE_SIZE as usize, bytes);
        vas.push(va);
        true
    }

    /// Run after all parent authority is released. A failure discards the
    /// unpublished record and its snapshot charge before any child can run.
    fn install(self, child: &mut ProcMemRecord) -> Result<usize, Errno> {
        let mut previous = None;
        let mut total = 0;
        for (block, vas) in self.blocks {
            let source = block.seal();
            for (i, va) in vas.into_iter().enumerate() {
                let area = child.find_vma(va).ok_or(EBUSY)?;
                if previous.is_some_and(|p| p >= va)
                    || child.page_backing(va).is_some()
                    || !Self::eligible(&area, va, &child.file_maps)
                {
                    return Err(EBUSY);
                }
                let offset = i * PAGE_SIZE as usize;
                let map = FileLazyMap {
                    maximum_prot: None,
                    snapshot: Some(source.clone()),
                    start: va,
                    len: PAGE_SIZE as usize,
                    file_addr: 0,
                    file_len: crate::memory::image_copy::ForkSnapshotBlock::BYTES,
                    file_off: offset,
                    valid_len: PAGE_SIZE as usize,
                };
                child.replace_file_range(va, va.checked_add(PAGE_SIZE).ok_or(EBUSY)?, Some(map))?;
                previous = Some(va);
                total += 1;
            }
        }
        Ok(total)
    }
}

impl FileLazyMap {
    fn is_fork_page(&self) -> bool {
        self.len == PAGE_SIZE as usize
            && self.snapshot.as_ref().is_some_and(|s| s.is_fork_private())
    }

    fn page_fill(&self, va: u64) -> Option<FilePageFill> {
        let delta = (va - self.start) as usize;
        let src_off = self.file_off.saturating_add(delta);
        let copy_len = (PAGE_SIZE as usize)
            .min(self.valid_len.saturating_sub(delta))
            .min(self.file_len.saturating_sub(src_off));
        if copy_len == 0 {
            return None;
        }
        Some(FilePageFill {
            src_ptr: self.source_ptr(src_off, copy_len)?,
            src_off,
            copy_len,
        })
    }

    fn source_ptr(&self, offset: usize, len: usize) -> Option<*const u8> {
        if let Some(snapshot) = &self.snapshot {
            return Some(snapshot.range(offset, len)?.as_ptr());
        }
        self.file_addr.checked_add(offset)?.checked_add(len)?;
        Some((self.file_addr as *const u8).wrapping_add(offset))
    }
}

impl ProcMemRecord {
    /// The record once the low blocks of `addr..addr + len` have one
    /// permission for good. A block that code could already run from keeps
    /// what it has: it was writable and executable at once.
    fn prepare_settled_low_blocks(
        &self,
        addr: u64,
        len: usize,
        access: LowBlockAccessV1,
    ) -> Result<Self, Errno> {
        let end = addr.checked_add(len as u64).ok_or(EINVAL)?;
        let mut next = self.try_clone_for_mapping_transaction()?;
        for start in (addr..end).step_by(LOW_USER_BLOCK_SIZE as usize) {
            let block = next
                .low_blocks
                .iter_mut()
                .find(|block| block.start == start)
                .ok_or(EINVAL)?;
            if block.backing_ownership != MappingBackingOwnership::UserBlockPoolOwned
                || block.access != LowBlockAccessV1::General(false)
            {
                return Err(abi::errno::EACCES);
            }
            block.access = access;
        }
        let flags = next
            .areas
            .iter()
            .find(|area| area.start < end && area.end() > addr)
            .filter(|area| area.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned)
            .ok_or(EINVAL)?
            .flags;
        let _ = next.remove_overlaps(addr, len)?;
        next.areas.try_reserve(1).map_err(|_| ENOMEM)?;
        next.areas.push(Vma {
            start: addr,
            len,
            prot: access.prot(),
            flags,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserBlockPoolOwned,
        });
        next.areas.sort_unstable_by_key(|area| area.start);
        next.coalesce_adjacent_areas();
        Ok(next)
    }
}

/// The loader and unpublished mapping journal must agree on the permission
/// of every physical block, including a copied block in a child.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LowBlockAccessV1 {
    /// Ordinary low mappings and compact images whose loads share a block.
    General(bool),
    Read,
    ReadExecute,
    ReadWrite,
}

pub(crate) struct InitialLoadV1 {
    pub(crate) start: u64,
    pub(crate) size: u64,
    pub(crate) file_offset: u64,
    pub(crate) file_size: u64,
    pub(crate) alignment: u64,
    pub(crate) flags: u32,
}

impl LowBlockAccessV1 {
    /// The one permission a block can be settled on after it was written.
    fn settled(prot: u32) -> Option<Self> {
        [Self::Read, Self::ReadExecute, Self::ReadWrite]
            .into_iter()
            .find(|access| access.prot() == prot)
    }

    fn executable(self) -> bool {
        matches!(self, Self::General(true) | Self::ReadExecute)
    }

    fn writable(self) -> bool {
        matches!(self, Self::General(_) | Self::ReadWrite)
    }

    fn prot(self) -> u32 {
        PROT_READ
            | if self.executable() { PROT_EXEC } else { 0 }
            | if self.writable() { PROT_WRITE } else { 0 }
    }

    /// A block-aligned PT_LOAD commits the whole image to distinct blocks.
    /// No segment may fall back to compact permissions in such an image.
    pub(crate) fn initial(
        va: u64,
        entry: u64,
        loads: impl Iterator<Item = InitialLoadV1>,
    ) -> Option<Self> {
        let mut selected = None;
        let mut aligned = false;
        let mut invalid = false;
        let mut entry_in_text = false;
        for load in loads {
            let end = load.start.checked_add(load.size)?;
            aligned |= load.alignment >= LOW_USER_BLOCK_SIZE;
            invalid |= load.alignment != LOW_USER_BLOCK_SIZE
                || !load.start.is_multiple_of(LOW_USER_BLOCK_SIZE)
                || !load.file_offset.is_multiple_of(LOW_USER_BLOCK_SIZE)
                || load.file_size > load.size;
            let access = match load.flags {
                4 => Self::Read,
                5 => Self::ReadExecute,
                6 => Self::ReadWrite,
                _ => {
                    invalid = true;
                    continue;
                }
            };
            if access.executable()
                && (load.start..load.start.checked_add(load.file_size)?).contains(&entry)
            {
                entry_in_text = true;
            }
            if (load.start..end).contains(&va) && selected.replace(access).is_some() {
                invalid = true;
            }
        }
        if !aligned {
            return Some(Self::General(true));
        }
        if invalid || !entry_in_text || !va.is_multiple_of(LOW_USER_BLOCK_SIZE) {
            return None;
        }
        // Padding is zero-filled and cannot be executed or written.
        Some(selected.unwrap_or(Self::Read))
    }

    fn extend(self, requested: Self) -> Option<Self> {
        match (self, requested) {
            (Self::General(old), Self::General(new)) => Some(Self::General(old || new)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct LowUserBlock {
    start: u64,
    phys: u64,
    access: LowBlockAccessV1,
    backing_ownership: MappingBackingOwnership,
    allocator_identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BackingResourceWitness {
    res_id: ResId,
    owner: u32,
    generation: u16,
    key_id: u8,
    expiry: u32,
    incarnation: u64,
}

impl BackingResourceWitness {
    fn from_authority(
        res_id: ResId,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    ) -> Self {
        Self {
            res_id,
            owner: authority.meta.owner,
            generation: authority.meta.generation,
            key_id: authority.meta.key_id,
            expiry: authority.meta.expiry,
            incarnation: authority.incarnation,
        }
    }

    fn authority(self) -> crate::cap::res_table::ResAuthoritySnapshotV1 {
        crate::cap::res_table::ResAuthoritySnapshotV1 {
            meta: crate::cap::res_table::ResMeta {
                owner: self.owner,
                generation: self.generation,
                key_id: self.key_id,
                expiry: self.expiry,
            },
            incarnation: self.incarnation,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PageBackingProvenanceV1 {
    Frame,
    EndpointBar(crate::memory::endpoint_mmio_core::EndpointMmioLeafWitnessV1),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PageBackingReceipt {
    va: u64,
    physical: u64,
    backing_ownership: MappingBackingOwnership,
    resource: Option<BackingResourceWitness>,
    allocator_identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    provenance: PageBackingProvenanceV1,
    // R/W/X upper bound captured when this physical backing was admitted.
    // VMA policy changes cannot enlarge the authority of an external alias.
    permission_ceiling: u32,
}

impl PageBackingReceipt {
    fn permits_mapping_permissions(self, permissions: u32) -> bool {
        permissions & 7 & !self.permission_ceiling == 0
    }
    fn requires_composed_teardown(self) -> bool {
        self.resource.is_some()
            || matches!(self.provenance, PageBackingProvenanceV1::EndpointBar(_))
    }
}

include!("aarch64_page_inventory.rs");
include!("aarch64_el0_fault_window.rs");

/// Shared pages that a compatibility personality lends to ranges it reserved
/// with `ExternalBorrowed` ownership and populates on first touch. The source
/// keeps every page it names allocated while its range is published, and is
/// asked only under the exclusive writer of the address space it serves.
pub(crate) trait LazySharedPageSourceV1: Send + Sync {
    /// The allocator page and the R/W/X ceiling for the page at `va`, or None
    /// when no live shared range of this source covers it.
    fn page_at(
        &self,
        va: u64,
    ) -> Option<(
        crate::memory::allocator_provenance_core::AllocationIdentityV1,
        u32,
    )>;
}

/// The source of one address space. Two records agree when they name the same
/// owner object; the pages themselves stay in the resident inventory.
#[derive(Clone, Default)]
struct LazySharedSourceSlotV1(Option<alloc::sync::Arc<dyn LazySharedPageSourceV1>>);

impl PartialEq for LazySharedSourceSlotV1 {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(left), Some(right)) => core::ptr::addr_eq(
                alloc::sync::Arc::as_ptr(left),
                alloc::sync::Arc::as_ptr(right),
            ),
            _ => false,
        }
    }
}
impl Eq for LazySharedSourceSlotV1 {}

#[derive(Eq, PartialEq)]
struct ProcMemRecord {
    mmap_cursor: u64,
    areas: Vec<Vma>,
    file_maps: Vec<FileLazyMap>,
    low_blocks: Vec<LowUserBlock>,
    page_backings: PageBackingInventory,
    lazy_shared: LazySharedSourceSlotV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Fork needs the reconstruction policy, not a second copy of the resident
/// ownership inventory. Resident pages are admitted from the live exact
/// receipt under the page-table authority during staging.
struct ForkMetadataSnapshotV1 {
    mmap_cursor: u64,
    areas: Vec<Vma>,
    file_maps: Vec<FileLazyMap>,
    low_blocks: Vec<LowUserBlock>,
}

fn try_copy_proc_mem_slice<T: Clone>(source: &[T]) -> Result<Vec<T>, Errno> {
    let mut destination = Vec::new();
    destination
        .try_reserve_exact(source.len())
        .map_err(|_| ENOMEM)?;
    destination.extend_from_slice(source);
    Ok(destination)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkMetadataSnapshotV1 {
    fn try_child_record(&self) -> Result<ProcMemRecord, Errno> {
        // The block stage allocates physical blocks before registering them.
        // Keep its existing pre-effect capacity guarantee even though no old
        // block receipt is copied into the child.
        let mut low_blocks = Vec::new();
        low_blocks
            .try_reserve_exact(self.low_blocks.len())
            .map_err(|_| ENOMEM)?;
        Ok(ProcMemRecord {
            mmap_cursor: self.mmap_cursor,
            areas: try_copy_proc_mem_slice(&self.areas)?,
            file_maps: try_copy_proc_mem_slice(&self.file_maps)?,
            low_blocks,
            page_backings: PageBackingInventory::new(),
            // The child's own source arrives with the fork bindings.
            lazy_shared: LazySharedSourceSlotV1::default(),
        })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ForkSharedAllocatorPageV1 {
    pub(crate) va: u64,
    pub(crate) allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    pub(crate) permissions: u32,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A caller retains the actual source owner through memory publication and
/// transfers it to the child runtime. These scalar bindings identify exactly
/// which allocator aliases that owner is keeping alive; they are not custody.
pub(crate) struct ForkSharedAllocatorBindingsV1<'a> {
    pages: &'a [ForkSharedAllocatorPageV1],
    // The child's own source of lazily populated shared ranges. A resident
    // shared page without a binding is then left for the child's first touch.
    lazy_source: Option<alloc::sync::Arc<dyn LazySharedPageSourceV1>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<'a> ForkSharedAllocatorBindingsV1<'a> {
    pub(crate) fn from_sorted(pages: &'a [ForkSharedAllocatorPageV1]) -> Result<Self, Errno> {
        use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};
        for (n, page) in pages.iter().enumerate() {
            let allocation = page.allocation;
            if page.va == 0
                || page.va % PAGE_SIZE != 0
                || page.va.checked_add(PAGE_SIZE).is_none()
                || page.permissions & !7 != 0
                || allocation.physical_start() == 0
                || allocation.physical_start() % PAGE_SIZE != 0
                || allocation.domain() != AllocatorDomainV1::UserPage4K
                || allocation.class() != AllocationClassV1::UserData
                || allocation.byte_len() != PAGE_SIZE
                || allocation.allocation_id() == 0
                || allocation.generation() == 0
                || (n != 0 && pages[n - 1].va >= page.va)
            {
                return Err(EBUSY);
            }
        }
        Ok(Self {
            pages,
            lazy_source: None,
        })
    }

    pub(crate) fn with_lazy_source(
        mut self,
        source: alloc::sync::Arc<dyn LazySharedPageSourceV1>,
    ) -> Self {
        self.lazy_source = Some(source);
        self
    }

    /// A resident page of a lazily populated shared range that the caller
    /// did not bind. Resources, endpoint leaves and bound aliases are never
    /// skipped, and without a child source every shared page needs a binding.
    fn leaves_to_child_fault(
        &self,
        default: MappingBackingOwnership,
        receipt: PageBackingReceipt,
    ) -> bool {
        default == MappingBackingOwnership::ExternalBorrowed
            && receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
            && receipt.resource.is_none()
            && receipt.provenance == PageBackingProvenanceV1::Frame
            && self.get(receipt.va).is_none()
            && self
                .lazy_source
                .as_ref()
                .and_then(|source| source.page_at(receipt.va))
                .is_some_and(|(page, ceiling)| {
                    Some(page) == receipt.allocator_identity
                        && ceiling == receipt.permission_ceiling
                })
    }

    fn get(&self, va: u64) -> Option<ForkSharedAllocatorPageV1> {
        self.pages
            .binary_search_by_key(&va, |page| page.va)
            .ok()
            .map(|n| self.pages[n])
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        let next = self.pages.partition_point(|page| page.va < start);
        self.pages.get(next).is_some_and(|page| page.va < end)
    }

    fn first_unstaged(&self, child: &ProcMemRecord) -> Option<u64> {
        self.pages.iter().find_map(|page| {
            let present = child.page_backing(page.va).is_some_and(|receipt| {
                receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
                    && receipt.resource.is_none()
                    && receipt.allocator_identity == Some(page.allocation)
                    && receipt.physical == page.allocation.physical_start()
                    && receipt.provenance == PageBackingProvenanceV1::Frame
                    && receipt.permits_mapping_permissions(page.permissions)
            });
            (!present).then_some(page.va)
        })
    }

    fn maximum_backing_count(&self, active_pages: usize) -> Result<usize, Errno> {
        // General inaccessible ranges stay excluded. Only exact retained
        // dormant shared pages add a receipt/leaf obligation to active N.
        active_pages
            .checked_add(
                self.pages
                    .iter()
                    .filter(|page| page.permissions == 0)
                    .count(),
            )
            .ok_or(ENOMEM)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// VMA ownership is a fault-allocation default. An admitted Frame alias can
/// overlay an allocator-default VMA; the resident receipt selects every later
/// copy/borrow operation. Reverse drift and foreign provenance stay rejected.
fn fork_resident_backing_ownership(
    default: MappingBackingOwnership,
    receipt: PageBackingReceipt,
    permissions: u32,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
) -> Result<MappingBackingOwnership, Errno> {
    let actual = receipt.backing_ownership;
    if actual != default
        && !(default == MappingBackingOwnership::UserPagePoolOwned
            && actual == MappingBackingOwnership::ExternalBorrowed
            && receipt.provenance == PageBackingProvenanceV1::Frame)
    {
        return Err(EBUSY);
    }
    if actual == MappingBackingOwnership::ExternalBorrowed && receipt.resource.is_none() {
        let binding = shared.get(receipt.va).ok_or(EBUSY)?;
        if receipt.provenance != PageBackingProvenanceV1::Frame
            || receipt.allocator_identity != Some(binding.allocation)
            || receipt.physical != binding.allocation.physical_start()
            || permissions != binding.permissions
        {
            return Err(EBUSY);
        }
    }
    Ok(actual)
}

/// Only VMA protection policy changes here. Keep the live resident inventory,
/// its spare capacity and every backing identity through the descriptor edit.
/// The mutable borrow ties this plan to the exact locked record; an error or
/// dropped plan cannot replace another record or publish partial metadata.
struct PreparedProcMemProtectionV1<'a> {
    live: &'a mut ProcMemRecord,
    areas: ProtectionAreaEdit,
}

enum ProtectionAreaEdit {
    Replace(Vec<Vma>),
    WithinCapacity {
        slots: core::ops::Range<usize>,
        rows: [Vma; 3],
        count: usize,
    },
}

impl<'a> PreparedProcMemProtectionV1<'a> {
    fn prepare(
        live: &'a mut ProcMemRecord,
        addr: u64,
        len: usize,
        prot: u32,
    ) -> Result<Self, Errno> {
        if len != 0
            && let Some(end) = addr.checked_add(len as u64)
            && let Some(areas) = Self::single_area_edit(&live.areas, addr, end, prot)
        {
            live.validate_page_permission_ceiling(addr, len, prot)?;
            return Ok(Self { live, areas });
        }
        Self::prepare_with_reservation(live, addr, len, prot, |areas, capacity| {
            areas.try_reserve_exact(capacity).map_err(|_| ENOMEM)
        })
    }

    // Normal VMA updates preserve a sorted, coalesced map. A change wholly
    // inside one area can split it at most twice and merge with either neighbor.
    // Existing capacity makes exact-size splice infallible after descriptor apply.
    fn single_area_edit(
        areas: &Vec<Vma>,
        start: u64,
        end: u64,
        prot: u32,
    ) -> Option<ProtectionAreaEdit> {
        let slot = areas.partition_point(|area| area.end() <= start);
        let area = *areas.get(slot)?;
        if start < area.start || end > area.end() {
            return None;
        }
        let mut rows = [area; 3];
        let mut count = 1;
        if area.prot != prot {
            count = 0;
            for (lo, hi, rights) in [
                (area.start, start, area.prot),
                (start, end, prot),
                (end, area.end(), area.prot),
            ] {
                if lo < hi {
                    rows[count] = Vma {
                        start: lo,
                        len: (hi - lo) as usize,
                        prot: rights,
                        ..area
                    };
                    count += 1;
                }
            }
        }
        let mut slots = slot..slot + 1;
        if slot > 0 && areas[slot - 1].can_merge_with(&rows[0]) {
            let previous = areas[slot - 1];
            rows[0].start = previous.start;
            rows[0].len += previous.len;
            slots.start -= 1;
        }
        if let Some(next) = areas.get(slot + 1)
            && rows[count - 1].can_merge_with(next)
        {
            rows[count - 1].len += next.len;
            slots.end += 1;
        }
        if count.saturating_sub(slots.len()) > areas.capacity() - areas.len() {
            return None;
        }
        Some(ProtectionAreaEdit::WithinCapacity { slots, rows, count })
    }

    fn prepare_with_reservation(
        live: &'a mut ProcMemRecord,
        addr: u64,
        len: usize,
        prot: u32,
        reserve: impl FnOnce(&mut Vec<Vma>, usize) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        if len == 0 {
            return Err(abi::errno::EINVAL as Errno);
        }
        let end = addr.saturating_add(len as u64);
        if end <= addr {
            return Err(abi::errno::EINVAL as Errno);
        }
        live.validate_page_permission_ceiling(addr, len, prot)?;
        let mut updated = false;
        let capacity = live.areas.len().checked_add(2).ok_or(ENOMEM)?;
        let mut new_areas = Vec::new();
        reserve(&mut new_areas, capacity)?;
        if new_areas.capacity() < capacity {
            return Err(ENOMEM);
        }
        for &area in &live.areas {
            let area_end = area.start.saturating_add(area.len as u64);
            if end <= area.start || addr >= area_end {
                new_areas.push(area);
                continue;
            }
            updated = true;
            let overlap_start = addr.max(area.start);
            let overlap_end = end.min(area_end);
            if area.start < overlap_start {
                new_areas.push(Vma {
                    start: area.start,
                    len: (overlap_start - area.start) as usize,
                    prot: area.prot,
                    flags: area.flags,
                    zero_fill_on_discard: area.zero_fill_on_discard,
                    initial_exec_stack: area.initial_exec_stack,
                    backing_ownership: area.backing_ownership,
                });
            }
            if overlap_start < overlap_end {
                new_areas.push(Vma {
                    start: overlap_start,
                    len: (overlap_end - overlap_start) as usize,
                    prot,
                    flags: area.flags,
                    zero_fill_on_discard: area.zero_fill_on_discard,
                    initial_exec_stack: area.initial_exec_stack,
                    backing_ownership: area.backing_ownership,
                });
            }
            if overlap_end < area_end {
                new_areas.push(Vma {
                    start: overlap_end,
                    len: (area_end - overlap_end) as usize,
                    prot: area.prot,
                    flags: area.flags,
                    zero_fill_on_discard: area.zero_fill_on_discard,
                    initial_exec_stack: area.initial_exec_stack,
                    backing_ownership: area.backing_ownership,
                });
            }
        }
        if !updated {
            return Err(abi::errno::EINVAL as Errno);
        }
        ProcMemRecord::coalesce_areas(&mut new_areas);
        Ok(Self {
            live,
            areas: ProtectionAreaEdit::Replace(new_areas),
        })
    }

    /// The adapter moves its descriptor transaction into this callback, so a
    /// failed apply rolls it back before the VMA plan is dropped. Success
    /// publishes only the prepared areas; this suffix does not allocate.
    fn commit_with<T>(self, apply: impl FnOnce() -> Result<T, Errno>) -> Result<T, Errno> {
        let applied = apply()?;
        match self.areas {
            ProtectionAreaEdit::Replace(areas) => self.live.areas = areas,
            ProtectionAreaEdit::WithinCapacity { slots, rows, count } => {
                self.live.areas.splice(slots, rows[..count].iter().copied());
            }
        }
        Ok(applied)
    }
}

impl ProcMemRecord {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Capture a receipt only while the caller owns this exact allocation.
    fn owned_page_receipt_exact(
        va: u64,
        allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        observe_resource: impl FnOnce(u64) -> Option<BackingResourceWitness>,
        observe_exact: impl FnOnce(
            crate::memory::allocator_provenance_core::AllocationIdentityV1,
        ) -> Option<
            crate::memory::allocator_provenance_core::LiveAllocationWitnessV1,
        >,
    ) -> Result<PageBackingReceipt, Errno> {
        let physical = allocation.physical_start();
        if va & (PAGE_SIZE - 1) != 0 || physical & (PAGE_SIZE - 1) != 0 {
            return Err(abi::errno::EINVAL as Errno);
        }
        if observe_resource(physical).is_some() {
            return Err(abi::errno::EINVAL as Errno);
        }
        let observed_allocation = observe_exact(allocation).map(|witness| witness.identity());
        if !crate::memory::page_resource_publication::page_backing_identity_matches(
            crate::memory::proc_mem_group_exit_core::BackingOwnershipClassV1::UserPagePoolOwned,
            physical,
            Some(allocation),
            None,
            observed_allocation,
            None,
        ) {
            return Err(abi::errno::EINVAL as Errno);
        }
        Ok(PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 7,
            va,
            physical,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
            resource: None,
            allocator_identity: Some(allocation),
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Register the allocation already retained by the unpublished fork owner.
    /// Observations validate that identity; they do not acquire mapping custody.
    fn replace_owned_page_backing_exact(
        &mut self,
        va: u64,
        allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        observe_resource: impl FnOnce(u64) -> Option<BackingResourceWitness>,
        observe_exact: impl FnOnce(
            crate::memory::allocator_provenance_core::AllocationIdentityV1,
        ) -> Option<
            crate::memory::allocator_provenance_core::LiveAllocationWitnessV1,
        >,
    ) -> Result<Option<PageBackingReceipt>, Errno> {
        let receipt =
            Self::owned_page_receipt_exact(va, allocation, observe_resource, observe_exact)?;
        if let Some(existing) = self.page_backings.get_va(va) {
            if existing.provenance != PageBackingProvenanceV1::Frame {
                return Err(abi::errno::EPERM as Errno);
            }
        }
        self.page_backings.replace_reserved(receipt)
    }

    #[cfg(test)]
    fn update_range_prot(&mut self, addr: u64, len: usize, prot: u32) -> Result<(), Errno> {
        PreparedProcMemProtectionV1::prepare(self, addr, len, prot)?.commit_with(|| Ok(()))
    }

    /// Pure pre-effect check shared by the privileged mprotect adapter and
    /// host metadata tests, including anonymous VMAs with external leaves.
    fn validate_page_permission_ceiling(
        &self,
        start: u64,
        len: usize,
        prot: u32,
    ) -> Result<(), Errno> {
        let end = start
            .checked_add(len as u64)
            .ok_or(abi::errno::EINVAL as Errno)?;
        if len == 0 || prot & !7 != 0 {
            return Err(abi::errno::EINVAL as Errno);
        }
        if self.low_blocks.iter().any(|block| {
            !matches!(block.access, LowBlockAccessV1::General(_))
                && block.start < end
                && start < block.start + LOW_USER_BLOCK_SIZE
                && prot != block.access.prot()
        }) {
            return Err(abi::errno::EACCES);
        }
        if prot & !PROT_READ != 0
            && self.file_maps[self.overlapping_file_maps(start, end)]
                .iter()
                .any(|mapping| {
                    mapping
                        .maximum_prot
                        .is_some_and(|ceiling| prot & !ceiling != 0)
                })
        {
            return Err(abi::errno::EACCES);
        }
        if self
            .page_backings
            .any_overlapping(start, end, |page| prot & !page.permission_ceiling != 0)
        {
            return Err(abi::errno::EPERM as Errno);
        }
        Ok(())
    }

    /// Metadata only. The adapter supplies a ceiling from its held exact CAP
    /// batch; this method neither looks up nor manufactures authority.
    fn replace_external_page_backing_with_ceiling(
        &mut self,
        va: u64,
        physical: u64,
        resource: BackingResourceWitness,
        ceiling: u32,
    ) -> Result<Option<PageBackingReceipt>, Errno> {
        if va & (PAGE_SIZE - 1) != 0
            || physical == 0
            || physical & (PAGE_SIZE - 1) != 0
            || u64::from(resource.res_id.payload()) << 12 != physical
            || ceiling & !7 != 0
        {
            return Err(abi::errno::EINVAL as Errno);
        }
        let next = PageBackingReceipt {
            va,
            physical,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: Some(resource),
            allocator_identity: None,
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: ceiling,
        };
        if let Some(existing) = self.page_backings.get_va(va) {
            if existing.provenance != PageBackingProvenanceV1::Frame
                || existing.backing_ownership != MappingBackingOwnership::ExternalBorrowed
            {
                return Err(abi::errno::EPERM as Errno);
            }
        }
        self.page_backings.replace_reserved(next)
    }

    /// Pure staged metadata for one allocator-owned initial-image block. The
    /// privileged builder retains the allocation and validates its live ledger.
    fn prepare_initial_image_low_block(
        &self,
        start: u64,
        identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        access: LowBlockAccessV1,
    ) -> Result<Self, Errno> {
        use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};
        let end = start
            .checked_add(LOW_USER_BLOCK_SIZE)
            .ok_or(abi::errno::EINVAL as Errno)?;
        if end > LOW_USER_LIMIT
            || start % LOW_USER_BLOCK_SIZE != 0
            || identity.domain() != AllocatorDomainV1::UserBlock2M
            || identity.class() != AllocationClassV1::LowUserBlock
            || identity.physical_start() == 0
            || identity.physical_start() % LOW_USER_BLOCK_SIZE != 0
            || identity.byte_len() != LOW_USER_BLOCK_SIZE
            || identity.allocation_id() == 0
            || identity.generation() == 0
        {
            return Err(abi::errno::EINVAL as Errno);
        }
        if self
            .areas
            .iter()
            .any(|area| area.start < end && area.end() > start)
            || self
                .low_blocks
                .iter()
                .any(|block| block.start == start || block.phys == identity.physical_start())
            || self.page_backings.has_va_in(start, end)
        {
            return Err(EBUSY);
        }
        let mut next = self.try_clone_for_mapping_transaction()?;
        next.low_blocks.try_reserve_exact(1).map_err(|_| ENOMEM)?;
        // Match the staged descriptor exactly.
        // munmap's block lifetime is derived from these owned virtual ranges.
        next.register_range_with_ownership(
            start,
            LOW_USER_BLOCK_SIZE as usize,
            access.prot(),
            0,
            MappingBackingOwnership::UserBlockPoolOwned,
        )?;
        next.low_blocks.push(LowUserBlock {
            start,
            phys: identity.physical_start(),
            access,
            backing_ownership: MappingBackingOwnership::UserBlockPoolOwned,
            allocator_identity: identity,
        });
        Ok(next)
    }

    fn low_block_has_vma_in(areas: &[Vma], block: LowUserBlock) -> bool {
        let block_end = block.start.saturating_add(LOW_USER_BLOCK_SIZE);
        areas.iter().any(|area| {
            let area_end = area.end();
            area.start < block_end && area_end > block.start
        })
    }

    /// Build a complete, independently owned ProcMem image without invoking
    /// `Vec::clone`'s abort-on-OOM allocation path.  Descriptor transactions
    /// using a full snapshot publish a value produced by this constructor:
    /// vector allocation is a recoverable mutation-zero failure. A single
    /// fresh page can instead retain a preallocated PreparedProcMemRecord.
    fn try_clone_for_mapping_transaction(&self) -> Result<ProcMemRecord, Errno> {
        Ok(ProcMemRecord {
            mmap_cursor: self.mmap_cursor,
            areas: try_copy_proc_mem_slice(&self.areas)?,
            file_maps: try_copy_proc_mem_slice(&self.file_maps)?,
            low_blocks: try_copy_proc_mem_slice(&self.low_blocks)?,
            page_backings: self.page_backings.try_clone()?,
            lazy_shared: self.lazy_shared.clone(),
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn try_snapshot_for_fork(&self) -> Result<ForkMetadataSnapshotV1, Errno> {
        Ok(ForkMetadataSnapshotV1 {
            mmap_cursor: self.mmap_cursor,
            areas: try_copy_proc_mem_slice(&self.areas)?,
            file_maps: try_copy_proc_mem_slice(&self.file_maps)?,
            low_blocks: try_copy_proc_mem_slice(&self.low_blocks)?,
        })
    }
}

impl ProcMemRecord {
    fn private_writable_bytes(&self) -> u64 {
        self.areas
            .iter()
            .filter(|v| v.private_writable())
            .fold(0, |total: u64, v| total.saturating_add(v.len as u64))
    }

    fn private_writable_within(&self, range: Option<(u64, usize)>) -> u64 {
        let Some((start, len)) = range else {
            return 0;
        };
        let end = start.saturating_add(len as u64);
        self.areas_ending_after(start)
            .iter()
            .take_while(|area| area.start < end)
            .filter(|area| area.private_writable())
            .map(|area| area.bytes_within(start, end))
            .sum()
    }

    fn check_private_growth(&self, ceiling: u64, added: u64, removed: u64) -> Result<(), Errno> {
        if ceiling != u64::MAX
            && added > removed
            && self
                .private_writable_bytes()
                .saturating_add(added - removed)
                > ceiling
        {
            return Err(ENOMEM);
        }
        Ok(())
    }

    #[cfg(any(kagiroi_linux_personality_active, test))]
    fn has_private_futex_word(&self, address: u64) -> bool {
        let Some(end) = address.checked_add(4) else {
            return false;
        };
        address != 0
            && address & 3 == 0
            && self.find_vma(address).is_some_and(|v| {
                v.start <= address
                    && end <= v.end()
                    && v.flags & MAP_TYPE_MASK == MAP_PRIVATE
                    && v.prot & (PROT_READ | PROT_WRITE) == (PROT_READ | PROT_WRITE)
            })
    }

    #[cfg(any(kagiroi_linux_personality_active, test))]
    fn user_regions(
        &self,
        user_address: impl Fn(u64) -> bool,
    ) -> Result<Vec<UserRegionInfo>, Errno> {
        let mut regions = Vec::new();
        let mut append = |area: Vma, first: u64, end: u64| -> Result<(), Errno> {
            if first >= end || !user_address(first) || !user_address(end - 1) {
                return Ok(());
            }
            let mut emit = |start: u64, end: u64, file_offset: u64| -> Result<(), Errno> {
                regions.try_reserve(1).map_err(|_| ENOMEM)?;
                regions.push(UserRegionInfo {
                    start,
                    end,
                    prot: area.prot,
                    flags: area.flags,
                    file_offset,
                });
                Ok(())
            };
            let mut cursor = first;
            for map in &self.file_maps[self.overlapping_file_maps(first, end)] {
                // Only a registered original image retains its file offset. Copy-on-write
                // backing and captured byte windows contain implementation-private offsets.
                if map.snapshot.is_some() {
                    continue;
                }
                let start = first.max(map.start);
                if cursor < start {
                    emit(cursor, start, 0)?;
                }
                cursor = end.min(map.start.saturating_add(map.len as u64));
                let offset = (map.file_off as u64)
                    .checked_add(start - map.start)
                    .ok_or(abi::errno::EINVAL as Errno)?;
                emit(start, cursor, offset)?;
            }
            if cursor < end {
                emit(cursor, end, 0)?;
            }
            Ok(())
        };
        for &area in &self.areas {
            append(area, area.start, area.end())?;
        }
        Ok(regions)
    }

    /// Protection policy of one faulting page.
    fn fault_area(&self, address: u64) -> Option<Vma> {
        self.find_vma(address)
    }

    // Published mappings are disjoint and sorted by base. The previous area
    // ends at or before the address, including when it is exactly on a boundary.
    fn areas_ending_after(&self, address: u64) -> &[Vma] {
        &self.areas[self.areas.partition_point(|area| area.end() <= address)..]
    }

    fn find_vma(&self, address: u64) -> Option<Vma> {
        let end = self.areas.partition_point(|area| area.start <= address);
        let area = *self.areas.get(end.checked_sub(1)?)?;
        (address < area.end()).then_some(area)
    }

    /// No VMA and no program break page lies in the range. Growing a mapping
    /// in place needs this: a range that is only partly mapped is not free.
    fn range_is_vacant(&self, start: u64, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = start.checked_add(len as u64) else {
            return false;
        };
        self.areas_ending_after(start)
            .first()
            .is_none_or(|area| area.start >= end)
    }

    fn range_is_mapped(&self, start: u64, len: usize) -> bool {
        self.range_has_areas(start, len, |_| true)
    }

    fn range_has_areas(&self, start: u64, len: usize, accepts: impl Fn(Vma) -> bool) -> bool {
        if len == 0 {
            return true;
        }
        let end = start.saturating_add(len as u64);
        let mut cursor = start;
        for area in self.areas_ending_after(start) {
            if area.start > cursor || !accepts(*area) {
                return false;
            }
            cursor = area.end();
            if cursor >= end {
                return true;
            }
        }
        false
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn can_inherit_unfaulted_file_page(&self, va: u64, expected: FilePageFill) -> bool {
        let Some(end) = va.checked_add(PAGE_SIZE) else {
            return false;
        };
        va >= LOW_USER_LIMIT
            && va % PAGE_SIZE == 0
            && self.page_backing(va).is_none()
            && self.find_vma(va).is_some_and(|area| {
                end <= area.end()
                    && area.flags & MAP_TYPE_MASK == MAP_PRIVATE
                    && area.prot & PROT_WRITE != 0
                    && area.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
            })
            && file_fill_for_page_from_maps(&self.file_maps, va) == Some(expected)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn can_inherit_fork_holes(
        &self,
        start: u64,
        end: u64,
        area: Option<Vma>,
        files: &[FileLazyMap],
    ) -> bool {
        if self.page_backings.has_va_in(start, end) {
            return false;
        }
        if start < LOW_USER_LIMIT {
            // The batch is wholly inside one immutable file span and the exact
            // same saved VMA. Endpoints suffice because its source is linear.
            let Some(area) = area else { return false };
            let Some(last) = end.checked_sub(PAGE_SIZE) else {
                return false;
            };
            let Some(file) = file_mapping_at(&self.file_maps, start) else {
                return false;
            };
            return start <= last
                && self.find_vma(start) == Some(area)
                && self.low_immutable_image_page(area, start)
                && self.low_immutable_image_page(area, last)
                && last < file.start.saturating_add(file.len as u64)
                && file_mapping_at(files, start) == Some(file);
        }
        // The scalar fork faults in only writable file-backed pages. Retain
        // its exact live/snapshot byte-source and ownership comparison for each.
        let Some(area) = area.filter(|area| area.prot & PROT_WRITE != 0) else {
            return true;
        };
        let next = files.partition_point(|map| map.start.saturating_add(map.len as u64) <= start);
        if files.get(next).is_none_or(|map| map.start >= end) {
            return true;
        }
        (start..end).step_by(PAGE_SIZE as usize).all(|va| {
            file_fill_for_page_from_maps(files, va).is_none_or(|expected| {
                area.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
                    && self.can_inherit_unfaulted_file_page(va, expected)
            })
        })
    }

    fn reserve_page_backings(&mut self, additional: usize) -> Result<(), Errno> {
        self.page_backings
            .try_reserve(additional)
            .map_err(|_| ENOMEM)
    }

    fn record_exact_page_backing(
        &mut self,
        next: PageBackingReceipt,
    ) -> Result<Option<PageBackingReceipt>, Errno> {
        if let Some(previous) = self.page_backings.get_va(next.va) {
            return if previous == next {
                Ok(Some(previous))
            } else {
                Err(EBUSY)
            };
        }
        self.page_backings.insert_reserved(next)?;
        Ok(None)
    }

    fn page_backing(&self, va: u64) -> Option<PageBackingReceipt> {
        self.page_backings.get_va(va)
    }

    fn take_page_backing(&mut self, va: u64) -> Option<PageBackingReceipt> {
        self.page_backings.take(va)
    }

    fn register_range_with_ownership(
        &mut self,
        start: u64,
        len: usize,
        prot: u32,
        flags: u32,
        backing_ownership: MappingBackingOwnership,
    ) -> Result<(), Errno> {
        if len == 0 {
            return Ok(());
        }
        let len = align_up_usize(len, PAGE_SIZE as usize);
        if len == 0 {
            return Ok(());
        }
        let _ = self.remove_overlaps(start, len)?;
        self.areas.try_reserve(1).map_err(|_| ENOMEM)?;
        self.areas.push(Vma {
            start,
            len,
            prot,
            flags,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership,
        });
        self.coalesce_adjacent_areas();
        Ok(())
    }

    /// A missing low leaf is legal only when a private immutable archive
    /// mapping supplies all of it. Coarse, anonymous and writable low pages
    /// keep the existing exact resident-backing requirement.
    fn low_immutable_image_page(&self, area: Vma, va: u64) -> bool {
        let Some(end) = va.checked_add(PAGE_SIZE) else {
            return false;
        };
        if !abi::rootfs::low_initial_image_span(va, end)
            || va < area.start
            || end > area.end()
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            || area.flags & MAP_TYPE_MASK != MAP_PRIVATE
            || area.prot & PROT_WRITE != 0
        {
            return false;
        }
        file_mapping_at(&self.file_maps, va).is_some_and(|file| {
            file.snapshot.is_none()
                && matches!(file.maximum_prot, Some(1 | 5))
                && file
                    .page_fill(va)
                    .is_some_and(|fill| fill.copy_len == PAGE_SIZE as usize)
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn can_inherit_low_archive_page(&self, va: u64, expected: FilePageFill) -> bool {
        self.page_backing(va).is_none()
            && self
                .find_vma(va)
                .is_some_and(|area| self.low_immutable_image_page(area, va))
            && file_fill_for_page_from_maps(&self.file_maps, va) == Some(expected)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Reserve only metadata in an unpublished record. Initial writes and
    /// reads use the regular private anonymous fault path after publication.
    fn install_zero_image_range(&mut self, start: u64, bytes: u64) -> Result<(), Errno> {
        if !abi::image_replacement::own_zero_range_v1(start, bytes) {
            return Err(abi::errno::EINVAL);
        }
        let len = usize::try_from(bytes).map_err(|_| abi::errno::EINVAL)?;
        let end = start + bytes;
        if !self.range_is_vacant(start, len)
            || !self.overlapping_file_maps(start, end).is_empty()
            || self.page_backings.has_va_in(start, end)
        {
            return Err(EBUSY);
        }
        self.commit_range_metadata(
            start,
            len,
            false,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | abi::linux_memory::MAP_FIXED,
            true,
        )
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn install_immutable_image_range(
        &mut self,
        req: &abi::rootfs::InitialImageFileRangeV1,
        file: &'static [u8],
    ) -> Result<(), Errno> {
        if !req.canonical() || file.len() as u64 != req.file_len {
            return Err(abi::errno::EINVAL);
        }
        let start = req.target;
        let len = req.len as usize;
        let end = start + req.len;
        let slots = self.overlapping_file_maps(start, end);
        if !self.range_is_vacant(start, len)
            || !slots.is_empty()
            || self.page_backings.has_va_in(start, end)
        {
            return Err(EBUSY);
        }
        let prot = req.permissions as u32;
        let source = FileLazyMap {
            maximum_prot: Some(prot),
            snapshot: None,
            start,
            len,
            file_addr: file.as_ptr() as usize,
            file_len: file.len(),
            file_off: req.file_offset as usize,
            valid_len: len,
        };
        self.file_maps.try_reserve(1).map_err(|_| ENOMEM)?;
        self.commit_range_metadata(start, len, false, prot, MAP_PRIVATE, false)?;
        self.file_maps.insert(slots.start, source);
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Image pages are sorted and unique when the unpublished builder finishes.
    /// Emit one VMA per adjacent equal-permission run instead of one per page.
    fn append_sorted_image_area(&mut self, area: Vma) -> Result<(), Errno> {
        let end = area.start.checked_add(area.len as u64).ok_or(ENOMEM)?;
        if let Some(last) = self.areas.last_mut() {
            if area.start < last.end() {
                return Err(abi::errno::EINVAL as Errno);
            }
            if last.can_merge_with(&area) {
                last.len = (end - last.start) as usize;
                return Ok(());
            }
        }
        self.areas.try_reserve(1).map_err(|_| ENOMEM)?;
        self.areas.push(area);
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Reserve every possible VMA/file split before changing any page descriptor.
    /// Removing disjoint intervals can only split pieces of an original row.
    fn prepare_external_unmap(&mut self, ranges: &[(u64, u64)]) -> Result<(), Errno> {
        let mut area_growth = 0;
        let mut file_growth = 0;
        let mut previous_end = 0;
        for &(start, len) in ranges {
            let end = start.checked_add(len).ok_or(abi::errno::EINVAL as Errno)?;
            if len == 0 || start < previous_end {
                return Err(abi::errno::EINVAL as Errno);
            }
            previous_end = end;
            if self
                .areas_ending_after(start)
                .first()
                .is_some_and(|area| area.start < start && end < area.end())
            {
                area_growth += 1;
            }
            let files = self.overlapping_file_maps(start, end);
            if self.file_maps[files].first().is_some_and(|map| {
                map.start < start && end < map.start.saturating_add(map.len as u64)
            }) {
                file_growth += 1;
            }
        }
        self.areas
            .try_reserve_exact(area_growth)
            .map_err(|_| ENOMEM)?;
        self.file_maps
            .try_reserve_exact(file_growth)
            .map_err(|_| ENOMEM)?;
        Ok(())
    }

    /// The same exclusive record stays locked through reservation, descriptor
    /// apply and publication. This suffix consumes existing storage only.
    fn commit_unmap_metadata_range(&mut self, start: u64, end: u64) {
        let first = self.areas.partition_point(|area| area.end() <= start);
        let count = self.areas[first..].partition_point(|area| area.start < end);
        commit_removed_ranges(&mut self.areas, first..first + count, |area| {
            split_removed_area(*area, start, end)
        });
        Self::coalesce_areas(&mut self.areas);
        let files = self.overlapping_file_maps(start, end);
        commit_removed_ranges(&mut self.file_maps, files, |map| {
            split_removed_file(map, start, end)
        });
        self.page_backings.remove_range(start, end);
    }

    fn coalesce_adjacent_areas(&mut self) {
        Self::coalesce_areas(&mut self.areas);
    }

    fn coalesce_areas(areas: &mut Vec<Vma>) {
        if areas.len() < 2 {
            return;
        }
        areas.sort_unstable_by_key(|v| v.start);
        let original_len = areas.len();
        let mut write_index = 0usize;
        for read_index in 0..original_len {
            let area = areas[read_index];
            if area.len == 0 {
                continue;
            }
            if write_index != 0
                && let Some(last) = areas.get_mut(write_index - 1)
                && last.can_merge_with(&area)
            {
                last.len = last.len.saturating_add(area.len);
                continue;
            }
            areas[write_index] = area;
            write_index += 1;
        }
        areas.truncate(write_index);
    }

    fn overlapping_file_maps(&self, start: u64, end: u64) -> core::ops::Range<usize> {
        let first = self
            .file_maps
            .partition_point(|map| map.start.saturating_add(map.len as u64) <= start);
        let count = self.file_maps[first..].partition_point(|map| map.start < end);
        first..first + count
    }

    fn replace_file_range(
        &mut self,
        start: u64,
        end: u64,
        replacement: Option<FileLazyMap>,
    ) -> Result<(), Errno> {
        let slots = self.overlapping_file_maps(start, end);
        let old = &self.file_maps[slots.clone()];
        if old.is_empty() && replacement.is_none() {
            return Ok(());
        }
        // Only the two outer fragments can survive. Use a stack buffer and
        // reserve the exact growth before changing any live metadata.
        let head = old.first().and_then(|map| {
            let [head, _] = split_removed_file(map, start, end);
            head
        });
        let tail = old.last().and_then(|map| {
            let [_, tail] = split_removed_file(map, start, end);
            tail
        });
        let rows = [head, replacement, tail];
        let count = rows.iter().flatten().count();
        self.file_maps
            .try_reserve(count.saturating_sub(slots.len()))
            .map_err(|_| ENOMEM)?;
        let index = slots.start;
        self.file_maps.drain(slots);
        for (offset, map) in rows.into_iter().flatten().enumerate() {
            self.file_maps.insert(index + offset, map);
        }
        Ok(())
    }

    /// Visit only actual overlapping ranges. This selector creates no mapping
    /// authority and never reserves one slot per unrelated resident receipt.
    fn visit_unmap_ranges(
        &self,
        addr: u64,
        end: u64,
        mut visit: impl FnMut((u64, usize)) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        // L2 BLOCK receipts use the adapter's exact block/TLBI/free journal,
        // not its 4K TABLE-leaf journal. Splitting a block is not implemented.
        for block in &self.low_blocks {
            let block_end = block.start.checked_add(LOW_USER_BLOCK_SIZE).ok_or(EBUSY)?;
            if addr < block_end && end > block.start && (addr > block.start || end < block_end) {
                return Err(abi::errno::EINVAL as Errno);
            }
        }
        let first = self.areas.partition_point(|area| area.end() <= addr);
        for area in self.areas[first..]
            .iter()
            .take_while(|area| area.start < end)
        {
            let start = addr.max(area.start);
            let stop = end.min(area.end());
            let mut cursor = start;
            while cursor < stop {
                if let Some(block) = self.low_blocks.iter().find(|block| {
                    block.start <= cursor && cursor < block.start + LOW_USER_BLOCK_SIZE
                }) {
                    cursor = stop.min(block.start + LOW_USER_BLOCK_SIZE);
                    continue;
                }
                let next = self
                    .low_blocks
                    .iter()
                    .map(|block| block.start)
                    .filter(|block_start| *block_start > cursor && *block_start < stop)
                    .min()
                    .unwrap_or(stop);
                visit((cursor, (next - cursor) as usize))?;
                cursor = next;
            }
        }
        self.page_backings
            .visit_external_starts_in(addr, end, |receipt| {
                if receipt.va & (PAGE_SIZE - 1) != 0
                    || receipt
                        .va
                        .checked_add(PAGE_SIZE)
                        .is_none_or(|stop| stop > end)
                {
                    return Err(abi::errno::EINVAL as Errno);
                }
                visit((receipt.va, PAGE_SIZE as usize))
            })
    }

    #[cfg(test)]
    fn unmap_ranges(&self, addr: u64, len: usize) -> Result<Vec<(u64, usize)>, Errno> {
        self.unmap_ranges_with_reservation(addr, len, &mut |_| Ok(()))
    }

    fn unmap_ranges_with_reservation(
        &self,
        addr: u64,
        len: usize,
        before_reserve: &mut impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<Vec<(u64, usize)>, Errno> {
        let end = addr
            .checked_add(len as u64)
            .ok_or(abi::errno::EINVAL as Errno)?;
        let mut count = 0usize;
        self.visit_unmap_ranges(addr, end, |_| {
            count = count.checked_add(1).ok_or(ENOMEM)?;
            Ok(())
        })?;
        let mut ranges = Vec::new();
        reserve_range_metadata_vec(&mut ranges, count, before_reserve)?;
        self.visit_unmap_ranges(addr, end, |range| {
            ranges.push(range);
            Ok(())
        })?;
        ranges.sort_unstable_by_key(|(start, _)| *start);
        let mut written = 0;
        for index in 0..ranges.len() {
            let (start, size) = ranges[index];
            let stop = start
                .checked_add(size as u64)
                .ok_or(abi::errno::EINVAL as Errno)?;
            if written != 0 {
                let (previous, size) = ranges[written - 1];
                let previous_end = previous
                    .checked_add(size as u64)
                    .ok_or(abi::errno::EINVAL as Errno)?;
                if start <= previous_end {
                    ranges[written - 1].1 = (stop.max(previous_end) - previous) as usize;
                    continue;
                }
            }
            ranges[written] = (start, size);
            written += 1;
        }
        ranges.truncate(written);
        Ok(ranges)
    }

    fn remove_overlaps(&mut self, addr: u64, len: usize) -> Result<Vec<(u64, usize)>, Errno> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let end = addr.saturating_add(len as u64);
        let mut overlaps = Vec::new();
        overlaps
            .try_reserve_exact(self.areas.len())
            .map_err(|_| ENOMEM)?;
        let area_capacity = self.areas.len().checked_mul(2).ok_or(ENOMEM)?;
        let mut new_areas = Vec::new();
        new_areas
            .try_reserve_exact(area_capacity)
            .map_err(|_| ENOMEM)?;
        for area in self.areas.drain(..) {
            let area_end = area.start.saturating_add(area.len as u64);
            if end <= area.start || addr >= area_end {
                new_areas.push(area);
                continue;
            }
            let overlap_start = addr.max(area.start);
            let overlap_end = end.min(area_end);
            if overlap_start < overlap_end {
                overlaps.push((overlap_start, (overlap_end - overlap_start) as usize));
            }
            if area.start < overlap_start {
                new_areas.push(Vma {
                    start: area.start,
                    len: (overlap_start - area.start) as usize,
                    prot: area.prot,
                    flags: area.flags,
                    zero_fill_on_discard: area.zero_fill_on_discard,
                    initial_exec_stack: area.initial_exec_stack,
                    backing_ownership: area.backing_ownership,
                });
            }
            if overlap_end < area_end {
                new_areas.push(Vma {
                    start: overlap_end,
                    len: (area_end - overlap_end) as usize,
                    prot: area.prot,
                    flags: area.flags,
                    zero_fill_on_discard: area.zero_fill_on_discard,
                    initial_exec_stack: area.initial_exec_stack,
                    backing_ownership: area.backing_ownership,
                });
            }
        }
        self.areas = new_areas;
        self.coalesce_adjacent_areas();
        self.replace_file_range(addr, end, None)?;
        self.page_backings.remove_range(addr, end);
        Ok(overlaps)
    }
}

/// Reserve before any effect. The callback observes the actual requested Vec
/// allocation size (zero when spare capacity already suffices), not a page cap.
fn reserve_range_metadata_vec<T>(
    values: &mut Vec<T>,
    additional: usize,
    before: &mut impl FnMut(usize) -> Result<(), Errno>,
) -> Result<(), Errno> {
    let needed = values.len().checked_add(additional).ok_or(ENOMEM)?;
    let bytes = if needed > values.capacity() {
        needed
            .checked_mul(core::mem::size_of::<T>())
            .ok_or(ENOMEM)?
    } else {
        0
    };
    before(bytes)?;
    values.try_reserve_exact(additional).map_err(|_| ENOMEM)
}

fn split_removed_area(area: Vma, start: u64, end: u64) -> [Option<Vma>; 2] {
    if end <= area.start || start >= area.end() {
        return [Some(area), None];
    }
    let lo = start.max(area.start);
    let hi = end.min(area.end());
    [
        (area.start < lo).then_some(Vma {
            len: (lo - area.start) as usize,
            ..area
        }),
        (hi < area.end()).then_some(Vma {
            start: hi,
            len: (area.end() - hi) as usize,
            ..area
        }),
    ]
}

fn split_removed_file(map: &FileLazyMap, start: u64, end: u64) -> [Option<FileLazyMap>; 2] {
    let map_end = map.start.saturating_add(map.len as u64);
    if end <= map.start || start >= map_end {
        return [Some(map.clone()), None];
    }
    let lo = start.max(map.start);
    let hi = end.min(map_end);
    let head_len = (lo - map.start) as usize;
    let head_valid = core::cmp::min(map.valid_len, head_len);
    let consumed = (hi - map.start) as usize;
    let tail_len = (map_end - hi) as usize;
    let tail_valid = core::cmp::min(map.valid_len.saturating_sub(consumed), tail_len);
    [
        (head_valid != 0).then(|| FileLazyMap {
            len: head_len,
            valid_len: head_valid,
            ..map.clone()
        }),
        (tail_valid != 0).then(|| FileLazyMap {
            start: hi,
            len: tail_len,
            file_off: map.file_off.saturating_add(consumed),
            valid_len: tail_valid,
            ..map.clone()
        }),
    ]
}

/// Recompute pure edits under the same exclusive live borrow. All possible
/// split growth was reserved before descriptor apply; reverse edits preserve
/// unaffected order and cannot overwrite a source element still to be visited.
fn commit_removed_ranges<T>(
    values: &mut Vec<T>,
    range: core::ops::Range<usize>,
    split: impl Fn(&T) -> [Option<T>; 2],
) {
    for index in range.rev() {
        match split(&values[index]) {
            [None, None] => {
                values.remove(index);
            }
            [Some(value), None] | [None, Some(value)] => values[index] = value,
            [Some(head), Some(tail)] => {
                assert!(values.len() < values.capacity(), "unprepared range split");
                values[index] = head;
                values.insert(index + 1, tail);
            }
        }
    }
}

/// An exclusive borrow of the actual locked record, not a second resident
/// inventory. Drop/fallible preparation changes no logical metadata. The only
/// owned lists contain overlapping descriptor ranges and retired low blocks.
struct PreparedProcMemUnmapV1<'a> {
    live: &'a mut ProcMemRecord,
    start: u64,
    end: u64,
    ranges: Vec<(u64, usize)>,
    low_blocks: Vec<LowUserBlock>,
}
impl<'a> PreparedProcMemUnmapV1<'a> {
    fn prepare(live: &'a mut ProcMemRecord, start: u64, len: usize) -> Result<Self, Errno> {
        Self::prepare_with_reservation(live, start, len, |_| Ok(()))
    }
    fn prepare_with_reservation(
        live: &'a mut ProcMemRecord,
        start: u64,
        len: usize,
        mut before: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        let end = start
            .checked_add(len as u64)
            .ok_or(abi::errno::EINVAL as Errno)?;
        if len == 0 {
            return Err(abi::errno::EINVAL as Errno);
        }
        let ranges = live.unmap_ranges_with_reservation(start, len, &mut before)?;
        // Unrelated stale blocks, even without a VMA, belong to another range.
        let retired = |block: LowUserBlock| {
            start < block.start.saturating_add(LOW_USER_BLOCK_SIZE)
                && end > block.start
                && !live.areas.iter().any(|area| {
                    split_removed_area(*area, start, end)
                        .into_iter()
                        .flatten()
                        .any(|remaining| {
                            ProcMemRecord::low_block_has_vma_in(
                                core::slice::from_ref(&remaining),
                                block,
                            )
                        })
                })
        };
        let count = live
            .low_blocks
            .iter()
            .filter(|block| retired(**block))
            .count();
        let mut low_blocks = Vec::new();
        reserve_range_metadata_vec(&mut low_blocks, count, &mut before)?;
        low_blocks.extend(
            live.low_blocks
                .iter()
                .copied()
                .filter(|block| retired(*block)),
        );
        let area_growth = live
            .areas
            .iter()
            .filter(|area| {
                split_removed_area(**area, start, end)
                    .iter()
                    .all(Option::is_some)
            })
            .count();
        let file_growth = live
            .file_maps
            .iter()
            .filter(|map| {
                split_removed_file(map, start, end)
                    .iter()
                    .all(Option::is_some)
            })
            .count();
        reserve_range_metadata_vec(&mut live.areas, area_growth, &mut before)?;
        reserve_range_metadata_vec(&mut live.file_maps, file_growth, &mut before)?;
        Ok(Self {
            live,
            start,
            end,
            ranges,
            low_blocks,
        })
    }
    fn view(&self) -> &ProcMemRecord {
        self.live
    }
    fn ranges(&self) -> &[(u64, usize)] {
        &self.ranges
    }
    fn low_blocks(&self) -> &[LowUserBlock] {
        &self.low_blocks
    }

    /// Err leaves logical metadata intact. The real adapter returns its applied
    /// descriptor owner here, then commits TLBI and exact returns in that order.
    fn commit_with<T>(
        self,
        apply: impl FnOnce() -> Result<T, Errno>,
    ) -> Result<(T, Vec<LowUserBlock>), Errno> {
        let applied = apply()?;
        let Self {
            live,
            start,
            end,
            ranges,
            low_blocks,
        } = self;
        live.commit_unmap_metadata_range(start, end);
        live.low_blocks.retain(|block| !low_blocks.contains(block));
        // The ordered inventory contains only ranges actually removed. Reuse
        // their VA (and its existing translation tables) before growing the
        // process's address-space high-water mark. Failed or empty unmaps do
        // not move the allocation cursor.
        if let Some(&(first, _)) = ranges
            .iter()
            .find(|(address, length)| *length != 0 && (MMAP_BASE..USER_LIMIT).contains(address))
        {
            live.mmap_cursor = live.mmap_cursor.min(first);
        }
        Ok((applied, low_blocks))
    }
}

impl ProcMemRecord {
    fn select_mmap_start(
        &self,
        requested: Option<u64>,
        len: u64,
        private: bool,
        floor: u64,
        placement: MmapPlacement,
    ) -> Result<(u64, bool), Errno> {
        if len == 0 {
            return Err(abi::errno::EINVAL);
        }
        // The Linux personality's addresses are the libOS's (stage B3): a
        // Linux mapping names its range. A native caller or a window of the
        // Kernel's may still leave the choice here.
        let prefer = placement == MmapPlacement::Prefer;
        if let Some(hint) = requested {
            let addr = if prefer {
                hint & !(PAGE_SIZE - 1)
            } else {
                hint
            };
            if addr & (PAGE_SIZE - 1) == 0 && mmap_span_permitted(addr, len, private) {
                if self.range_is_vacant(addr, len as usize) {
                    return Ok((addr, false));
                }
                if placement == MmapPlacement::NoReplace {
                    return Err(abi::errno::EEXIST);
                }
            }
            if !prefer {
                return Err(abi::errno::EINVAL);
            }
        } else if placement == MmapPlacement::NoReplace {
            return Err(abi::errno::EINVAL);
        }
        self.find_free_auto_range(floor, len, private, PAGE_SIZE)
            .map(|start| (start, true))
            .ok_or(ENOMEM)
    }

    fn find_free_auto_range(
        &self,
        floor: u64,
        len: u64,
        private_mapping: bool,
        alignment: u64,
    ) -> Option<u64> {
        let cursor = self
            .mmap_cursor
            .max(floor)
            .checked_next_multiple_of(PAGE_SIZE)?;
        let primary = (floor, MMAP_PRIMARY_END);
        let private = (MMAP_PRIVATE_START, USER_LIMIT);
        let bands = if private_mapping && cursor >= MMAP_PRIVATE_START {
            [private, primary]
        } else {
            [primary, private]
        };
        for (base, limit) in bands {
            if base == MMAP_PRIVATE_START && !private_mapping {
                continue;
            }
            let start = if (base..limit).contains(&cursor) {
                cursor
            } else {
                base
            };
            let available = self
                .first_free_vma_range(start, len, limit, alignment)
                .or_else(|| {
                    (start > base)
                        .then(|| self.first_free_vma_range(base, len, limit, alignment))
                        .flatten()
                });
            if available.is_some() {
                return available;
            }
        }
        None
    }

    // The automatic start is page aligned and above the guarded heap. All
    // published areas are ordered by start, including split and fork results.
    /// Check the source of each covered VMA before changing any descriptor.
    /// File projections can have the same Linux flag bits as private RAM.
    fn private_discard_sources(
        &self,
        start: u64,
        end: u64,
    ) -> Result<core::ops::Range<usize>, Errno> {
        if start >= end {
            return Err(abi::errno::EINVAL);
        }
        let mut cursor = start;
        for area in self.areas_ending_after(start) {
            if area.start > cursor {
                break;
            }
            if !area.zero_fill_on_discard
                || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            {
                return Err(abi::errno::EINVAL);
            }
            cursor = area.end().min(end);
            if cursor == end {
                break;
            }
        }
        if cursor != end {
            return Err(ENOMEM);
        }
        let slots = self.overlapping_file_maps(start, end);
        if self.file_maps[slots.clone()].iter().any(|map| {
            !map.is_fork_page()
                || map.start < start
                || map
                    .start
                    .checked_add(PAGE_SIZE)
                    .is_none_or(|limit| limit > end)
        }) || self.low_blocks.iter().any(|block| {
            ranges_overlap(
                start,
                end,
                block.start,
                block.start.saturating_add(LOW_USER_BLOCK_SIZE),
            )
        }) {
            return Err(abi::errno::EINVAL);
        }
        Ok(slots)
    }

    /// Speculative zero-fill must never replace inherited bytes. Explicit
    /// MADV_DONTNEED is the only operation that discards these sources here.
    fn validate_private_discard(&self, start: u64, end: u64) -> Result<(), Errno> {
        if !self.private_discard_sources(start, end)?.is_empty() {
            return Err(abi::errno::EINVAL);
        }
        Ok(())
    }

    /// Register a lazy file source in a newly reserved, untouched VMA. Existing
    /// source overlaps and resident pages still need the descriptor transaction.
    fn try_register_fresh_file_map(&mut self, mapping: FileLazyMap) -> Result<bool, Errno> {
        let end = mapping
            .start
            .checked_add(mapping.len as u64)
            .ok_or(abi::errno::EINVAL)?;
        if mapping.len == 0
            || mapping.valid_len == 0
            || mapping.file_addr == 0
            || mapping.file_off >= mapping.file_len
            || self.page_backings.has_va_in(mapping.start, end)
        {
            return Ok(false);
        }
        let slot = self
            .file_maps
            .partition_point(|old| old.start.saturating_add(old.len as u64) <= mapping.start);
        if self.file_maps.get(slot).is_some_and(|old| old.start < end) {
            return Ok(false);
        }
        let area = self.areas.partition_point(|vma| vma.start <= mapping.start);
        if !mmap_span_permitted(mapping.start, mapping.len as u64, true)
            || area == 0
            || self.areas[area - 1].end() < end
            || self.areas[area - 1].backing_ownership != MappingBackingOwnership::UserPagePoolOwned
        {
            return Ok(false);
        }
        self.file_maps.try_reserve(1).map_err(|_| ENOMEM)?;
        self.file_maps.insert(slot, mapping);
        Ok(true)
    }

    fn first_free_vma_range(
        &self,
        start: u64,
        len: u64,
        limit: u64,
        alignment: u64,
    ) -> Option<u64> {
        let mut candidate = start.checked_next_multiple_of(alignment)?;
        let requested_end = candidate.checked_add(len)?;
        if requested_end > limit {
            return None;
        }
        // An empty prefix or suffix needs no search. A cursor between mappings
        // starts at the first VMA that can actually obstruct the request.
        if self
            .areas
            .first()
            .is_none_or(|first| requested_end <= first.start)
            || self
                .areas
                .last()
                .is_some_and(|last| last.end() <= candidate)
        {
            return Some(candidate);
        }
        for area in self.areas_ending_after(candidate) {
            let end = candidate.checked_add(len)?;
            if end > limit {
                return None;
            }
            if area.start >= end {
                return Some(candidate);
            }
            if area.end() > candidate {
                candidate = area.end().checked_next_multiple_of(alignment)?;
            }
        }
        (candidate.checked_add(len)? <= limit).then_some(candidate)
    }

    /// Shared actual metadata suffix for lazy/populated anonymous mappings.
    /// No receipt or arena is copied; the caller holds its exact range authority.
    fn commit_range_metadata(
        &mut self,
        start: u64,
        len: usize,
        auto: bool,
        prot: u32,
        flags: u32,
        zero_fill_on_discard: bool,
    ) -> Result<(), Errno> {
        self.commit_range_metadata_with_reservation(
            start,
            len,
            auto,
            prot,
            flags,
            zero_fill_on_discard,
            |_| Ok(()),
        )
    }
    fn commit_range_metadata_with_reservation(
        &mut self,
        start: u64,
        len: usize,
        auto: bool,
        prot: u32,
        flags: u32,
        zero_fill_on_discard: bool,
        before: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        let area = Vma {
            start,
            len,
            prot,
            flags,
            zero_fill_on_discard,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        };
        self.commit_area_after(area, auto, before, || Ok(()))
    }

    fn commit_area_after(
        &mut self,
        area: Vma,
        auto: bool,
        mut before: impl FnMut(usize) -> Result<(), Errno>,
        apply: impl FnOnce() -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        let Vma { start, len, .. } = area;
        let end = start.checked_add(len as u64).ok_or(ENOMEM)?;
        let at = self.areas.partition_point(|old| old.start < start);
        let left = self.areas[..at].last();
        let right = self.areas.get(at);
        if left.is_some_and(|old| old.end() > start) || right.is_some_and(|old| old.start < end) {
            return Err(abi::errno::EINVAL as Errno);
        }
        let merge_left = left.is_some_and(|old| old.can_merge_with(&area));
        let merge_right = right.is_some_and(|old| area.can_merge_with(old));
        if !merge_left && !merge_right {
            reserve_range_metadata_vec(&mut self.areas, 1, &mut before)?;
        }
        apply()?;
        match (merge_left, merge_right) {
            (true, true) => {
                let last = self.areas.remove(at);
                let previous = &mut self.areas[at - 1];
                previous.len = (last.end() - previous.start) as usize;
            }
            (true, false) => self.areas[at - 1].len += len,
            (false, true) => {
                self.areas[at].start = start;
                self.areas[at].len += len;
            }
            (false, false) => self.areas.insert(at, area),
        }
        if auto {
            self.mmap_cursor = end;
        }
        Ok(())
    }
    /// The caller holds the live ProcMem guard and all freshly allocated frames.
    /// Only reserved, validated metadata is published after descriptor application.
    fn commit_populated_range(
        &mut self,
        area: Vma,
        auto: bool,
        added: &mut [PageBackingReceipt],
        apply: impl FnOnce() -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        self.validate_fresh_page_batch(area, added)?;
        self.commit_area_after(area, auto, |_| Ok(()), apply)?;
        for &next in added.iter() {
            self.page_backings.push(next);
        }
        Ok(())
    }

    // The returned subrange lies entirely inside one writable anonymous VMA.
    // Immutable file mappings, low blocks and already-resident receipts
    // retain their ordinary fault semantics.
    fn private_zero_fill_area(&self, first: u64, end: u64) -> Result<Vma, Errno> {
        let area = self.find_vma(first).ok_or(EBUSY)?;
        if end <= first
            || first % PAGE_SIZE != 0
            || end % PAGE_SIZE != 0
            || end > area.end()
            || area.prot & (PROT_WRITE | PROT_EXEC) != PROT_WRITE
            || self.page_backings.any_overlapping(first, end, |_| true)
        {
            return Err(EBUSY);
        }
        self.validate_private_discard(first, end)?;
        Ok(Vma {
            start: first,
            len: (end - first) as usize,
            ..area
        })
    }

    /// Pages a fault at `va` may borrow from the shared source of its range:
    /// the touched page and the untouched pages after it, all inside one
    /// `ExternalBorrowed` VMA that still has the protection the fault was
    /// checked against. A private VMA admits no shared page, as a borrowed
    /// VMA admits no private one.
    fn lazy_shared_fault_span(
        &self,
        va: u64,
        prot: u32,
        offered: usize,
        mut leaf_present: impl FnMut(u64) -> Result<bool, Errno>,
    ) -> Result<usize, Errno> {
        let area = self.fault_area(va).ok_or(EBUSY)?;
        if va % PAGE_SIZE != 0
            || area.prot != prot
            || area.backing_ownership != MappingBackingOwnership::ExternalBorrowed
        {
            return Err(EBUSY);
        }
        let mut count = 0usize;
        while count < offered {
            let Some(page) = va.checked_add(count as u64 * PAGE_SIZE) else {
                break;
            };
            if page >= area.end() || self.page_backing(page).is_some() || leaf_present(page)? {
                break;
            }
            count += 1;
        }
        if count == 0 {
            return Err(EBUSY);
        }
        Ok(count)
    }

    fn validate_fresh_page_batch(
        &self,
        area: Vma,
        added: &mut [PageBackingReceipt],
    ) -> Result<(), Errno> {
        let invalid = abi::errno::EINVAL as Errno;
        if added.is_empty()
            || area.start % PAGE_SIZE != 0
            || added.len().checked_mul(PAGE_SIZE as usize) != Some(area.len)
            || area.start.checked_add(area.len as u64).is_none()
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
        {
            return Err(invalid);
        }
        if !self.page_backings.has_reserved(added.len()) {
            return Err(ENOMEM);
        }
        for (i, next) in added.iter().enumerate() {
            if next.va != area.start + i as u64 * PAGE_SIZE
                || next.provenance != PageBackingProvenanceV1::Frame
                || !next.permits_mapping_permissions(area.prot)
                || next.backing_ownership != area.backing_ownership
                || next.physical == 0
                || next.physical % PAGE_SIZE != 0
                || self.page_backings.contains_physical(next.physical)
            {
                return Err(invalid);
            }
            if let Some(previous) = self.page_backing(next.va) {
                return Err(if previous == *next { invalid } else { EBUSY });
            }
        }
        // Fresh extents and a reverse-order free list both need just one pass.
        // With fragmented frames, sort the private batch, checking duplicates
        // before restoring VA publication order. Existing inventories stay put.
        if !added.windows(2).all(|p| p[0].physical < p[1].physical)
            && !added.windows(2).all(|p| p[0].physical > p[1].physical)
        {
            added.sort_unstable_by_key(|p| p.physical);
            let duplicate = added.windows(2).any(|p| p[0].physical == p[1].physical);
            added.sort_unstable_by_key(|p| p.va);
            if duplicate {
                return Err(invalid);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
#[cfg(any(test, kagiroi_linux_personality_active))]
enum ForkPageBacking {
    Copied(crate::memory::allocator_provenance_core::AllocationIdentityV1),
    Retained {
        physical: u64,
        identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    },
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkPageBacking {
    fn descriptor_input(
        self,
    ) -> (
        u64,
        Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    ) {
        match self {
            Self::Copied(identity) => (identity.physical_start(), Some(identity)),
            Self::Retained { physical, identity } => (physical, identity),
        }
    }
}

#[derive(Clone, Copy)]
enum AarchUnpublishedForkMappingV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    UserPage {
        va: u64,
        perm: u32,
        backing: ForkPageBacking,
    },
    LowBlock {
        va: u64,
        identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        access: LowBlockAccessV1,
    },
}

impl AarchUnpublishedForkMappingV1 {
    const fn range(self) -> (u64, u64) {
        match self {
            #[cfg(any(test, kagiroi_linux_personality_active))]
            Self::UserPage { va, .. } => (va, PAGE_SIZE),
            Self::LowBlock { va, .. } => (va, LOW_USER_BLOCK_SIZE),
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn copied_executable(
        self,
    ) -> Option<crate::memory::allocator_provenance_core::AllocationIdentityV1> {
        match self {
            Self::UserPage {
                perm,
                backing: ForkPageBacking::Copied(identity),
                ..
            } if perm & PERM_X != 0 => Some(identity),
            Self::LowBlock {
                access, identity, ..
            } if access.executable() => Some(identity),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct ProcMemSharedBackingChangeV1 {
    next: PageBackingReceipt,
    displaced: Option<PageBackingReceipt>,
}

/// The actual locked record, not a second resident inventory, spans the complete
/// descriptor transaction. All errors leave its logical bytes unchanged.
struct PreparedProcMemSharedBackingsV1<'a> {
    live: &'a mut ProcMemRecord,
    start: u64,
    page_count: usize,
    ceiling: u32,
    changes: Vec<ProcMemSharedBackingChangeV1>,
}

impl<'a> PreparedProcMemSharedBackingsV1<'a> {
    #[cfg(test)]
    fn prepare(live: &'a mut ProcMemRecord, start: u64, page_count: usize) -> Result<Self, Errno> {
        Self::prepare_with_reservation(live, start, page_count, 7, |_, _| Ok(()))
    }

    fn prepare_with_reservation(
        live: &'a mut ProcMemRecord,
        start: u64,
        page_count: usize,
        ceiling: u32,
        mut before_buffer: impl FnMut(usize, usize) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        let byte_len = u64::try_from(page_count)
            .ok()
            .and_then(|count| count.checked_mul(PAGE_SIZE))
            .ok_or(abi::errno::EINVAL as Errno)?;
        if ceiling & !7 != 0
            || page_count == 0
            || start % PAGE_SIZE != 0
            || start.checked_add(byte_len).is_none()
        {
            return Err(abi::errno::EINVAL as Errno);
        }
        let mut changes = Vec::new();
        reserve_range_metadata_vec(&mut changes, page_count, &mut |bytes| {
            before_buffer(0, bytes)
        })?;
        let missing = (0..page_count)
            .filter(|index| {
                live.page_backing(start + *index as u64 * PAGE_SIZE)
                    .is_none()
            })
            .count();
        live.page_backings.reserve_replacement_capacity_with(
            missing,
            page_count,
            |buffer, bytes| before_buffer(buffer + 1, bytes),
        )?;
        Ok(Self {
            live,
            start,
            page_count,
            ceiling,
            changes,
        })
    }

    fn view(&self) -> &ProcMemRecord {
        self.live
    }

    /// Allocator authentication stays in the privileged adapter. These intrinsic
    /// receipt checks and the same reserved-index validation precede every edit.
    fn stage(&mut self, mut next: PageBackingReceipt) -> Result<(), Errno> {
        use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};
        let index = self.changes.len();
        if index >= self.page_count
            || next.va != self.start + index as u64 * PAGE_SIZE
            || next.physical == 0
            || next.physical % PAGE_SIZE != 0
            || next.backing_ownership != MappingBackingOwnership::ExternalBorrowed
            || next.resource.is_some()
            || next.provenance != PageBackingProvenanceV1::Frame
            || next.permission_ceiling != 7
            || next.allocator_identity.is_none_or(|identity| {
                identity.domain() != AllocatorDomainV1::UserPage4K
                    || identity.class() != AllocationClassV1::UserData
                    || identity.byte_len() != PAGE_SIZE
                    || identity.physical_start() != next.physical
            })
            || self
                .changes
                .iter()
                .any(|change| change.next.physical == next.physical)
        {
            return Err(abi::errno::EINVAL as Errno);
        }
        if self
            .live
            .page_backing(next.va)
            .is_some_and(|old| old.provenance != PageBackingProvenanceV1::Frame)
        {
            return Err(abi::errno::EPERM as Errno);
        }
        // Only the native adapter supplies a fully authenticated allocator receipt.
        // Narrow its rights to this mapping before publishing the replacement.
        next.permission_ceiling &= self.ceiling;
        let (_, displaced) = self.live.page_backings.validate_replace_reserved(next)?;
        self.changes
            .push(ProcMemSharedBackingChangeV1 { next, displaced });
        Ok(())
    }

    fn commit_with<T>(
        self,
        apply: impl FnOnce() -> Result<T, Errno>,
    ) -> Result<(T, Vec<ProcMemSharedBackingChangeV1>), Errno> {
        if self.changes.len() != self.page_count {
            return Err(abi::errno::EINVAL as Errno);
        }
        let applied = apply()?;
        // Capacity and each replacement were validated under this same exclusive
        // borrow. No allocation, authority query or fallible effect follows.
        for change in &self.changes {
            let displaced = self
                .live
                .page_backings
                .replace_reserved(change.next)
                .expect("prepared shared backing publication");
            assert_eq!(
                displaced, change.displaced,
                "shared backing changed while borrowed"
            );
        }
        Ok((applied, self.changes))
    }
}

fn align_up_usize(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    value.div_ceil(align) * align
}

// Logical upper bound for every possible page-stage addition, not an eager
// allocation target or a snapshot of the concurrently changing resident set.
// The adapter supplies the same permission predicate as its VMA stage loop.
#[cfg(any(test, kagiroi_linux_personality_active))]
fn fork_maximum_page_count(
    areas: &[Vma],
    mut has_mapping_permissions: impl FnMut(u32) -> bool,
) -> Result<usize, Errno> {
    let mut maximum_page_count = 0usize;
    for area in areas {
        if !has_mapping_permissions(area.prot) {
            continue;
        }
        let pages = align_up_usize(area.len, PAGE_SIZE as usize) / PAGE_SIZE as usize;
        maximum_page_count = maximum_page_count.checked_add(pages).ok_or(ENOMEM)?;
    }
    Ok(maximum_page_count)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ForkPageSpareBufferV1 {
    BackingDense,
    BackingVa,
    BackingPa,
    PageAllocations,
    Mappings,
    ExternalDependencies,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Exclusive storage custody spans one page candidate. All fallible capacity
/// work precedes its parent authority/fault-in and child allocation. A skipped
/// candidate may retain spare capacity, without publishing any logical entry.
struct PreparedForkPageBuffersV1<'a, B, A, M, D> {
    record: &'a mut B,
    allocations: &'a mut PageMetadataRows<A>,
    mappings: &'a mut PageMetadataRows<M>,
    dependencies: &'a mut Vec<D>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<'a, B: ForkBackingStorage, A, M, D> PreparedForkPageBuffersV1<'a, B, A, M, D> {
    fn reuse_or_prepare(
        record: &'a mut B,
        allocations: &'a mut PageMetadataRows<A>,
        mappings: &'a mut PageMetadataRows<M>,
        dependencies: &'a mut Vec<D>,
        release_parent: impl FnOnce(),
    ) -> Result<Self, (ForkPageSpareBufferV1, Errno)> {
        Self::reuse_or_prepare_with_reservation(
            record,
            allocations,
            mappings,
            dependencies,
            release_parent,
            |_| Ok(()),
        )
    }

    fn reuse_or_prepare_with_reservation(
        record: &'a mut B,
        allocations: &'a mut PageMetadataRows<A>,
        mappings: &'a mut PageMetadataRows<M>,
        dependencies: &'a mut Vec<D>,
        release_parent: impl FnOnce(),
        before_buffer: impl FnMut(ForkPageSpareBufferV1) -> Result<(), Errno>,
    ) -> Result<Self, (ForkPageSpareBufferV1, Errno)> {
        // Keep the same worst-case one-slot requirement for both indexes,
        // including PA aliases. This is storage custody, not address authority.
        if record.fork_spare_available()
            && allocations.len() < allocations.capacity()
            && mappings.len() < mappings.capacity()
            && dependencies.len() < dependencies.capacity()
        {
            return Ok(Self {
                record,
                allocations,
                mappings,
                dependencies,
            });
        }
        // No retained parent writer/MappingLease/Proc pin crosses a fallible
        // reserve. Preserve the existing six-buffer order and one-page request.
        release_parent();
        Self::prepare_with_reservation(record, allocations, mappings, dependencies, before_buffer)
    }

    fn prepare_with_reservation(
        record: &'a mut B,
        allocations: &'a mut PageMetadataRows<A>,
        mappings: &'a mut PageMetadataRows<M>,
        dependencies: &'a mut Vec<D>,
        mut before_buffer: impl FnMut(ForkPageSpareBufferV1) -> Result<(), Errno>,
    ) -> Result<Self, (ForkPageSpareBufferV1, Errno)> {
        use ForkPageSpareBufferV1::{
            BackingDense, BackingPa, BackingVa, ExternalDependencies, Mappings, PageAllocations,
        };
        let mut failed = BackingDense;
        record
            .reserve_fork_spare(|index| {
                failed = [BackingDense, BackingVa, BackingPa][index];
                before_buffer(failed)
            })
            .map_err(|error| (failed, error))?;
        before_buffer(PageAllocations).map_err(|error| (PageAllocations, error))?;
        allocations
            .reserve_slots(1)
            .map_err(|_| (PageAllocations, ENOMEM))?;
        before_buffer(Mappings).map_err(|error| (Mappings, error))?;
        mappings.reserve_slots(1).map_err(|_| (Mappings, ENOMEM))?;
        before_buffer(ExternalDependencies).map_err(|error| (ExternalDependencies, error))?;
        dependencies
            .try_reserve(1)
            .map_err(|_| (ExternalDependencies, ENOMEM))?;
        Ok(Self {
            record,
            allocations,
            mappings,
            dependencies,
        })
    }

    fn stage_with<R>(
        self,
        effect: impl FnOnce(
            &mut B,
            &mut PageMetadataRows<A>,
            &mut PageMetadataRows<M>,
            &mut Vec<D>,
        ) -> R,
    ) -> R {
        effect(
            self.record,
            self.allocations,
            self.mappings,
            self.dependencies,
        )
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
const FORK_PARENT_AUTHORITY_CANDIDATES: usize = 16;

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Raw observations only; the retained adapter owner, not this comparison key,
/// supplies custody. Future leaf kinds and per-VA permissions are not admitted.
struct ForkParentReadWindowV1 {
    identity: [u64; 5],
    first_va: u64,
    len: usize,
    raw: [u64; FORK_PARENT_AUTHORITY_CANDIDATES],
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkParentReadWindowV1 {
    fn bounded_len(
        identity: [u64; 5],
        first_va: u64,
        contiguous_candidates_remaining: usize,
        candidate_visits_remaining: usize,
    ) -> Option<usize> {
        if identity.iter().any(|part| *part == 0)
            || identity[0] > u64::from(u32::MAX)
            || identity[1] & (PAGE_SIZE - 1) != 0
            || first_va & (PAGE_SIZE - 1) != 0
            || contiguous_candidates_remaining == 0
            || !(1..=FORK_PARENT_AUTHORITY_CANDIDATES).contains(&candidate_visits_remaining)
        {
            return None;
        }
        let l2_remaining = 512 - ((first_va / PAGE_SIZE) & 511) as usize;
        let len = candidate_visits_remaining
            .min(contiguous_candidates_remaining)
            .min(l2_remaining);
        first_va.checked_add((len as u64) * PAGE_SIZE)?;
        Some(len)
    }

    fn capture_with<E>(
        identity: [u64; 5],
        first_va: u64,
        contiguous_candidates_remaining: usize,
        candidate_visits_remaining: usize,
        snapshot: impl FnOnce(&mut [u64]) -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        let Some(len) = Self::bounded_len(
            identity,
            first_va,
            contiguous_candidates_remaining,
            candidate_visits_remaining,
        ) else {
            return Ok(None);
        };
        let mut window = Self {
            identity,
            first_va,
            len,
            raw: [0; FORK_PARENT_AUTHORITY_CANDIDATES],
        };
        // Publish no prefix if capture fails. A malformed future raw leaf stays
        // an observation until that VA is actually visited by the old loop.
        snapshot(&mut window.raw[..len])?;
        Ok(Some(window))
    }

    fn raw_for(&self, identity: &[u64; 5], va: u64) -> Option<u64> {
        if self.identity != *identity {
            return None;
        }
        let offset = va.checked_sub(self.first_va)?;
        if offset & (PAGE_SIZE - 1) != 0 {
            return None;
        }
        let index = usize::try_from(offset / PAGE_SIZE).ok()?;
        (index < self.len).then(|| self.raw[index])
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Fork-only compound owner. Declaration order destroys the observations before
/// releasing the real authority, including capacity release, refault and unwind.
struct ForkParentReadAuthorityV1<A> {
    window: Option<ForkParentReadWindowV1>,
    authority: A,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl<A> ForkParentReadAuthorityV1<A> {
    fn new(authority: A) -> Self {
        Self {
            window: None,
            authority,
        }
    }

    fn invalidate_window(&mut self) {
        self.window = None;
    }

    fn read_raw_with<E>(
        &mut self,
        identity: [u64; 5],
        va: u64,
        contiguous_candidates_remaining: usize,
        candidate_visits_remaining: usize,
        snapshot: impl FnOnce(&A, &mut [u64]) -> Result<(), E>,
    ) -> Result<Option<u64>, E> {
        if ForkParentReadWindowV1::bounded_len(
            identity,
            va,
            contiguous_candidates_remaining,
            candidate_visits_remaining,
        )
        .is_none()
        {
            self.invalidate_window();
            return Ok(None);
        }
        if let Some(raw) = self.window.as_ref().and_then(|w| w.raw_for(&identity, va)) {
            return Ok(Some(raw));
        }
        self.invalidate_window();
        self.window = ForkParentReadWindowV1::capture_with(
            identity,
            va,
            contiguous_candidates_remaining,
            candidate_visits_remaining,
            |raw| snapshot(&self.authority, raw),
        )?;
        Ok(self.window.as_ref().and_then(|w| w.raw_for(&identity, va)))
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Own the real adapter-issued authority without reconstructing one from scalar
/// identity. All candidate visits count, including every nonresident/skip path.
struct ForkParentAuthorityChunkV1<A> {
    authority: Option<A>,
    visits: usize,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl<A> ForkParentAuthorityChunkV1<A> {
    fn new() -> Self {
        Self {
            authority: None,
            visits: 0,
        }
    }

    fn release(&mut self) {
        drop(self.authority.take());
    }

    fn remaining_for_current_candidate(&self) -> usize {
        assert!((1..=FORK_PARENT_AUTHORITY_CANDIDATES).contains(&self.visits));
        FORK_PARENT_AUTHORITY_CANDIDATES - self.visits + 1
    }

    fn with_candidate<T, E>(
        &mut self,
        effect: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        assert!(self.visits < FORK_PARENT_AUTHORITY_CANDIDATES);
        self.visits += 1;
        let mut visit = ForkParentAuthorityVisitV1 {
            chunk: self,
            succeeded: false,
        };
        let result = effect(&mut *visit.chunk);
        visit.succeeded = result.is_ok();
        result
    }
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl<A> ForkParentAuthorityChunkV1<ForkParentReadAuthorityV1<A>> {
    /// Only after the scalar zero leaf returned successfully, its spare child
    /// capacity and the same pin are still retained. No candidate in a zero
    /// run consumes capacity. Charge every logical visit to the original limit.
    /// The window-only run: the product caller uses the continued form below.
    #[cfg(test)]
    fn skip_empty_after(
        &mut self,
        va: u64,
        remaining: usize,
        admit: impl Fn(&A, u64, u64) -> bool,
    ) -> usize {
        self.skip_empty_run_after(va, remaining, |_, _, _| 0, admit)
    }

    /// The same window run, optionally continued past the retained window.
    /// `extend` counts further absent leaves from the live table while the
    /// same owner is still held; its caller bounds that scan. An extended run
    /// ends this owner's custody at once, so one hold never contains more than
    /// one such scan, and the whole range passes the one range admission that
    /// the window run uses. A refused extended range falls back to the window.
    fn skip_empty_run_after(
        &mut self,
        va: u64,
        remaining: usize,
        extend: impl FnOnce(&A, u64, usize) -> usize,
        admit: impl Fn(&A, u64, u64) -> bool,
    ) -> usize {
        let Some(parent) = &self.authority else {
            return 0;
        };
        let Some(window) = &parent.window else {
            return 0;
        };
        let Some(offset) = va.checked_sub(window.first_va) else {
            return 0;
        };
        if offset % PAGE_SIZE != 0 || offset / PAGE_SIZE >= window.len as u64 {
            return 0;
        }
        let index = (offset / PAGE_SIZE) as usize;
        if window.raw[index] != 0 {
            return 0;
        }
        let limit = (FORK_PARENT_AUTHORITY_CANDIDATES - self.visits).min(remaining);
        let pages = window.raw[index + 1..window.len]
            .iter()
            .take(limit)
            .take_while(|raw| **raw == 0)
            .count();
        // capture_with already checked the exclusive end of this same L2 window.
        let start = va + PAGE_SIZE;
        let end = start + pages as u64 * PAGE_SIZE;
        // Only a run that is still empty where the window or the visit budget
        // ends may continue. Every further leaf is read under this same owner.
        if remaining > pages && (pages == limit || index + 1 + pages == window.len) {
            let more = remaining - pages;
            let extra = extend(&parent.authority, end, more).min(more);
            if extra != 0
                && pages + extra >= 3
                && let Some(extended_end) = (extra as u64)
                    .checked_mul(PAGE_SIZE)
                    .and_then(|bytes| end.checked_add(bytes))
                && admit(&parent.authority, start, extended_end)
            {
                self.release();
                self.visits = 0;
                return pages + extra;
            }
        }
        // A few isolated holes cost less to visit than a range admission
        // and a parent-record lookup. Only coalesce four or more empty leaves.
        if pages < 3 {
            return 0;
        }
        if !admit(&parent.authority, start, end) {
            return 0;
        }
        self.visits += pages;
        if self.visits == FORK_PARENT_AUTHORITY_CANDIDATES {
            self.release();
            self.visits = 0;
        }
        pages
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<A> Drop for ForkParentAuthorityChunkV1<A> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// One range admission of a continued fork hole run covers at most 16 MiB of
/// leaves, counted from the first leaf after the visited one.
const FORK_PARENT_HOLE_RUN_PAGES: usize = 4096;

#[cfg(any(test, kagiroi_linux_personality_active))]
/// What one L2 slot holds for the absent-leaf scan.
enum ForkHoleL2SlotV1<'a> {
    Absent,
    Leaves(&'a [u64; 512]),
    Stop,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Count the absent 4 KiB leaves that follow each other from `first_va`, at
/// most `limit`, inside the 1 GiB span of the one L2 table that covers
/// `first_va`. A present leaf, an unreadable slot or the end of that span ends
/// the run. `slot` observes one L2 index of that table under the caller's owner.
fn fork_absent_leaf_run<'a>(
    first_va: u64,
    limit: usize,
    mut slot: impl FnMut(usize) -> ForkHoleL2SlotV1<'a>,
) -> usize {
    if first_va & (PAGE_SIZE - 1) != 0 {
        return 0;
    }
    let mut index = ((first_va / PAGE_SIZE) & 0x3_ffff) as usize;
    let mut counted = 0;
    while counted < limit && index < 512 * 512 {
        let leaf = index & 511;
        let span = (512 - leaf).min(limit - counted);
        let empty = match slot(index >> 9) {
            ForkHoleL2SlotV1::Absent => span,
            ForkHoleL2SlotV1::Leaves(leaves) => leaves[leaf..leaf + span]
                .iter()
                .take_while(|raw| **raw == 0)
                .count(),
            ForkHoleL2SlotV1::Stop => 0,
        };
        counted += empty;
        index += empty;
        if empty < span {
            break;
        }
    }
    counted
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// How many leaves a direct scan may cover from `next`, when the leaves from
/// `first` up to `next` already belong to the same range admission. That
/// admission stays a bounded lookup only where no writable file-backed page
/// can be absent, so in a writable area the whole run ends before the first
/// file mapping: those leaves keep the per-page comparison of the window run.
fn fork_hole_run_extension_limit(
    area: Option<Vma>,
    files: &[FileLazyMap],
    first: u64,
    next: u64,
    more: usize,
) -> usize {
    let window = (next.saturating_sub(first) / PAGE_SIZE) as usize;
    let mut run = window.saturating_add(more).min(FORK_PARENT_HOLE_RUN_PAGES);
    if area.is_some_and(|area| area.prot & PROT_WRITE != 0) {
        let at = files.partition_point(|map| map.start.saturating_add(map.len as u64) <= first);
        if let Some(map) = files.get(at) {
            run = run.min((map.start.saturating_sub(first) / PAGE_SIZE) as usize);
        }
    }
    run.saturating_sub(window)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
struct ForkParentAuthorityVisitV1<'a, A> {
    chunk: &'a mut ForkParentAuthorityChunkV1<A>,
    succeeded: bool,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl<A> Drop for ForkParentAuthorityVisitV1<'_, A> {
    fn drop(&mut self) {
        // Also release on unwind: a partially completed candidate cannot leave
        // custody retained for a later caller that catches the failure.
        if !self.succeeded || self.chunk.visits == FORK_PARENT_AUTHORITY_CANDIDATES {
            self.chunk.release();
            self.chunk.visits = 0;
        }
    }
}

/// A one-page transaction needs one slot per journal and two potential
/// execute permits. Reserve larger batches before the first descriptor effect.
enum MappingJournalEntries<T, const N: usize> {
    Inline(heapless::Vec<T, N>),
    Heap(Vec<T>),
}

impl<T, const N: usize> MappingJournalEntries<T, N> {
    fn reserve(capacity: usize) -> Result<Self, Errno> {
        if capacity == N {
            return Ok(Self::Inline(heapless::Vec::new()));
        }
        let mut entries = Vec::new();
        entries.try_reserve_exact(capacity).map_err(|_| ENOMEM)?;
        Ok(Self::Heap(entries))
    }

    fn capacity(&self) -> usize {
        match self {
            Self::Inline(_) => N,
            Self::Heap(entries) => entries.capacity(),
        }
    }

    fn try_push(&mut self, entry: T) -> Result<(), T> {
        match self {
            Self::Inline(entries) => entries.push(entry),
            Self::Heap(entries) if entries.len() < entries.capacity() => {
                entries.push(entry);
                Ok(())
            }
            Self::Heap(_) => Err(entry),
        }
    }

    fn pop(&mut self) -> Option<T> {
        match self {
            Self::Inline(entries) => entries.pop(),
            Self::Heap(entries) => entries.pop(),
        }
    }
}

impl<T, const N: usize> core::ops::Deref for MappingJournalEntries<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            Self::Inline(entries) => entries.as_slice(),
            Self::Heap(entries) => entries.as_slice(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AddressSpaceDescriptorJournalV1 {
    Leaf4K {
        va: u64,
        before: Option<u64>,
        after: Option<u64>,
    },
    Block2M {
        va: u64,
        before: u64,
        after: u64,
    },
}

impl AddressSpaceDescriptorJournalV1 {
    const fn va(self) -> u64 {
        match self {
            Self::Leaf4K { va, .. } | Self::Block2M { va, .. } => va,
        }
    }
}

/// Leaves and blocks share a duplicate check and retain their staging order
/// for exact reverse rollback. Successive pages above the maximum are new.
struct StagedDescriptors {
    entries: MappingJournalEntries<AddressSpaceDescriptorJournalV1, 1>,
    max_va: u64,
}

impl StagedDescriptors {
    fn reserve(capacity: usize) -> Result<Self, Errno> {
        Ok(Self {
            entries: MappingJournalEntries::reserve(capacity)?,
            max_va: 0,
        })
    }

    fn can_stage(&self, va: u64) -> bool {
        self.entries.len() < self.entries.capacity()
            && (va > self.max_va || !self.entries.iter().any(|entry| entry.va() == va))
    }

    fn try_push(
        &mut self,
        entry: AddressSpaceDescriptorJournalV1,
    ) -> Result<(), AddressSpaceDescriptorJournalV1> {
        self.entries.try_push(entry)?;
        self.max_va = self.max_va.max(entry.va());
        Ok(())
    }
}

impl core::ops::Deref for StagedDescriptors {
    type Target = [AddressSpaceDescriptorJournalV1];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

// The production page/block rollback keeps its exact free operations. Sharing
// this drain lets native tests check prefix order and once-only consumption.
fn fork_allocations_reverse<T>(allocations: &mut Vec<T>) -> impl Iterator<Item = T> + '_ {
    allocations.drain(..).rev()
}

// The live borrow lasts through descriptor preparation and publication. Dropping
// either preparation leaves logical metadata unchanged; reserved capacity may stay.
#[derive(Clone, Copy)]
enum FreshPagePlacement {
    Vacant,
    ReservationPrefix(usize),
}

enum PreparedProcMemRecord<'a> {
    Snapshot {
        live: &'a mut ProcMemRecord,
        next: ProcMemRecord,
    },
    FreshPage {
        live: &'a mut ProcMemRecord,
        placement: FreshPagePlacement,
        area: Vma,
        receipt: PageBackingReceipt,
    },
    ExistingBacking {
        live: &'a mut ProcMemRecord,
        va_parent: usize,
        pa_parent: usize,
        receipt: PageBackingReceipt,
    },
}

impl ProcMemRecord {
    fn fresh_page_placement(
        &self,
        area: Vma,
        receipt: PageBackingReceipt,
    ) -> Option<FreshPagePlacement> {
        let end = area.start.checked_add(PAGE_SIZE)?;
        if area.len != PAGE_SIZE as usize
            || area.start % PAGE_SIZE != 0
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            || receipt.va != area.start
            || receipt.physical == 0
            || receipt.physical % PAGE_SIZE != 0
            || receipt.backing_ownership != area.backing_ownership
            || !self
                .areas
                .windows(2)
                .all(|pair| pair[0].end() <= pair[1].start && !pair[0].can_merge_with(&pair[1]))
            || self.file_maps.iter().any(|file| {
                end > file.start && area.start < file.start.saturating_add(file.len as u64)
            })
            || self.page_backings.has_va_in(area.start, end)
            || self.page_backings.contains_physical(receipt.physical)
        {
            return None;
        }
        let mut placement = FreshPagePlacement::Vacant;
        for (index, old) in self.areas.iter().enumerate() {
            let old_end = old.start.checked_add(old.len as u64)?;
            if old.len == 0 {
                return None;
            }
            if end <= old.start || area.start >= old_end {
                continue;
            }
            // An unbacked first page of an anonymous guard can be detached at
            // commit without changing any other VMA, file map or receipt.
            if old.start != area.start
                || end > old_end
                || old.prot != 0
                || old.flags != (MAP_PRIVATE | MAP_ANONYMOUS)
                || old.initial_exec_stack
                || old.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            {
                return None;
            }
            placement = FreshPagePlacement::ReservationPrefix(index);
        }
        Some(placement)
    }
}

impl<'a> PreparedProcMemRecord<'a> {
    fn prepare_existing_backing(
        live: &'a mut ProcMemRecord,
        receipt: PageBackingReceipt,
    ) -> Result<Self, Errno> {
        Self::prepare_existing_backing_with_reservation(live, receipt, |_| Ok(()))
    }

    fn prepare_existing_backing_with_reservation(
        live: &'a mut ProcMemRecord,
        receipt: PageBackingReceipt,
        before_buffer: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        let end = receipt.va.checked_add(PAGE_SIZE).ok_or(EBUSY)?;
        let area = live.fault_area(receipt.va).ok_or(EBUSY)?;
        if receipt.va % PAGE_SIZE != 0
            || receipt.physical == 0
            || receipt.physical % PAGE_SIZE != 0
            || area
                .start
                .checked_add(area.len as u64)
                .is_none_or(|area_end| end > area_end)
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            || receipt.backing_ownership != area.backing_ownership
            || receipt.provenance != PageBackingProvenanceV1::Frame
            || !receipt.permits_mapping_permissions(area.prot)
        {
            return Err(EBUSY);
        }
        let va_parent = live
            .page_backings
            .by_va
            .vacant_parent(receipt.va)
            .ok_or(EBUSY)?;
        let pa_parent = live
            .page_backings
            .by_pa
            .vacant_parent(receipt.physical)
            .ok_or(EBUSY)?;
        live.page_backings.try_reserve_with(1, before_buffer)?;
        Ok(Self::ExistingBacking {
            live,
            receipt,
            va_parent,
            pa_parent,
        })
    }
    fn prepare(
        live: &'a mut ProcMemRecord,
        additional: usize,
        fresh_page: Option<(Vma, PageBackingReceipt)>,
    ) -> Result<Self, Errno> {
        Self::prepare_with_reservation(live, additional, fresh_page, |areas, backings| {
            areas.try_reserve(1).map_err(|_| ENOMEM)?;
            backings.try_reserve(1).map_err(|_| ENOMEM)
        })
    }

    fn prepare_with_reservation(
        live: &'a mut ProcMemRecord,
        additional: usize,
        fresh_page: Option<(Vma, PageBackingReceipt)>,
        reserve: impl FnOnce(&mut Vec<Vma>, &mut PageBackingInventory) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        if additional == 1
            && let Some((area, receipt)) = fresh_page
            && let Some(placement) = live.fresh_page_placement(area, receipt)
        {
            reserve(&mut live.areas, &mut live.page_backings)?;
            if live.areas.capacity() <= live.areas.len() || !live.page_backings.has_reserved(1) {
                return Err(ENOMEM);
            }
            return Ok(Self::FreshPage {
                live,
                placement,
                area,
                receipt,
            });
        }
        let mut next = live.try_clone_for_mapping_transaction()?;
        next.reserve_page_backings(additional)?;
        Ok(Self::Snapshot { live, next })
    }

    fn view(&self) -> &ProcMemRecord {
        match self {
            Self::Snapshot { next, .. } => next,
            Self::FreshPage { live, .. } | Self::ExistingBacking { live, .. } => live,
        }
    }

    fn full_record_mut(&mut self) -> Option<&mut ProcMemRecord> {
        match self {
            Self::Snapshot { next, .. } => Some(next),
            Self::FreshPage { .. } | Self::ExistingBacking { .. } => None,
        }
    }

    fn commit(self) {
        match self {
            Self::Snapshot { live, next } => *live = next,
            Self::FreshPage {
                live,
                placement,
                area,
                receipt,
            } => {
                if let FreshPagePlacement::ReservationPrefix(index) = placement {
                    let guard = &mut live.areas[index];
                    if guard.len == area.len {
                        live.areas.remove(index);
                    } else {
                        guard.start += PAGE_SIZE;
                        guard.len -= area.len;
                    }
                }
                // Capacity was reserved before any descriptor effect. The live
                // borrow prevents intervening mutation; coalescing is in-place.
                live.areas.push(area);
                live.coalesce_adjacent_areas();
                live.page_backings.push(receipt);
            }
            Self::ExistingBacking {
                live,
                receipt,
                va_parent,
                pa_parent,
            } => {
                // The exclusive record borrow spans descriptor application. No
                // tree edge can change between finding these parents and commit.
                let pages = &mut live.page_backings;
                pages
                    .by_va
                    .insert_at_vacancy(va_parent, receipt.va, pages.len());
                pages
                    .by_pa
                    .insert_at_vacancy(pa_parent, receipt.physical, 1);
                pages.entries.push_reserved(receipt);
            }
        }
    }
}

/// Bind every RES receipt to exactly one source VA row, and count all pins on
/// its resource while the caller holds the actual registry. The surviving
/// count initially excludes the source; shared-root transfer keeps its pins.
fn group_exit_dependency_counts<P>(
    record: Option<&ProcMemRecord>,
    source_pid: u32,
    dependencies: impl Iterator<Item = (u32, u64, BackingResourceWitness, P)>,
    mut receipt_valid: impl FnMut(PageBackingReceipt) -> bool,
    mut pin_valid: impl FnMut(P, BackingResourceWitness) -> bool,
) -> Result<Vec<crate::cap::res_table::ResGroupExitDependencyWitnessV1>, Errno> {
    use crate::cap::res_table::ResGroupExitDependencyWitnessV1;
    let receipts = || {
        record
            .into_iter()
            .flat_map(|r| r.page_backings.iter())
            .filter_map(|p| p.resource.map(|r| (*p, r)))
    };
    let source_page_count = receipts().count();
    let mut witnesses = Vec::new();
    witnesses
        .try_reserve_exact(source_page_count)
        .map_err(|_| ENOMEM)?;
    for (receipt, resource) in receipts() {
        if !receipt_valid(receipt) {
            return Err(EBUSY);
        }
        witnesses.push(ResGroupExitDependencyWitnessV1 {
            res: resource.res_id,
            authority: resource.authority(),
            armed_count: 0,
            terminal_count: 0,
        });
    }
    witnesses.sort_unstable_by_key(|w| w.res.0);
    if witnesses
        .windows(2)
        .any(|pair| pair[0].res == pair[1].res && pair[0].authority != pair[1].authority)
    {
        return Err(EBUSY);
    }
    witnesses.dedup_by_key(|w| w.res.0);
    let mut source_addresses = Vec::new();
    source_addresses
        .try_reserve_exact(source_page_count)
        .map_err(|_| ENOMEM)?;
    for (pid, va, resource, pin) in dependencies {
        if pid == source_pid {
            if source_addresses.len() == source_page_count
                || record
                    .and_then(|r| r.page_backing(va))
                    .and_then(|p| p.resource)
                    != Some(resource)
            {
                return Err(EBUSY);
            }
            source_addresses.push(va);
        }
        let Ok(index) = witnesses.binary_search_by_key(&resource.res_id.0, |w| w.res.0) else {
            continue;
        };
        let w = &mut witnesses[index];
        if resource.authority() != w.authority || !pin_valid(pin, resource) {
            return Err(EBUSY);
        }
        w.armed_count = w.armed_count.checked_add(1).ok_or(EBUSY)?;
        if pid != source_pid {
            w.terminal_count = w.terminal_count.checked_add(1).ok_or(EBUSY)?;
        }
    }
    // All source rows matched an indexed receipt. Equal cardinality and
    // distinct VAs complete the reverse proof, including a duplicate for a missing row.
    source_addresses.sort_unstable();
    if source_addresses.len() != source_page_count
        || source_addresses.windows(2).any(|pair| pair[0] == pair[1])
    {
        return Err(EBUSY);
    }
    Ok(witnesses)
}

#[cfg(test)]
mod page_metadata_tests {
    use super::*;
    use crate::memory::page_resource_publication::MAPPING_DEPENDENCY_CHUNK_ENTRIES;
    use alloc::vec;

    fn dependency_fixture(
        pages: usize,
    ) -> (ProcMemRecord, Vec<(u32, u64, BackingResourceWitness, bool)>) {
        let mut live = record(0);
        live.reserve_page_backings(pages).unwrap();
        let mut rows = Vec::new();
        for i in 0..pages {
            let va = 0x100000 + i as u64 * PAGE_SIZE;
            let mut page = receipt(va, 0x10000000 + (i / 4) as u64 * PAGE_SIZE);
            if i % 4 != 3 {
                let mut resource = page.resource.unwrap();
                resource.res_id = ResId::make(0, (i / 4 + 1) as u32);
                page.resource = Some(resource);
                rows.push((11, va, resource, true));
                if i % 4 == 1 {
                    rows.push((12, va, resource, true));
                }
            } else {
                page.resource = None;
            }
            live.page_backings.push(page);
        }
        rows.reverse();
        (live, rows)
    }

    #[test]
    fn group_exit_dependency_counts_bind_exact_source_pages_and_foreign_pins() {
        let (live, rows) = dependency_fixture(512);
        let mut checks = 0;
        let good = group_exit_dependency_counts(
            Some(&live),
            11,
            rows.iter().copied(),
            |_| true,
            |valid, _| {
                checks += 1;
                valid
            },
        )
        .unwrap();
        assert_eq!(checks, rows.len());
        assert_eq!(good.len(), 128);
        assert!(good.windows(2).all(|p| p[0].res.0 < p[1].res.0));
        assert!(
            good.iter()
                .all(|w| w.armed_count == 4 && w.terminal_count == 1)
        );
        let first = rows.iter().position(|r| r.0 == 11).unwrap();
        let second = rows
            .iter()
            .enumerate()
            .find(|(i, r)| *i != first && r.0 == 11 && r.2 == rows[first].2)
            .unwrap()
            .0;
        let foreign = rows.iter().position(|r| r.0 == 12).unwrap();
        for fault in 0..6 {
            let mut invalid = rows.clone();
            match fault {
                0 => invalid[first].1 = invalid[second].1,
                1 => {
                    invalid.remove(first);
                }
                2 => invalid[foreign].3 = false,
                3 => invalid[first].2.generation += 1,
                4 => invalid[foreign].2.incarnation += 1,
                _ => invalid[first].1 = u64::MAX,
            }
            assert!(
                group_exit_dependency_counts(
                    Some(&live),
                    11,
                    invalid.iter().copied(),
                    |_| true,
                    |valid, _| valid,
                )
                .is_err(),
                "fault {fault}"
            );
        }
        assert!(
            group_exit_dependency_counts(
                Some(&live),
                11,
                rows.iter().copied(),
                |_| false,
                |valid, _| valid,
            )
            .is_err()
        );
        assert!(
            group_exit_dependency_counts(
                None,
                11,
                rows.iter().copied(),
                |_| true,
                |valid, _| valid,
            )
            .is_err()
        );
    }

    fn area(start: u64, len: usize, prot: u32) -> Vma {
        Vma {
            start,
            len,
            prot,
            flags: 0x32,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        }
    }

    #[test]
    fn join_word_must_be_inside_the_callers_private_writable_mapping() {
        let mut live = record(0);
        let start = 0x3_1000_0000;
        let data = area(start, 4096, 3);
        live.areas.extend([
            data,
            Vma {
                start: start + PAGE_SIZE,
                prot: 1,
                ..data
            },
            Vma {
                start: start + 2 * PAGE_SIZE,
                flags: 1,
                ..data
            },
        ]);
        assert!(live.has_private_futex_word(start));
        assert!(live.has_private_futex_word(start + PAGE_SIZE - 4));
        for bad in [
            0,
            start + 1,
            start + PAGE_SIZE,
            start + 2 * PAGE_SIZE,
            start + 3 * PAGE_SIZE,
            u64::MAX,
        ] {
            assert!(!live.has_private_futex_word(bad));
        }
        assert!(!record(0).has_private_futex_word(start));
    }

    #[test]
    fn initial_exec_stack_requires_the_complete_loader_span_and_entry_sp() {
        let base = 0x3_1000_0000;
        let pages = abi::image_replacement::INITIAL_STACK_PAGES_V1 as u64;
        let mut stack = InitialExecStackPages::default();
        assert!(stack.permits_entry(base)); // old loaders grant no stack exemption
        stack = stack.with_next(base).unwrap();
        assert!(stack.with_next(base).is_err());
        assert!(stack.with_next(base + 2 * PAGE_SIZE).is_err());
        assert!(!stack.permits_entry(base + 16));
        for page in 1..pages {
            stack = stack.with_next(base + page * PAGE_SIZE).unwrap();
        }
        assert!(stack.permits_entry(base + 16));
        assert!(stack.permits_entry(base + pages * PAGE_SIZE - 16));
        assert!(!stack.permits_entry(base));
        assert!(!stack.permits_entry(base + pages * PAGE_SIZE));
        assert!(stack.with_next(base + pages * PAGE_SIZE).is_err());
    }

    #[test]
    fn initial_exec_stack_data_accounting_preserves_only_loader_owned_pages() {
        let mut live = record(0);
        let original = live.private_writable_bytes();
        let base = 0x3_1000_0000;
        let ordinary = Vma {
            flags: MAP_PRIVATE | 0x20000,
            ..area(base, 4096, PROT_WRITE)
        };
        let stack = Vma {
            initial_exec_stack: true,
            start: base + PAGE_SIZE,
            ..ordinary
        };
        assert!(!ordinary.can_merge_with(&stack));
        live.areas.extend([ordinary, stack]);
        assert_eq!(live.private_writable_bytes(), original + PAGE_SIZE);
        assert_eq!(
            live.try_snapshot_for_fork()
                .unwrap()
                .try_child_record()
                .unwrap()
                .private_writable_bytes(),
            original + PAGE_SIZE
        );
        assert!(!stack.private_data_with_protection(PROT_WRITE));
        live.remove_overlaps(stack.start, stack.len).unwrap();
        live.areas.push(Vma {
            start: stack.start,
            ..ordinary
        });
        assert_eq!(live.private_writable_bytes(), original + PAGE_SIZE * 2);
    }

    #[test]
    fn mixed_descriptor_staging_preserves_duplicate_rejection_and_rollback_order() {
        use AddressSpaceDescriptorJournalV1::{Block2M, Leaf4K};
        let mut journal = StagedDescriptors::reserve(6).unwrap();
        let mut expected = Vec::new();
        for va in [
            0, 4096, 0, 0x400000, 0x200000, 4096, 0x400000, 0x600000, 8192, 12288,
        ] {
            let can_stage = expected.len() < 6 && !expected.contains(&va);
            assert_eq!(journal.can_stage(va), can_stage);
            if can_stage {
                expected.push(va);
                let entry = if va % 0x200000 == 0 {
                    Block2M {
                        va,
                        before: 0,
                        after: 1,
                    }
                } else {
                    Leaf4K {
                        va,
                        before: None,
                        after: Some(1),
                    }
                };
                journal.try_push(entry).unwrap();
            }
            assert!(
                journal
                    .iter()
                    .rev()
                    .map(|row| row.va())
                    .eq(expected.iter().rev().copied())
            );
        }
    }

    #[test]
    fn sorted_image_areas_preserve_permissions_holes_and_overlap_rejection() {
        let mut live = record(0);
        let mut dense = Vec::new();
        for (page, prot) in [(1, 1), (2, 1), (3, 5), (5, 5), (6, 5), (7, 3)] {
            let row = area(page * PAGE_SIZE, PAGE_SIZE as usize, prot);
            dense.push(row);
            live.append_sorted_image_area(row).unwrap();
        }
        ProcMemRecord::coalesce_areas(&mut dense);
        assert!(live.areas == dense);
        assert_eq!(live.areas.len(), 4);
        assert_eq!(
            live.append_sorted_image_area(area(6 * PAGE_SIZE, PAGE_SIZE as usize, 5)),
            Err(abi::errno::EINVAL as Errno)
        );
        assert!(live.areas == dense);
    }

    #[test]
    fn data_limit_counts_private_writes_and_new_growth_after_fork() {
        let mut record = record(0);
        let p = PAGE_SIZE as usize;
        for (index, prot, flags) in [
            (0, 3, MAP_PRIVATE),
            (1, 1, MAP_PRIVATE),
            (2, 3, 1),
            (3, 0, MAP_PRIVATE),
        ] {
            record
                .commit_range_metadata(MMAP_BASE + index * PAGE_SIZE, p, false, prot, flags, false)
                .unwrap();
        }
        let child = record
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        for state in [&record, &child] {
            assert_eq!(state.private_writable_bytes(), PAGE_SIZE);
            assert_eq!(
                state.check_private_growth(2 * PAGE_SIZE, PAGE_SIZE, 0),
                Ok(())
            );
            assert_eq!(
                state.check_private_growth(2 * PAGE_SIZE - 1, PAGE_SIZE, 0),
                Err(ENOMEM)
            );
            assert_eq!(state.check_private_growth(0, PAGE_SIZE, PAGE_SIZE), Ok(()));
            assert_eq!(
                state.areas[0].bytes_within(MMAP_BASE + PAGE_SIZE / 2, MMAP_BASE + 2 * PAGE_SIZE),
                PAGE_SIZE / 2
            );
        }
    }

    #[test]
    fn fork_capacity_keeps_read_write_execute_and_page_rounding() {
        let page = PAGE_SIZE as usize;
        let areas: Vec<_> = (0..8).map(|prot| area(0, 1, prot)).collect();
        assert_eq!(fork_maximum_page_count(&areas, |prot| prot & 7 != 0), Ok(7));
        assert_eq!(fork_maximum_page_count(&areas, |_| true), Ok(8));
        let partial = [0, 1, page - 1, page, page + 1].map(|len| area(0, len, 1));
        assert_eq!(fork_maximum_page_count(&partial, |_| true), Ok(5));
        assert_eq!(fork_maximum_page_count(&[], |_| true), Ok(0));
    }

    pub(super) fn receipt(va: u64, physical: u64) -> PageBackingReceipt {
        PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 7,
            va,
            physical,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
            resource: Some(BackingResourceWitness {
                res_id: ResId::make(0, (physical >> 12) as u32),
                owner: 2,
                generation: 1,
                key_id: 3,
                expiry: 0,
                incarnation: physical,
            }),
            // This metadata test supplies exact bytes; allocator authentication is
            // performed by the unchanged privileged adapter, not this pure core.
            allocator_identity: None,
        }
    }

    #[test]
    fn copyout_batch_requires_one_empty_anonymous_writable_region() {
        let first = 0x5_0000_0000;
        let end = first + 16 * PAGE_SIZE;
        let mut live = record(0);
        let mut writable = area(first, (end - first) as usize, 3);
        writable.zero_fill_on_discard = true;
        live.areas.push(writable);
        assert!(live.private_zero_fill_area(first, end).is_ok());
        assert!(live.private_zero_fill_area(first + 1, end).is_err());
        assert!(live.private_zero_fill_area(first, first).is_err());
        assert!(live.private_zero_fill_area(first, end + PAGE_SIZE).is_err());
        for prot in [1, 7] {
            live.areas.last_mut().unwrap().prot = prot;
            assert!(live.private_zero_fill_area(first, end).is_err());
        }
        *live.areas.last_mut().unwrap() = writable;
        live.areas.last_mut().unwrap().zero_fill_on_discard = false;
        assert!(live.private_zero_fill_area(first, end).is_err());
        *live.areas.last_mut().unwrap() = writable;
        live.file_maps
            .push(fresh_file_mapping(first + 4 * PAGE_SIZE));
        assert!(live.private_zero_fill_area(first, end).is_err());
        live.file_maps.clear();
        live.reserve_page_backings(1).unwrap();
        live.page_backings
            .push(receipt(end - PAGE_SIZE, 0x0800_0000));
        assert!(live.private_zero_fill_area(first, end).is_err());
        assert!(live.private_zero_fill_area(first, end - PAGE_SIZE).is_ok());
    }

    // Reference the original clone, append and VMA transaction on exactly the
    // same live metadata. Real descriptor application is supplied by the adapter.
    fn cloned_populated_range(
        live: &mut ProcMemRecord,
        area: Vma,
        auto: bool,
        added: &[PageBackingReceipt],
    ) -> Result<(), Errno> {
        let mut next = live.try_clone_for_mapping_transaction()?;
        next.reserve_page_backings(added.len())?;
        for &receipt in added {
            if next.record_exact_page_backing(receipt)?.is_some() {
                return Err(abi::errno::EINVAL);
            }
        }
        next.commit_range_metadata(
            area.start,
            area.len,
            auto,
            area.prot,
            area.flags,
            area.zero_fill_on_discard,
        )?;
        *live = next;
        Ok(())
    }

    #[test]
    fn populated_range_commits_the_same_receipts_neighbors_and_cursor() {
        let start = 0x5_0000_0000;
        for neighbors in 0..4 {
            for auto in [false, true] {
                let mut live = range_edit_fixture(4096);
                let next = area(start, 3 * PAGE_SIZE as usize, 1);
                if neighbors & 1 != 0 {
                    live.areas
                        .push(area(start - PAGE_SIZE, PAGE_SIZE as usize, 1));
                }
                if neighbors & 2 != 0 {
                    live.areas.push(area(next.end(), PAGE_SIZE as usize, 1));
                }
                let mut old = live.try_clone_for_mapping_transaction().unwrap();
                let mut pages = [
                    receipt(start, 0x8000_0000),
                    receipt(start + PAGE_SIZE, 0x9000_0000),
                    receipt(start + 2 * PAGE_SIZE, 0x7000_0000),
                ];
                let expected_order = pages;
                cloned_populated_range(&mut old, next, auto, &pages).unwrap();
                live.reserve_page_backings(pages.len()).unwrap();
                let storage = inventory_storage(&live);
                live.commit_populated_range(next, auto, &mut pages, || Ok(()))
                    .unwrap();
                assert!(old == live);
                assert_eq!(pages, expected_order);
                assert_eq!(inventory_storage(&live), storage);
            }
        }
    }

    #[test]
    fn populated_range_rejection_and_descriptor_failure_preserve_all_live_metadata() {
        let mut live = range_edit_fixture(32);
        let start = 0x5_0000_0000;
        let mut next = area(start, 3 * PAGE_SIZE as usize, 1);
        let original = [
            receipt(start, 0x8000_0000),
            receipt(start + PAGE_SIZE, 0x7000_0000),
            receipt(start + 2 * PAGE_SIZE, 0x9000_0000),
        ];
        live.reserve_page_backings(original.len()).unwrap();
        let before = live.try_clone_for_mapping_transaction().unwrap();
        for case in 0..5 {
            let mut pages = original;
            match case {
                0 => pages[1].physical = pages[0].physical,
                1 => pages[1].va = start,
                2 => pages[1].physical = live.page_backings.iter().next().unwrap().physical,
                3 => pages[0].backing_ownership = MappingBackingOwnership::ExternalBorrowed,
                _ => pages[2].physical = 0,
            }
            assert!(
                live.commit_populated_range(next, true, &mut pages, || {
                    panic!("invalid metadata must precede descriptor application")
                })
                .is_err()
            );
            assert!(live == before);
        }
        assert_eq!(
            live.commit_populated_range(next, true, &mut original.clone(), || Err(ENOMEM)),
            Err(ENOMEM)
        );
        assert!(live == before);
        next.start = live.areas[0].start;
        let mut conflict = original;
        for (i, receipt) in conflict.iter_mut().enumerate() {
            receipt.va = next.start + i as u64 * PAGE_SIZE;
        }
        assert_eq!(
            live.commit_populated_range(next, true, &mut conflict, || {
                panic!("a retained backing must be rejected before descriptor application")
            }),
            Err(EBUSY)
        );
        assert!(live == before);
    }

    #[test]
    fn existing_fault_backing_abandon_and_reservation_failure_preserve_logical_metadata() {
        let mut live = record(0);
        live.areas.push(area(0x1000, 3 * 4096, 3));
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let new = receipt(0x2000, 0x50000000);
        drop(PreparedProcMemRecord::prepare_existing_backing(&mut live, new).unwrap());
        assert!(
            live == before,
            "leaf failure/abandon must not publish receipt"
        );
        let result = PreparedProcMemRecord::prepare_existing_backing_with_reservation(
            &mut live,
            new,
            |_| Err(ENOMEM),
        );
        assert!(matches!(result, Err(ENOMEM)));
        drop(result);
        assert!(live == before);
        for failed_buffer in 0..3 {
            let mut empty = record(0);
            empty.areas.push(area(0x1000, 3 * 4096, 3));
            empty.page_backings = PageBackingInventory::new();
            let result = PreparedProcMemRecord::prepare_existing_backing_with_reservation(
                &mut empty,
                new,
                |buffer| {
                    if buffer == failed_buffer {
                        Err(ENOMEM)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(result, Err(ENOMEM)));
            drop(result);
            assert!(empty.page_backings.is_empty());
            PreparedProcMemRecord::prepare_existing_backing(&mut empty, new)
                .unwrap()
                .commit();
            assert_eq!(empty.page_backing(new.va), Some(new));
            assert!(empty.page_backings.uniquely_maps_physical(new.physical));
        }
    }

    #[test]
    fn existing_fault_backing_rejects_duplicate_foreign_and_uncovered_page_before_reserve() {
        for case in 0..7 {
            let mut live = record(0);
            live.areas.push(area(0x1000, 3 * 4096, 3));
            let mut new = receipt(0x2000, 0x50000000);
            match case {
                0 => live.page_backings.push(new),
                1 => live.page_backings.push(receipt(0x1000, new.physical)),
                2 => new.va = 0x2001,
                3 => new.va = 0x4000,
                4 => new.backing_ownership = MappingBackingOwnership::ExternalBorrowed,
                5 => live.areas[0].backing_ownership = MappingBackingOwnership::ExternalBorrowed,
                _ => new.permission_ceiling = 1,
            }
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let result = PreparedProcMemRecord::prepare_existing_backing_with_reservation(
                &mut live,
                new,
                |_| panic!("invalid receipt must fail before reserve"),
            );
            assert!(matches!(result, Err(EBUSY)), "case {case}");
            drop(result);
            assert!(live == before);
        }
    }

    #[test]
    fn foreign_bar_cannot_enter_a_resource_free_teardown() {
        let ordinary = receipt(0x0000_0003_3400_0000, 0x10008000);
        assert!(ordinary.requires_composed_teardown());
        let mut borrowed = ordinary;
        borrowed.resource = None;
        borrowed.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        assert!(!borrowed.requires_composed_teardown());
        let identity = crate::memory::endpoint_mmio_core::EndpointMmioIdentityV1 {
            generation: 1,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 2,
            target: crate::memory::endpoint_mmio_core::EndpointMmioTargetV1 {
                pid: 2,
                root: 0x400000,
                address_revision: 3,
                address_space_incarnation: 4,
            },
            virtual_start: borrowed.va,
            physical_start: borrowed.physical,
            byte_len: PAGE_SIZE,
            permissions: 3,
        };
        borrowed.provenance = PageBackingProvenanceV1::EndpointBar(identity.leaf(0).unwrap());
        assert!(
            borrowed.requires_composed_teardown(),
            "no parent RES in frame field still requires typed terminal"
        );
    }

    pub(super) fn record(pages: usize) -> ProcMemRecord {
        let mut page_backings = PageBackingInventory::with_capacity(pages + 256);
        for i in 0..pages {
            page_backings.push(receipt(
                0x100000 + i as u64 * PAGE_SIZE,
                0x40000000 + i as u64 * PAGE_SIZE,
            ));
        }
        ProcMemRecord {
            mmap_cursor: 0x332000000,
            areas: if pages == 0 {
                Vec::new()
            } else {
                vec![area(0x100000, pages * PAGE_SIZE as usize, 3)]
            },
            file_maps: Vec::new(),
            low_blocks: Vec::new(),
            page_backings,
            lazy_shared: LazySharedSourceSlotV1::default(),
        }
    }

    fn inventory_storage(record: &ProcMemRecord) -> [(usize, usize); 3] {
        [
            (
                record.page_backings.entries.as_ptr() as usize,
                record.page_backings.entries.capacity(),
            ),
            (
                record.page_backings.by_va.nodes.as_ptr() as usize,
                record.page_backings.by_va.nodes.capacity(),
            ),
            (
                record.page_backings.by_pa.nodes.as_ptr() as usize,
                record.page_backings.by_pa.nodes.capacity(),
            ),
        ]
    }

    #[test]
    fn fork_code_cache_batch_contains_only_copied_executable_allocations() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut pages = AllocationProvenanceLedgerV1::<37>::new(AllocatorDomainV1::UserPage4K);
        let mut blocks = AllocationProvenanceLedgerV1::<38>::new(AllocatorDomainV1::UserBlock2M);
        let page = pages
            .issue_fresh(
                0x6000_0000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let block = blocks
            .issue_fresh(
                0x6400_0000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let copied = ForkPageBacking::Copied(page);
        let retained = ForkPageBacking::Retained {
            physical: page.physical_start(),
            identity: Some(page),
        };
        let mmio = ForkPageBacking::Retained {
            physical: 0x8000,
            identity: None,
        };
        assert_eq!(copied.descriptor_input(), retained.descriptor_input());
        assert_eq!(mmio.descriptor_input(), (0x8000, None));
        let leaf = |backing, perm| AarchUnpublishedForkMappingV1::UserPage {
            va: 0x4000,
            perm,
            backing,
        };
        let low = |executable| AarchUnpublishedForkMappingV1::LowBlock {
            va: 0x20_0000,
            identity: block,
            access: LowBlockAccessV1::General(executable),
        };
        let journal = [
            leaf(copied, PERM_X),
            leaf(copied, 3),
            leaf(retained, PERM_X),
            leaf(mmio, PERM_X),
            low(false),
            low(true),
        ];
        let copy_spans: Vec<_> = journal
            .iter()
            .filter_map(|mapping| {
                mapping
                    .copied_executable()
                    .map(|id| (id.physical_start(), id.byte_len()))
            })
            .collect();
        assert_eq!(
            copy_spans,
            [(0x6000_0000, PAGE_SIZE), (0x6400_0000, LOW_USER_BLOCK_SIZE)]
        );
        assert_eq!(journal[0].range(), (0x4000, PAGE_SIZE));
        assert_eq!(journal[5].range(), (0x20_0000, LOW_USER_BLOCK_SIZE));
    }

    #[test]
    fn owned_backing_exact_rejections_leave_metadata_storage_and_live_allocations_unchanged() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        for case in 0..8 {
            let mut ledger =
                AllocationProvenanceLedgerV1::<102>::new(AllocatorDomainV1::UserPage4K);
            let valid = ledger
                .issue_fresh(
                    0x60000000,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let other = ledger
                .issue_fresh(
                    0x60001000,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let table = ledger
                .issue_fresh(
                    0x60002000,
                    AllocationClassV1::TranslationTable,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let stale = ledger
                .issue_fresh(
                    0x60003000,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let returned = ledger.reserve_return(stale).unwrap();
            ledger.commit_return_infallible(returned);
            let recycled = ledger.issue_recycled(AllocationClassV1::UserData).unwrap();
            let mut blocks =
                AllocationProvenanceLedgerV1::<103>::new(AllocatorDomainV1::UserBlock2M);
            let block = blocks
                .issue_fresh(
                    0x70000000,
                    AllocationClassV1::LowUserBlock,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap();
            let allocation = match case {
                0 => table.identity(),
                1 => block.identity(),
                2 => stale.identity(),
                _ => valid.identity(),
            };
            let mut live = record(1);
            let va = 0x334000000;
            if case == 6 {
                live.page_backings = PageBackingInventory::new();
            } else if case == 7 {
                let mut endpoint = receipt(va, 0x74000000);
                let identity = crate::memory::endpoint_mmio_core::EndpointMmioIdentityV1 {
                    generation: 1,
                    endpoint_resource: 0xf0000001,
                    endpoint_incarnation: 2,
                    target: crate::memory::endpoint_mmio_core::EndpointMmioTargetV1 {
                        pid: 2,
                        root: 0x400000,
                        address_revision: 3,
                        address_space_incarnation: 4,
                    },
                    virtual_start: va,
                    physical_start: endpoint.physical,
                    byte_len: PAGE_SIZE,
                    permissions: 3,
                };
                endpoint.provenance =
                    PageBackingProvenanceV1::EndpointBar(identity.leaf(0).unwrap());
                live.page_backings.insert_reserved(endpoint).unwrap();
            }
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let storage = inventory_storage(&live);
            let observations = core::cell::Cell::new(0);
            let result = live.replace_owned_page_backing_exact(
                if case == 5 { va + 1 } else { va },
                allocation,
                |physical| {
                    assert_eq!(observations.replace(1), 0);
                    assert_eq!(physical, allocation.physical_start());
                    if case == 4 {
                        receipt(va, physical).resource
                    } else {
                        None
                    }
                },
                |identity| {
                    assert_eq!(observations.replace(2), 1);
                    if case == 1 {
                        blocks.observe_live_exact(identity)
                    } else if case == 3 {
                        Some(other)
                    } else {
                        ledger.observe_live_exact(identity)
                    }
                },
            );
            let expected = match case {
                6 => ENOMEM,
                7 => abi::errno::EPERM as Errno,
                _ => abi::errno::EINVAL as Errno,
            };
            assert_eq!(result, Err(expected), "case {case}");
            assert!(live == before, "case {case}");
            assert_eq!(inventory_storage(&live), storage, "case {case}");
            assert_eq!(
                observations.get(),
                match case {
                    5 => 0,
                    4 => 1,
                    _ => 2,
                }
            );
            for witness in [valid, other, table, recycled] {
                assert_eq!(ledger.observe_live_exact(witness.identity()), Some(witness));
            }
            assert_eq!(ledger.observe_live_exact(stale.identity()), None);
            assert_eq!(ledger.record_count(), 4);
            assert_eq!(ledger.free_count(), 0);
            assert_eq!(blocks.observe_live_exact(block.identity()), Some(block));
            assert_eq!(ledger.validate_state(), Ok(()));
        }
    }

    #[test]
    fn owned_backing_exact_partial_registration_leaves_allocations_for_explicit_abort() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<104>::new(AllocatorDomainV1::UserPage4K);
        let mut journal = Vec::with_capacity(2);
        let mut child = record(0);
        let storage = inventory_storage(&child);
        for i in 0..2 {
            let allocation = ledger
                .issue_fresh(
                    0x60000000 + i * PAGE_SIZE,
                    AllocationClassV1::UserData,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            journal.push(allocation);
            let before = child.try_clone_for_mapping_transaction().unwrap();
            let result = child.replace_owned_page_backing_exact(
                0x334000000 + i * PAGE_SIZE,
                allocation,
                |_| None,
                |identity| {
                    if i == 0 {
                        ledger.observe_live_exact(identity)
                    } else {
                        None
                    }
                },
            );
            if i == 0 {
                assert_eq!(result, Ok(None));
            } else {
                assert_eq!(result, Err(abi::errno::EINVAL as Errno));
                assert!(child == before);
            }
            assert_eq!(inventory_storage(&child), storage);
        }
        assert_eq!(child.page_backings.len(), 1);
        assert_eq!(ledger.free_count(), 0);
        for identity in &journal {
            assert!(ledger.observe_live_exact(*identity).is_some());
        }
        drop(child);
        for identity in journal.into_iter().rev() {
            let returned = ledger.reserve_return_identity(identity).unwrap();
            ledger.commit_return_infallible(returned);
        }
        assert_eq!(ledger.free_count(), 2);
        assert_eq!(ledger.validate_state(), Ok(()));
    }

    #[test]
    fn single_vma_edits_match_full_plan_and_do_not_move_the_area_allocation() {
        let area = area(0x100000, 4 * 4096, 3);
        for (offset, length, prot) in [(0, 1, 1), (1, 2, 1), (0, 4, 1), (1, 2, 3)] {
            let mut live = record(0);
            live.areas.reserve(8);
            live.areas.push(Vma {
                start: area.start - 4096,
                len: 4096,
                prot: 1,
                ..area
            });
            live.areas.push(area);
            live.areas.push(Vma {
                start: area.end(),
                len: 4096,
                prot: 1,
                ..area
            });
            let mut reference = live.try_clone_for_mapping_transaction().unwrap();
            let old = live.areas.as_ptr();
            let address = area.start + offset * 4096;
            PreparedProcMemProtectionV1::prepare_with_reservation(
                &mut reference,
                address,
                length * 4096,
                prot,
                |areas, size| areas.try_reserve_exact(size).map_err(|_| ENOMEM),
            )
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
            let plan =
                PreparedProcMemProtectionV1::prepare(&mut live, address, length * 4096, prot)
                    .unwrap();
            assert!(matches!(
                &plan.areas,
                ProtectionAreaEdit::WithinCapacity { .. }
            ));
            plan.commit_with(|| Ok(())).unwrap();
            assert!(live.areas == reference.areas);
            assert_eq!(live.areas.as_ptr(), old);
        }
    }

    #[test]
    fn protection_permission_and_reservation_failures_leave_all_live_metadata_unchanged() {
        let mut live = record(4);
        let mut limited = live.page_backings.get_va(0x100000).unwrap();
        limited.permission_ceiling = 1;
        live.page_backings.replace_reserved(limited).unwrap();
        let original = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let areas = (live.areas.as_ptr(), live.areas.capacity());
        let result = PreparedProcMemProtectionV1::prepare_with_reservation(
            &mut live,
            0x100000,
            PAGE_SIZE as usize,
            3,
            |_, _| panic!("permission rejection must precede reservation"),
        );
        assert!(matches!(result, Err(abi::errno::EPERM)));
        drop(result);
        for reserve in [0, 1] {
            let result = PreparedProcMemProtectionV1::prepare_with_reservation(
                &mut live,
                0x100000,
                PAGE_SIZE as usize,
                1,
                |_, _| if reserve == 0 { Err(ENOMEM) } else { Ok(()) },
            );
            assert!(matches!(result, Err(ENOMEM)));
            drop(result);
            assert!(live == original);
            assert_eq!(inventory_storage(&live), storage);
            assert_eq!((live.areas.as_ptr(), live.areas.capacity()), areas);
        }
        for (addr, len, prot) in [
            (0x100000, 0, 1),
            (u64::MAX - 100, 4096, 1),
            (0x100000, 4096, 8),
            (0x200000, 4096, 1),
        ] {
            let result = PreparedProcMemProtectionV1::prepare(&mut live, addr, len, prot);
            assert!(result.is_err());
            drop(result);
            assert!(live == original);
            assert_eq!(inventory_storage(&live), storage);
        }
    }

    #[test]
    fn protection_descriptor_apply_failure_and_dropped_plan_never_publish_areas() {
        let mut live = record(16);
        let original = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let areas = (live.areas.as_ptr(), live.areas.capacity());
        drop(PreparedProcMemProtectionV1::prepare(&mut live, 0x101000, 4096, 1).unwrap());
        assert!(live == original);
        let applied = core::cell::Cell::new(0);
        let rollback = core::cell::Cell::new(false);
        struct ApplyOwner<'a>(&'a core::cell::Cell<bool>);
        impl Drop for ApplyOwner<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let transaction = ApplyOwner(&rollback);
        let failure = PreparedProcMemProtectionV1::prepare(&mut live, 0x101000, 4096, 1)
            .unwrap()
            .commit_with(|| {
                let _transaction = transaction;
                applied.set(applied.get() + 1);
                Err::<(), _>(EBUSY)
            });
        assert_eq!(failure, Err(EBUSY));
        assert_eq!(applied.get(), 1);
        assert!(rollback.get());
        assert!(live == original);
        assert_eq!(inventory_storage(&live), storage);
        assert_eq!((live.areas.as_ptr(), live.areas.capacity()), areas);
    }

    fn fork_buffer_rows<T: Copy>(values: &[T], spare: usize) -> PageMetadataRows<T> {
        let mut rows = PageMetadataRows::new();
        rows.reserve_slots(values.len() + spare).unwrap();
        for value in values {
            rows.push_reserved(*value);
        }
        rows
    }

    #[test]
    fn growing_fork_mapping_chunks_preserve_descriptors_and_release_parent_before_reserve() {
        const ROWS: usize = 512 * MAPPING_DEPENDENCY_CHUNK_ENTRIES + 1;
        let mut child = record(0);
        let mut pages = PageMetadataRows::<[u64; 5]>::new();
        let mut dependencies = Vec::<u64>::with_capacity(1);
        let mut mappings = PageMetadataRows::<[u64; 8]>::new();
        let mut first_mapping = core::ptr::null();
        let mut first_page = core::ptr::null();
        let mut releases = 0;
        for n in 0..ROWS {
            PreparedForkPageBuffersV1::reuse_or_prepare(
                &mut child,
                &mut pages,
                &mut mappings,
                &mut dependencies,
                || releases += 1,
            )
            .unwrap()
            .stage_with(|_, pages, mappings, _| {
                pages.push_reserved([n as u64; 5]);
                mappings.push_reserved([n as u64; 8]);
            });
            if n == 0 {
                first_mapping = mappings.as_ptr();
                first_page = pages.as_ptr();
            }
        }
        assert_eq!(mappings.len(), ROWS);
        assert_eq!(pages.len(), ROWS);
        assert_eq!(mappings.as_ptr(), first_mapping);
        assert_eq!(pages.as_ptr(), first_page);
        assert_eq!(releases, ROWS.div_ceil(MAPPING_DEPENDENCY_CHUNK_ENTRIES));
        assert!(
            mappings
                .iter()
                .enumerate()
                .all(|(i, row)| *row == [i as u64; 8])
        );
        assert!(
            pages
                .drain_all()
                .rev()
                .zip((0..ROWS).rev())
                .all(|(row, n)| row == [n as u64; 5])
        );
        assert_eq!(pages.len(), 0);
        assert_eq!(pages.capacity(), 0);
    }

    #[test]
    fn fork_page_spare_each_buffer_failure_keeps_prefix_and_never_enters_effect() {
        use ForkPageSpareBufferV1::{
            BackingDense, BackingPa, BackingVa, ExternalDependencies, Mappings, PageAllocations,
        };
        for fail in [
            BackingDense,
            BackingVa,
            BackingPa,
            PageAllocations,
            Mappings,
            ExternalDependencies,
        ] {
            let mut child = record(3).try_clone_for_mapping_transaction().unwrap();
            let before = child.try_clone_for_mapping_transaction().unwrap();
            let mut pages = fork_buffer_rows(&[10_u64, 20], 0);
            let mut mappings = fork_buffer_rows(&[1_u64, 2, 3, 4], 0);
            let mut dependencies = vec![7_u64];
            let mut low_blocks = vec![30_u64, 40];
            let mut calls = Vec::new();
            let entered = core::cell::Cell::new(false);
            let result = PreparedForkPageBuffersV1::prepare_with_reservation(
                &mut child,
                &mut pages,
                &mut mappings,
                &mut dependencies,
                |buffer| {
                    calls.push(buffer);
                    if buffer == fail { Err(ENOMEM) } else { Ok(()) }
                },
            )
            .map(|prepared| prepared.stage_with(|_, _, _, _| entered.set(true)));
            assert_eq!(result, Err((fail, ENOMEM)));
            assert_eq!(calls.last(), Some(&fail));
            assert!(
                !entered.get(),
                "parent authority/fault-in/child allocation not entered"
            );
            assert!(child == before);
            assert_eq!(pages.iter().copied().collect::<Vec<_>>(), [10, 20]);
            assert_eq!(mappings.iter().copied().collect::<Vec<_>>(), [1, 2, 3, 4]);
            assert_eq!(dependencies, [7]);
            // The same iterator used by both production free functions consumes
            // an existing page and low-block prefix once, in reverse order.
            let mut released = Vec::new();
            released.extend(pages.drain_all().rev());
            released.extend(fork_allocations_reverse(&mut low_blocks));
            assert_eq!(released, [20, 10, 40, 30]);
            assert_eq!(pages.drain_all().rev().count(), 0);
            assert_eq!(fork_allocations_reverse(&mut low_blocks).count(), 0);
        }

        for missing in 0..3 {
            let mut child = record(0);
            match missing {
                0 => child.page_backings.entries = PageMetadataRows::new(),
                1 => child.page_backings.by_va = PageKeyIndex::new(),
                _ => child.page_backings.by_pa = PageKeyIndex::new(),
            }
            let mut pages = fork_buffer_rows::<u64>(&[], 1);
            let mut mappings = fork_buffer_rows::<u64>(&[], 1);
            let released = core::cell::Cell::new(false);
            PreparedForkPageBuffersV1::reuse_or_prepare(
                &mut child,
                &mut pages,
                &mut mappings,
                &mut Vec::<u64>::with_capacity(1),
                || released.set(true),
            )
            .unwrap();
            assert!(released.get(), "index {missing} has no spare slot");
        }
    }

    #[test]
    fn independently_frozen_break_page_is_bounded_and_survives_another_fork() {
        // The break is the libOS's private zero-fill range (stage B3).
        let mut child = record(0);
        let start = abi::linux_memory::BREAK_BASE_V1;
        let area = Vma {
            start,
            len: 4 * PAGE_SIZE as usize,
            prot: PROT_READ | PROT_WRITE,
            flags: MAP_PRIVATE,
            zero_fill_on_discard: true,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        };
        child.areas = vec![area];
        assert!(ForkPrivateSnapshots::eligible(&area, start, &[]));
        assert!(!ForkPrivateSnapshots::eligible(&area, area.end(), &[]));
        let mut frozen = ForkPrivateSnapshots::new();
        frozen.prepare(&mut child, || {});
        let mut parent = vec![0x37u8; PAGE_SIZE as usize];
        assert!(frozen.capture(start, &parent));
        parent.fill(0);
        assert_eq!(frozen.install(&mut child), Ok(1));
        let copied = child
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        let fill = file_fill_for_page_from_maps(&copied.file_maps, start).unwrap();
        assert!(
            unsafe { core::slice::from_raw_parts(fill.src_ptr, fill.copy_len) }
                .iter()
                .all(|&b| b == 0x37)
        );
        assert!(copied.fault_area(area.end()).is_none());
        assert!(copied.page_backing(start).is_none());
    }

    #[test]
    fn fork_freezes_dirty_private_file_bytes_before_parent_changes() {
        let page = PAGE_SIZE as usize;
        let start = MMAP_BASE;
        let mut source = alloc::vec![0x51u8; 20 * page];
        let mut child = record(0);
        child.areas = vec![Vma {
            start,
            len: source.len(),
            prot: PROT_READ | PROT_WRITE,
            flags: MAP_PRIVATE,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        }];
        child.file_maps = vec![FileLazyMap {
            start,
            len: source.len(),
            file_addr: source.as_ptr() as usize,
            file_len: source.len(),
            file_off: 0,
            valid_len: source.len(),
            maximum_prot: None,
            snapshot: None,
        }];
        let mut frozen = ForkPrivateSnapshots::new();
        let mut dirty = vec![0; page];
        for i in 1..19 {
            let va = start + i * PAGE_SIZE;
            assert!(ForkPrivateSnapshots::eligible(
                &child.areas[0],
                va,
                &child.file_maps
            ));
            frozen.prepare(&mut child, || {});
            dirty.fill(i as u8);
            assert!(frozen.capture(va, &dirty));
        }
        dirty.fill(0xee);
        source.fill(0xa9);
        frozen.install(&mut child).unwrap();
        let nested = child
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        drop(child);
        for i in 0..20 {
            let va = start + i * PAGE_SIZE;
            let fill = file_fill_for_page_from_maps(&nested.file_maps, va).unwrap();
            let bytes = unsafe { core::slice::from_raw_parts(fill.src_ptr, fill.copy_len) };
            let expected = if i == 0 || i == 19 { 0xa9 } else { i as u8 };
            assert_eq!(bytes.len(), page);
            assert!(bytes.iter().all(|&v| v == expected));
            assert!(nested.page_backing(va).is_none());
        }
        let mut area = nested.areas[0];
        area.flags = 0x01; // Linux MAP_SHARED.
        assert!(!ForkPrivateSnapshots::eligible(
            &area,
            start,
            &nested.file_maps
        ));
        area.flags = MAP_PRIVATE;
        area.zero_fill_on_discard = true;
        assert!(!ForkPrivateSnapshots::eligible(
            &area,
            start,
            &nested.file_maps
        ));
        area.zero_fill_on_discard = false;
        area.prot |= PROT_EXEC;
        assert!(!ForkPrivateSnapshots::eligible(
            &area,
            start,
            &nested.file_maps
        ));
    }

    #[test]
    fn frozen_anonymous_page_keeps_its_bytes_until_explicit_discard() {
        let page = PAGE_SIZE as usize;
        let start = MMAP_BASE;
        let mut child = record(0);
        child.file_maps.clear();
        child.areas = vec![Vma {
            start,
            len: 3 * page,
            prot: PROT_READ | PROT_WRITE,
            flags: MAP_PRIVATE,
            zero_fill_on_discard: true,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        }];
        let mut frozen = ForkPrivateSnapshots::new();
        for i in 0..3 {
            let va = start + i * PAGE_SIZE;
            assert!(ForkPrivateSnapshots::eligible(&child.areas[0], va, &[]));
            frozen.prepare(&mut child, || {});
            assert!(frozen.capture(va, &vec![i as u8 + 3; page]));
        }
        frozen.install(&mut child).unwrap();
        let middle = start + PAGE_SIZE;
        assert!(
            child
                .validate_private_discard(middle, middle + PAGE_SIZE)
                .is_err()
        );
        let discard = child
            .private_discard_sources(middle, middle + PAGE_SIZE)
            .unwrap();
        assert_eq!(discard, 1..2);
        child.file_maps.drain(discard);
        assert!(
            child
                .validate_private_discard(middle, middle + PAGE_SIZE)
                .is_ok()
        );
        assert!(file_fill_for_page_from_maps(&child.file_maps, middle).is_none());
        for i in [0, 2] {
            let map = file_mapping_at(&child.file_maps, start + i * PAGE_SIZE).unwrap();
            assert!(map.is_fork_page());
            assert_eq!(
                map.snapshot.as_ref().unwrap().range(map.file_off, 1),
                Some(&[i as u8 + 3][..])
            );
        }
    }

    #[test]
    fn fork_bulk_backings_preserve_exact_rows_aliases_and_duplicate_rejection() {
        fn build(pairs: &[(u64, u64)]) -> Result<PageBackingInventory, u64> {
            let mut builder = ForkBackingBuilder::new();
            for &(va, pa) in pairs {
                if !builder.fork_spare_available() {
                    builder.reserve_fork_spare(|_| Ok(())).unwrap();
                }
                builder
                    .0
                    .entries
                    .push_reserved(receipt(va * PAGE_SIZE, pa * PAGE_SIZE));
            }
            builder.finish()
        }
        assert!(build(&[]).unwrap().is_empty());
        for pairs in [
            &[(1, 4), (2, 5), (3, 6)][..],
            &[(1, 6), (2, 5), (3, 4)],
            &[(9, 7), (1, 7), (3, 8)],
        ] {
            let inventory = build(pairs).unwrap();
            assert_eq!(inventory.len(), pairs.len());
            for (i, &(va, pa)) in pairs.iter().enumerate() {
                assert_eq!(inventory.slot(va * PAGE_SIZE), Some(i));
                assert_eq!(
                    inventory.get_va(va * PAGE_SIZE),
                    Some(receipt(va * PAGE_SIZE, pa * PAGE_SIZE))
                );
                assert_eq!(
                    inventory.uniquely_maps_physical(pa * PAGE_SIZE),
                    pairs.iter().filter(|r| r.1 == pa).count() == 1
                );
            }
        }
        assert_eq!(build(&[(1, 4), (3, 5), (1, 7)]).unwrap_err(), PAGE_SIZE);
        for stop in 0..3 {
            let mut builder = ForkBackingBuilder::new();
            assert_eq!(
                builder.reserve_fork_spare(|index| if index == stop {
                    Err(ENOMEM)
                } else {
                    Ok(())
                }),
                Err(ENOMEM)
            );
            assert!(builder.finish().unwrap().is_empty());
        }
    }

    struct ForkParentOwnerTest {
        generation: u64,
        drops: alloc::rc::Rc<core::cell::RefCell<Vec<u64>>>,
    }

    impl Drop for ForkParentOwnerTest {
        fn drop(&mut self) {
            self.drops.borrow_mut().push(self.generation);
        }
    }

    #[test]
    fn fork_parent_window_bounds_keep_last_candidate_and_partial_vma_page() {
        let identity = [4102, 0x1000, 2, 3, 4];
        // A non-page-aligned VMA still has the old ceil-enumerated last page.
        for bytes in [1_usize, 4095, 4096, 4097, 16 * 4096 + 1] {
            let pages = bytes.div_ceil(PAGE_SIZE as usize);
            for visits in 1..=16 {
                for first_index in [0_usize, 510, 511] {
                    let first = (512 + first_index) as u64 * PAGE_SIZE;
                    let expected = pages.min(visits).min(512 - first_index);
                    let window = ForkParentReadWindowV1::capture_with(
                        identity,
                        first,
                        pages,
                        visits,
                        |raw| {
                            assert_eq!(raw.len(), expected);
                            raw.fill(0);
                            Ok::<(), Errno>(())
                        },
                    )
                    .unwrap()
                    .unwrap();
                    assert_eq!(window.len, expected);
                    assert_eq!(window.raw_for(&identity, first), Some(0));
                    assert_eq!(
                        window.raw_for(&identity, first + (expected - 1) as u64 * PAGE_SIZE),
                        Some(0)
                    );
                    assert_eq!(
                        window.raw_for(&identity, first + expected as u64 * PAGE_SIZE),
                        None
                    );
                }
            }
        }
        for (key, va, pages, visits) in [
            ([0, 0x1000, 2, 3, 4], 0x1000, 1, 1),
            ([u64::from(u32::MAX) + 1, 0x1000, 2, 3, 4], 0x1000, 1, 1),
            ([4102, 0x1001, 2, 3, 4], 0x1000, 1, 1),
            (identity, 0x1001, 1, 1),
            (identity, u64::MAX - (PAGE_SIZE - 1), 1, 1),
            (identity, 0x1000, 0, 1),
            (identity, 0x1000, 1, 0),
            (identity, 0x1000, 1, 17),
        ] {
            assert!(
                ForkParentReadWindowV1::capture_with(
                    key,
                    va,
                    pages,
                    visits,
                    |_| -> Result<(), Errno> {
                        panic!("invalid bounds must not read a descriptor");
                    }
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn fork_empty_runs_charge_only_exact_unchanged_zero_leaves_under_current_owner() {
        let start = MMAP_BASE;
        let ident = [4102, 0x1000, 2, 3, 4];
        for bad_index in 0..=16 {
            for raw in [1, 3, 0x7003] {
                let mut chunk = ForkParentAuthorityChunkV1::new();
                chunk
                    .with_candidate(|chunk| {
                        let mut parent = ForkParentReadAuthorityV1::new(44);
                        parent.read_raw_with(ident, start, 16, 16, |_, slots| {
                            if bad_index < 16 {
                                slots[bad_index] = raw;
                            }
                            Ok::<(), Errno>(())
                        })?;
                        chunk.authority = Some(parent);
                        Ok::<(), Errno>(())
                    })
                    .unwrap();
                let expected = if bad_index >= 4 { bad_index - 1 } else { 0 };
                assert_eq!(chunk.skip_empty_after(start, 15, |_, _, _| false), 0);
                assert_eq!(chunk.visits, 1);
                assert_eq!(chunk.skip_empty_after(start + 1, 15, |_, _, _| panic!()), 0);
                assert_eq!(
                    chunk.skip_empty_after(start, 15, |owner, lo, hi| {
                        assert_eq!(*owner, 44);
                        assert_eq!(
                            (lo, hi),
                            (start + PAGE_SIZE, start + (1 + expected as u64) * PAGE_SIZE)
                        );
                        true
                    }),
                    expected
                );
                assert_eq!(chunk.visits, (expected + 1) % 16);
                assert_eq!(chunk.authority.is_none(), expected == 15);
            }
        }
    }

    #[test]
    fn fork_empty_range_uses_exact_file_sources_and_detects_one_middle_receipt() {
        let start = MMAP_BASE;
        let end = start + 16 * PAGE_SIZE;
        let mut parent = record(0);
        parent
            .commit_range_metadata(start, (end - start) as usize, true, 3, 0x22, false)
            .unwrap();
        let file = FileLazyMap {
            start: start + 3 * PAGE_SIZE,
            len: 2 * PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: 0x200000,
            file_off: 13,
            file_len: 8192,
            valid_len: 4113,
        };
        assert_eq!(parent.try_register_fresh_file_map(file.clone()), Ok(true));
        let area = parent.find_vma(start).unwrap();
        let files = [file.clone()];
        assert!(parent.can_inherit_fork_holes(start, end, Some(area), &files));
        parent.file_maps[0].valid_len -= 1;
        assert!(!parent.can_inherit_fork_holes(start, end, Some(area), &files));
        assert!(parent.can_inherit_fork_holes(start, file.start, Some(area), &files));
        parent.file_maps[0] = file;
        let mut external = area;
        external.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        assert!(!parent.can_inherit_fork_holes(start, end, Some(external), &files));
        parent.reserve_page_backings(1).unwrap();
        parent
            .page_backings
            .push(receipt(start + 8 * PAGE_SIZE, 0x70400000));
        assert!(!parent.can_inherit_fork_holes(start, end, Some(area), &files));
        assert!(!parent.can_inherit_fork_holes(start, end, None, &[]));
        assert!(parent.can_inherit_fork_holes(start, start + 8 * PAGE_SIZE, None, &[]));
    }

    #[test]
    fn fork_parent_window_exact_identity_and_future_raw_are_observations_only() {
        let identity = [4102, 0x1000, 2, 3, 4];
        let mut owner = ForkParentReadAuthorityV1::new(());
        assert_eq!(
            owner
                .read_raw_with(identity, 0x200000, 3, 16, |_, raw| {
                    raw.copy_from_slice(&[0x3003, 1, 0]);
                    Ok::<(), Errno>(())
                })
                .unwrap(),
            Some(0x3003)
        );
        // The future invalid leaf does not fail the current visit. Its raw kind
        // reaches the real paging decoder only when that VA is later requested.
        assert_eq!(
            owner
                .read_raw_with(identity, 0x201000, 2, 15, |_, _| -> Result<(), Errno> {
                    panic!("same-owner hit must not perform another pool audit");
                })
                .unwrap(),
            Some(1)
        );
        let window = owner.window.as_ref().unwrap();
        for field in 0..identity.len() {
            let mut foreign = identity;
            foreign[field] += if field == 1 { PAGE_SIZE } else { 1 };
            assert_eq!(window.raw_for(&foreign, 0x200000), None);
        }
        assert_eq!(window.raw_for(&identity, 0x1ff000), None);
        assert_eq!(window.raw_for(&identity, 0x200001), None);
        assert_eq!(window.raw_for(&identity, 0x203000), None);
        owner.invalidate_window();
        assert_eq!(
            owner
                .read_raw_with(identity, 0x200000, 1, 14, |_, raw| {
                    // Same identity and VA at a new VMA boundary must recapture.
                    raw[0] = 0x5003;
                    Ok::<(), Errno>(())
                })
                .unwrap(),
            Some(0x5003)
        );
        for (pages, visits) in [(0, 14), (1, 0), (1, 17)] {
            owner.window = ForkParentReadWindowV1::capture_with(identity, 0x200000, 1, 1, |raw| {
                raw[0] = 0x5003;
                Ok::<(), Errno>(())
            })
            .unwrap();
            assert_eq!(
                owner
                    .read_raw_with(
                        identity,
                        0x200000,
                        pages,
                        visits,
                        |_, _| -> Result<(), Errno> {
                            panic!("invalid hit bounds must not read");
                        }
                    )
                    .unwrap(),
                None
            );
            assert!(owner.window.is_none());
        }
    }

    #[test]
    fn fork_absent_leaf_run_stops_at_present_leaves_unreadable_slots_and_the_l2_span() {
        let base = MMAP_BASE & !((1 << 30) - 1);
        let empty = [0u64; 512];
        let mut present_at_five = [0u64; 512];
        present_at_five[5] = 0x4003;
        assert_eq!(
            fork_absent_leaf_run(base + 1, 8, |_| ForkHoleL2SlotV1::Absent),
            0
        );
        assert_eq!(fork_absent_leaf_run(base, 0, |_| panic!()), 0);
        // Empty L2 slots count whole tables, never more than the limit.
        let mut slots = Vec::new();
        assert_eq!(
            fork_absent_leaf_run(base + 3 * PAGE_SIZE, 1500, |slot| {
                slots.push(slot);
                ForkHoleL2SlotV1::Absent
            }),
            1500
        );
        assert_eq!(slots, [0, 1, 2]);
        // An existing table contributes only its leading empty leaves.
        assert_eq!(
            fork_absent_leaf_run(base + 510 * PAGE_SIZE, 4096, |slot| match slot {
                0 => ForkHoleL2SlotV1::Leaves(&empty),
                1 => ForkHoleL2SlotV1::Leaves(&present_at_five),
                _ => panic!("scan continued past a present leaf"),
            }),
            2 + 5
        );
        assert_eq!(
            fork_absent_leaf_run(base + 5 * PAGE_SIZE, 4096, |_| {
                ForkHoleL2SlotV1::Leaves(&present_at_five)
            }),
            0
        );
        assert_eq!(
            fork_absent_leaf_run(base + 6 * PAGE_SIZE, 4096, |slot| match slot {
                0 => ForkHoleL2SlotV1::Leaves(&present_at_five),
                1 => ForkHoleL2SlotV1::Absent,
                2 => ForkHoleL2SlotV1::Stop,
                _ => panic!("scan continued past an unreadable slot"),
            }),
            506 + 512
        );
        // The run never leaves the 1 GiB span of its L2 table.
        let last = base + (1 << 30) - 2 * PAGE_SIZE;
        assert_eq!(
            fork_absent_leaf_run(last, 4096, |slot| {
                assert_eq!(slot, 511);
                ForkHoleL2SlotV1::Absent
            }),
            2
        );
    }

    #[test]
    fn fork_hole_run_extension_avoids_writable_file_backed_leaves() {
        let start = MMAP_BASE + 16 * PAGE_SIZE;
        let area = |prot| Vma {
            start: MMAP_BASE,
            len: 1 << 30,
            prot,
            flags: MAP_PRIVATE,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        };
        let file = |first_page: u64, pages: usize| FileLazyMap {
            maximum_prot: None,
            snapshot: None,
            start: MMAP_BASE + first_page * PAGE_SIZE,
            len: pages * PAGE_SIZE as usize,
            file_addr: 0x1000,
            file_len: pages * PAGE_SIZE as usize,
            file_off: 0,
            valid_len: pages * PAGE_SIZE as usize,
        };
        let files = [file(0, 4), file(26, 2), file(4000, 1)];
        let limit = FORK_PARENT_HOLE_RUN_PAGES;
        let page = |n: u64| start + n * PAGE_SIZE;
        let scan = |area, files: &[FileLazyMap], first, more| {
            fork_hole_run_extension_limit(area, files, first, first, more)
        };
        assert_eq!(scan(None, &files, start, 9000), limit);
        assert_eq!(scan(None, &files, start, 7), 7);
        for prot in [0, PROT_READ, PROT_READ | PROT_EXEC] {
            assert_eq!(scan(Some(area(prot)), &files, start, 9000), limit);
        }
        let writable = Some(area(PROT_READ | PROT_WRITE));
        // The scan ends before the first file-backed page of a writable area.
        assert_eq!(scan(writable, &files, start, 9000), 10);
        assert_eq!(scan(writable, &files, start, 4), 4);
        assert_eq!(scan(writable, &files, page(10), 9000), 0);
        assert_eq!(scan(writable, &files, page(11), 9000), 0);
        assert_eq!(scan(writable, &files, page(12), 9000), 4000 - 28);
        assert_eq!(scan(writable, &files[..2], page(12), 9000), limit);
        assert_eq!(scan(writable, &[], start, 9000), limit);
        // Window leaves before the scan count toward the same bounded range.
        assert_eq!(
            fork_hole_run_extension_limit(None, &files, start, page(15), 9000),
            limit - 15
        );
        assert_eq!(
            fork_hole_run_extension_limit(None, &files, start, page(15), 3),
            3
        );
        assert_eq!(
            fork_hole_run_extension_limit(writable, &files, start, page(5), 9000),
            5
        );
        for next in [10, 12, 15] {
            assert_eq!(
                fork_hole_run_extension_limit(writable, &files, start, page(next), 9000),
                0,
                "a window that reaches the file mapping is never continued"
            );
        }
    }

    #[test]
    fn fork_extended_empty_run_is_admitted_once_and_ends_the_owner_custody() {
        let start = MMAP_BASE;
        let page = |n: u64| start + n * PAGE_SIZE;
        let drops = alloc::rc::Rc::new(core::cell::RefCell::new(Vec::new()));
        let window = |present: Option<usize>| {
            let mut chunk = ForkParentAuthorityChunkV1::new();
            chunk
                .with_candidate(|chunk| {
                    let remaining = chunk.remaining_for_current_candidate();
                    let mut parent = ForkParentReadAuthorityV1::new(ForkParentOwnerTest {
                        generation: 7,
                        drops: drops.clone(),
                    });
                    let identity = [4102, 0x1000, 2, 3, 4];
                    parent.read_raw_with(identity, start, 4096, remaining, |_, slots| {
                        if let Some(index) = present {
                            slots[index] = 0x4003;
                        }
                        Ok::<(), Errno>(())
                    })?;
                    chunk.authority = Some(parent);
                    Ok::<(), Errno>(())
                })
                .unwrap();
            chunk
        };
        // The window is empty to its end, so the live table continues the run.
        // The scan may not add more than the five candidates that remain, and
        // a refused range falls back to the window that was read as empty.
        for accepted in [true, false] {
            drops.borrow_mut().clear();
            let admitted = core::cell::RefCell::new(Vec::new());
            let mut chunk = window(None);
            let skipped = chunk.skip_empty_run_after(
                start,
                20,
                |owner, next, more| {
                    assert_eq!((owner.generation, next, more), (7, page(16), 5));
                    more + 100
                },
                |_, lo, hi| {
                    admitted.borrow_mut().push((lo, hi));
                    accepted || hi == page(16)
                },
            );
            assert_eq!(skipped, if accepted { 20 } else { 15 });
            let ranges = [(page(1), page(21)), (page(1), page(16))];
            assert_eq!(*admitted.borrow(), ranges[..if accepted { 1 } else { 2 }]);
            // Either way sixteen visits or the scan ended this owner's hold.
            assert!(chunk.authority.is_none());
            assert_eq!(chunk.visits, 0);
            assert_eq!(*drops.borrow(), [7]);
        }
        // A present leaf inside the window ends the run there: no direct scan.
        drops.borrow_mut().clear();
        let mut chunk = window(Some(9));
        assert_eq!(
            chunk.skip_empty_run_after(
                start,
                4000,
                |_, _, _| panic!("scan past a present leaf"),
                |_, lo, hi| (lo, hi) == (page(1), page(9)),
            ),
            8
        );
        assert!(chunk.authority.is_some());
        assert_eq!(chunk.visits, 9);
        assert!(drops.borrow().is_empty());
    }

    #[test]
    fn fork_parent_window_compound_release_refault_and_error_invalidate_together() {
        let identity = [4102, 0x1000, 2, 3, 4];
        let drops = alloc::rc::Rc::new(core::cell::RefCell::new(Vec::new()));
        let mut chunk = ForkParentAuthorityChunkV1::new();
        let mut captures = 0;
        for candidate in 0..16 {
            chunk
                .with_candidate(|chunk| {
                    let remaining = chunk.remaining_for_current_candidate();
                    assert_eq!(remaining, 16 - candidate);
                    // Capacity release and refault both drop the compound owner,
                    // but retain the visit budget even if exact identity is equal.
                    if candidate == 5 || candidate == 9 {
                        chunk.release();
                        assert_eq!(chunk.remaining_for_current_candidate(), remaining);
                    }
                    if chunk.authority.is_none() {
                        captures += 1;
                        chunk.authority =
                            Some(ForkParentReadAuthorityV1::new(ForkParentOwnerTest {
                                generation: captures,
                                drops: drops.clone(),
                            }));
                    }
                    let raw = chunk.authority.as_mut().unwrap().read_raw_with(
                        identity,
                        0x200000 + candidate as u64 * PAGE_SIZE,
                        16 - candidate,
                        remaining,
                        |owner, raw| {
                            raw.fill(owner.generation);
                            Ok::<(), Errno>(())
                        },
                    )?;
                    assert_eq!(raw, Some(captures));
                    Ok::<(), Errno>(())
                })
                .unwrap();
        }
        assert!(chunk.authority.is_none());
        assert_eq!(*drops.borrow(), [1, 2, 3]);
        let result = chunk.with_candidate(|chunk| {
            chunk.authority = Some(ForkParentReadAuthorityV1::new(ForkParentOwnerTest {
                generation: 4,
                drops: drops.clone(),
            }));
            let remaining = chunk.remaining_for_current_candidate();
            chunk.authority.as_mut().unwrap().read_raw_with(
                identity,
                0x200000,
                1,
                remaining,
                |_, raw| {
                    raw[0] = 1;
                    Err::<(), _>(EBUSY)
                },
            )
        });
        assert_eq!(result, Err(EBUSY));
        assert!(chunk.authority.is_none());
        assert_eq!(*drops.borrow(), [1, 2, 3, 4]);
    }

    #[test]
    fn fork_resident_overlay_requires_exact_shared_identity_and_permissions() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserPage4K);
        let allocation = ledger
            .issue_fresh(
                0x60000000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let bindings = [ForkSharedAllocatorPageV1 {
            va: 0x350a32000,
            allocation,
            permissions: 3,
        }];
        let shared = ForkSharedAllocatorBindingsV1::from_sorted(&bindings).unwrap();
        let empty = ForkSharedAllocatorBindingsV1::from_sorted(&[]).unwrap();
        let va = bindings[0].va;
        assert!(shared.overlaps(va - PAGE_SIZE, va + PAGE_SIZE));
        assert!(shared.overlaps(va, va + PAGE_SIZE));
        assert!(!shared.overlaps(va - PAGE_SIZE, va));
        assert!(!shared.overlaps(va + PAGE_SIZE, va + 2 * PAGE_SIZE));
        assert!(!empty.overlaps(va, va + PAGE_SIZE));

        let mut page = receipt(bindings[0].va, allocation.physical_start());
        page.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        page.resource = None;
        page.allocator_identity = Some(allocation);
        page.permission_ceiling = 3;
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                page,
                3,
                &shared
            ),
            Ok(MappingBackingOwnership::ExternalBorrowed)
        );
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                page,
                3,
                &empty
            ),
            Err(EBUSY)
        );
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                page,
                1,
                &shared
            ),
            Err(EBUSY)
        );
        let mut wrong = page;
        wrong.physical += PAGE_SIZE;
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                wrong,
                3,
                &shared
            ),
            Err(EBUSY)
        );
        wrong = page;
        wrong.allocator_identity = None;
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                wrong,
                3,
                &shared
            ),
            Err(EBUSY)
        );
        let mut child = record(0);
        child.reserve_page_backings(1).unwrap();
        assert_eq!(shared.first_unstaged(&child), Some(page.va));
        child.record_exact_page_backing(page).unwrap();
        assert_eq!(shared.first_unstaged(&child), None);
        assert!(!page.permits_mapping_permissions(7));
        page.backing_ownership = MappingBackingOwnership::UserPagePoolOwned;
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::ExternalBorrowed,
                page,
                3,
                &shared
            ),
            Err(EBUSY)
        );
    }

    #[test]
    fn fork_shared_binding_shape_rejects_duplicate_unsorted_foreign_and_unknown_permissions() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserPage4K);
        let allocation = ledger
            .issue_fresh(
                0x60000000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let page = ForkSharedAllocatorPageV1 {
            va: 0x350a32000,
            allocation,
            permissions: 3,
        };
        for pages in [
            vec![page, page],
            vec![
                ForkSharedAllocatorPageV1 {
                    va: page.va + PAGE_SIZE,
                    ..page
                },
                page,
            ],
            vec![ForkSharedAllocatorPageV1 {
                permissions: 8,
                ..page
            }],
            vec![ForkSharedAllocatorPageV1 {
                va: page.va + 1,
                ..page
            }],
        ] {
            assert!(ForkSharedAllocatorBindingsV1::from_sorted(&pages).is_err());
        }
        let foreign = ledger
            .issue_fresh(
                0x60001000,
                AllocationClassV1::TranslationTable,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        assert!(
            ForkSharedAllocatorBindingsV1::from_sorted(&[ForkSharedAllocatorPageV1 {
                allocation: foreign,
                ..page
            }])
            .is_err()
        );
    }

    #[test]
    fn dormant_exact_shared_binding_adds_one_obligation_and_preserves_pa_for_reprotect() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserPage4K);
        let allocation = ledger
            .issue_fresh(
                0x60000000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let pages = [ForkSharedAllocatorPageV1 {
            va: 0x350a32000,
            allocation,
            permissions: 0,
        }];
        let bindings = ForkSharedAllocatorBindingsV1::from_sorted(&pages).unwrap();
        assert_eq!(bindings.maximum_backing_count(123), Ok(124));
        assert_eq!(bindings.maximum_backing_count(usize::MAX), Err(ENOMEM));
        let mut parent = record(0);
        parent.areas.push(Vma {
            start: pages[0].va,
            len: PAGE_SIZE as usize,
            prot: 0,
            flags: 0,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        });
        parent.reserve_page_backings(1).unwrap();
        let mut receipt = receipt(pages[0].va, allocation.physical_start());
        receipt.resource = None;
        receipt.allocator_identity = Some(allocation);
        receipt.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        receipt.permission_ceiling = 7;
        parent.record_exact_page_backing(receipt).unwrap();
        assert_eq!(
            fork_resident_backing_ownership(
                MappingBackingOwnership::UserPagePoolOwned,
                receipt,
                0,
                &bindings
            ),
            Ok(MappingBackingOwnership::ExternalBorrowed)
        );
        let mut child = parent
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        child
            .reserve_page_backings(bindings.maximum_backing_count(0).unwrap())
            .unwrap();
        assert_eq!(bindings.first_unstaged(&child), Some(pages[0].va));
        child.record_exact_page_backing(receipt).unwrap();
        assert_eq!(bindings.first_unstaged(&child), None);
        child
            .validate_page_permission_ceiling(pages[0].va, PAGE_SIZE as usize, 3)
            .unwrap();
        child
            .update_range_prot(pages[0].va, PAGE_SIZE as usize, 3)
            .unwrap();
        assert_eq!(
            child.page_backing(pages[0].va).unwrap().physical,
            allocation.physical_start()
        );
        assert_eq!(
            child.page_backing(pages[0].va).unwrap().allocator_identity,
            Some(allocation)
        );
    }

    #[test]
    fn readonly_external_ceiling_changes_only_with_exact_external_remap_metadata() {
        let mut live = record(0);
        let va = 0x334000000;
        live.register_range_with_ownership(
            va,
            PAGE_SIZE as usize,
            1,
            0x22,
            MappingBackingOwnership::UserPagePoolOwned,
        )
        .unwrap();
        let source = receipt(va, 0x68000000);
        let resource = source.resource.unwrap();
        assert!(
            live.replace_external_page_backing_with_ceiling(
                va,
                source.physical + PAGE_SIZE,
                resource,
                3
            )
            .is_err()
        );
        assert!(live.page_backing(va).is_none());
        live.replace_external_page_backing_with_ceiling(va, source.physical, resource, 1)
            .unwrap();
        live.replace_external_page_backing_with_ceiling(va, source.physical, resource, 3)
            .unwrap();
        live.update_range_prot(va, PAGE_SIZE as usize, 3).unwrap();
        assert_eq!(
            live.update_range_prot(va, PAGE_SIZE as usize, 5),
            Err(abi::errno::EPERM as Errno)
        );
    }

    #[test]
    fn aligned_initial_blocks_never_mix_write_and_execute_or_inherit_alignment_from_one_load() {
        use LowBlockAccessV1 as Access;
        let block = LOW_USER_BLOCK_SIZE;
        let image = || {
            [5, 4, 5, 4, 6]
                .into_iter()
                .enumerate()
                .map(|(i, flags)| InitialLoadV1 {
                    start: (2 * i as u64 + 1) * block,
                    size: if i == 4 { block + 1 } else { block - 4 },
                    file_size: block - 8,
                    alignment: block,
                    file_offset: i as u64 * block,
                    flags,
                })
        };
        for (i, want) in [5, 1, 1, 1, 5, 1, 1, 1, 3, 3].into_iter().enumerate() {
            let access = Access::initial((1 + i as u64) * block, block + 4096, image()).unwrap();
            assert_eq!(access.prot(), want);
            assert!(!access.writable() || !access.executable());
            assert!(access.extend(Access::General(true)).is_none());
        }
        for entry in [0, block - 1, 2 * block - 8, 3 * block, 9 * block, u64::MAX] {
            assert_eq!(Access::initial(block, entry, image()), None);
        }
        for n in 0..8 {
            let mut bad: Vec<_> = image().collect();
            match n {
                0 => bad[2].flags = 7,
                1 => bad[1].flags = 0,
                2 => bad[0].alignment = 4096,
                3 => bad[3].file_offset += 8,
                4 => bad[4].start += 4096,
                5 => bad[3].size = u64::MAX,
                6 => bad[2].file_size = block,
                _ => bad[1].start = block,
            }
            assert_eq!(
                Access::initial(block, block, bad.into_iter()),
                None,
                "load {n}"
            );
        }
        let compact = image().map(|mut load| {
            load.alignment = 65536;
            load
        });
        assert_eq!(
            Access::initial(block, block, compact),
            Some(Access::General(true))
        );
        assert_eq!(
            Access::General(false).extend(Access::General(true)),
            Some(Access::General(true))
        );
    }

    #[test]
    fn aligned_image_permissions_are_retained_across_metadata_clones_and_cannot_be_widened() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        use LowBlockAccessV1 as Access;
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserBlock2M);
        let mut live = record(0);
        for (i, access) in [Access::ReadExecute, Access::Read, Access::ReadWrite]
            .into_iter()
            .enumerate()
        {
            let physical = 0x60000000 + i as u64 * LOW_USER_BLOCK_SIZE;
            let allocation = ledger
                .issue_fresh(
                    physical,
                    AllocationClassV1::LowUserBlock,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            live = live
                .prepare_initial_image_low_block(
                    (i + 1) as u64 * LOW_USER_BLOCK_SIZE,
                    allocation,
                    access,
                )
                .unwrap();
            let copy = live.try_clone_for_mapping_transaction().unwrap();
            let block = copy.low_blocks[i];
            assert_eq!(block.access, access);
            assert_eq!(copy.areas[i].prot, access.prot());
            for prot in 0..8 {
                for offset in [0, LOW_USER_BLOCK_SIZE - PAGE_SIZE] {
                    let ok = copy
                        .validate_page_permission_ceiling(
                            block.start + offset,
                            PAGE_SIZE as usize,
                            prot,
                        )
                        .is_ok();
                    assert_eq!(ok, prot == access.prot());
                }
            }
            let mapping = AarchUnpublishedForkMappingV1::LowBlock {
                va: block.start,
                identity: allocation,
                access: block.access,
            };
            assert_eq!(
                mapping.copied_executable(),
                access.executable().then_some(allocation)
            );
        }
        assert!(
            live.validate_page_permission_ceiling(LOW_USER_BLOCK_SIZE * 2 - PAGE_SIZE, 8192, 5)
                .is_err()
        );
    }

    /// Code a process loads into itself is written without execute
    /// permission and settled once: no block is ever writable and executable,
    /// and what already ran or was settled stays as it is.
    #[test]
    fn a_written_block_is_settled_once_and_an_executable_one_never() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        use LowBlockAccessV1 as Access;
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserBlock2M);
        let mut live = record(0);
        for (index, access) in [
            Access::General(true),
            Access::General(false),
            Access::General(false),
        ]
        .into_iter()
        .enumerate()
        {
            let step = index as u64 * LOW_USER_BLOCK_SIZE;
            let block = ledger
                .issue_fresh(
                    0x60000000 + step,
                    AllocationClassV1::LowUserBlock,
                    AllocationOriginV1::FreshExtent,
                )
                .unwrap()
                .identity();
            live = live
                .prepare_initial_image_low_block(0x200000 + step, block, access)
                .unwrap();
        }
        let block = LOW_USER_BLOCK_SIZE as usize;
        let settled = live
            .prepare_settled_low_blocks(0x400000, block, Access::ReadExecute)
            .unwrap();
        assert_eq!(settled.low_blocks[1].access, Access::ReadExecute);
        assert_eq!(settled.low_blocks[2].access, Access::General(false));
        let prot = |record: &ProcMemRecord, va: u64| {
            record
                .areas
                .iter()
                .find(|area| area.start <= va && va < area.end())
                .unwrap()
                .prot
        };
        assert_eq!(
            [0x200000, 0x400000, 0x600000].map(|va| prot(&settled, va)),
            [7, 5, 3]
        );
        // Neither the code that runs nor a settled block changes again.
        for (record, va) in [(&live, 0x200000), (&settled, 0x400000)] {
            assert_eq!(
                record
                    .prepare_settled_low_blocks(va, block, Access::ReadWrite)
                    .err(),
                Some(abi::errno::EACCES as Errno)
            );
        }
        // A range is settled whole or not at all.
        assert!(
            live.prepare_settled_low_blocks(0x400000, 3 * block, Access::Read)
                .is_err()
        );
        for (prot, access) in [
            (1, Some(Access::Read)),
            (3, Some(Access::ReadWrite)),
            (5, Some(Access::ReadExecute)),
            (7, None),
            (0, None),
        ] {
            assert_eq!(Access::settled(prot), access);
        }
    }

    #[test]
    fn initial_image_code_and_stack_survive_unrelated_external_unmap() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<73>::new(AllocatorDomainV1::UserBlock2M);
        let code = ledger
            .issue_fresh(
                0x60000000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let stack = ledger
            .issue_fresh(
                0x60200000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let live = record(0)
            .prepare_initial_image_low_block(0x200000, code, LowBlockAccessV1::General(true))
            .unwrap()
            .prepare_initial_image_low_block(0x400000, stack, LowBlockAccessV1::General(false))
            .unwrap();
        let mut live = live;
        live.reserve_page_backings(1).unwrap();
        let mut external = receipt(0x33f001000, 0x64000000);
        external.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        live.page_backings.push(external);
        let ranges = live.unmap_ranges(external.va, PAGE_SIZE as usize).unwrap();
        assert_eq!(ranges, [(external.va, PAGE_SIZE as usize)]);
        let mut next = live.try_clone_for_mapping_transaction().unwrap();
        let (_, retired) =
            PreparedProcMemUnmapV1::prepare(&mut next, external.va, PAGE_SIZE as usize)
                .unwrap()
                .commit_with(|| Ok(()))
                .unwrap();
        assert!(
            retired.is_empty(),
            "unmapping CONFIG must not reclaim the initial image's code and stack"
        );
        assert!(next.low_blocks == live.low_blocks);
        assert_eq!(next.low_blocks[0].allocator_identity, code);
        assert_eq!(next.low_blocks[1].allocator_identity, stack);
        assert_eq!(next.areas[0].prot, 7);
        assert_eq!(next.areas[1].prot, 3);
        assert!(
            next.areas
                .iter()
                .all(|vma| vma.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned)
        );
        assert!(ledger.observe_live_exact(code).is_some());
        assert!(ledger.observe_live_exact(stack).is_some());
        assert_eq!(
            PreparedProcMemUnmapV1::prepare(
                &mut next,
                0x200000,
                (LOW_USER_BLOCK_SIZE / 2) as usize
            )
            .err(),
            Some(abi::errno::EINVAL as Errno)
        );
        assert_eq!(
            next.low_blocks.len(),
            2,
            "partial unmap keeps exact block ownership"
        );
        let (_, retired) =
            PreparedProcMemUnmapV1::prepare(&mut next, 0x200000, LOW_USER_BLOCK_SIZE as usize)
                .unwrap()
                .commit_with(|| Ok(()))
                .unwrap();
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].allocator_identity, code);
        assert_eq!(next.low_blocks[0].allocator_identity, stack);
        assert_eq!(
            live.low_blocks.len(),
            2,
            "unpublished preparation preserves live ownership"
        );
    }

    #[test]
    fn initial_image_low_block_rejects_wrong_extent_and_overlap_without_live_mutation() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut blocks = AllocationProvenanceLedgerV1::<74>::new(AllocatorDomainV1::UserBlock2M);
        let block = blocks
            .issue_fresh(
                0x60000000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let wrong_class = blocks
            .issue_fresh(
                0x60200000,
                AllocationClassV1::BootInfoBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let mut pages = AllocationProvenanceLedgerV1::<75>::new(AllocatorDomainV1::UserPage4K);
        let page = pages
            .issue_fresh(
                0x64000000,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let live = record(0);
        for (va, identity) in [
            (0x200001, block),
            (LOW_USER_LIMIT, block),
            (0x200000, page),
            (0x200000, wrong_class),
        ] {
            assert!(
                live.prepare_initial_image_low_block(va, identity, LowBlockAccessV1::General(true))
                    .is_err()
            );
            assert!(live.areas.is_empty() && live.low_blocks.is_empty());
        }
        let live = live
            .prepare_initial_image_low_block(0x200000, block, LowBlockAccessV1::General(true))
            .unwrap();
        assert!(
            live.prepare_initial_image_low_block(0x200000, block, LowBlockAccessV1::General(true))
                .is_err()
        );
        assert!(
            live.prepare_initial_image_low_block(0x400000, block, LowBlockAccessV1::General(false))
                .is_err()
        );
        assert_eq!(live.areas.len(), 1);
        assert_eq!(live.low_blocks.len(), 1);
        assert!(blocks.observe_live_exact(block).is_some());
    }

    #[test]
    fn initial_image_unmap_plan_separates_block_receipts_from_four_k_leaves() {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<76>::new(AllocatorDomainV1::UserBlock2M);
        let code = ledger
            .issue_fresh(
                0x60000000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let stack = ledger
            .issue_fresh(
                0x60200000,
                AllocationClassV1::LowUserBlock,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        let mut live = record(1)
            .prepare_initial_image_low_block(0x200000, code, LowBlockAccessV1::General(true))
            .unwrap()
            .prepare_initial_image_low_block(0x400000, stack, LowBlockAccessV1::General(false))
            .unwrap();
        assert!(
            live.unmap_ranges(0x200000, LOW_USER_BLOCK_SIZE as usize)
                .unwrap()
                .is_empty(),
            "L2 block must not be preflighted as a 4K TABLE leaf"
        );
        assert!(
            live.unmap_ranges(0x200000, PAGE_SIZE as usize).is_err(),
            "unsupported partial block must be refused before metadata changes"
        );
        assert_eq!(live.areas.len(), 3);
        assert_eq!(live.low_blocks.len(), 2);
        live.reserve_page_backings(1).unwrap();
        let mut page = receipt(0x33f001000, 0x64000000);
        page.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        live.page_backings.push(page);
        // Input receipt order is not an interval-ordering contract.
        live.low_blocks.reverse();
        let len = (page.va + PAGE_SIZE - 0x100000) as usize;
        assert_eq!(
            live.unmap_ranges(0x100000, len).unwrap(),
            [
                (0x100000, PAGE_SIZE as usize),
                (page.va, PAGE_SIZE as usize)
            ]
        );
        let mut next = live.try_clone_for_mapping_transaction().unwrap();
        let (_, retired) = PreparedProcMemUnmapV1::prepare(&mut next, 0x100000, len)
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
        assert_eq!(retired.len(), 2);
        assert_eq!(retired[0].allocator_identity, stack);
        assert_eq!(retired[1].allocator_identity, code);
        assert_eq!(live.low_blocks.len(), 2);
    }

    fn endpoint_unproject_fixture(
        pages: usize,
        unrelated: usize,
    ) -> (
        ProcMemRecord,
        crate::memory::endpoint_mmio_core::EndpointMmioIdentityV1,
    ) {
        let identity = crate::memory::endpoint_mmio_core::EndpointMmioIdentityV1 {
            generation: 1,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 2,
            target: crate::memory::endpoint_mmio_core::EndpointMmioTargetV1 {
                pid: 2,
                root: 0x400000,
                address_revision: 3,
                address_space_incarnation: 4,
            },
            virtual_start: 0x334000000,
            physical_start: 0x10008000,
            byte_len: pages as u64 * PAGE_SIZE,
            permissions: 1,
        };
        let mut live = record(0);
        live.reserve_page_backings(pages + unrelated + 1).unwrap();
        if unrelated != 0 {
            live.areas
                .push(area(0x100000, unrelated * PAGE_SIZE as usize, 3));
            live.file_maps.push(FileLazyMap {
                start: 0x100000,
                len: unrelated * PAGE_SIZE as usize,
                maximum_prot: None,
                snapshot: None,
                file_addr: 0x70000000,
                file_len: unrelated * PAGE_SIZE as usize,
                file_off: 0,
                valid_len: unrelated * PAGE_SIZE as usize,
            });
        }
        live.areas.push(Vma {
            start: identity.virtual_start,
            len: identity.byte_len as usize,
            prot: identity.permissions,
            flags: 0,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
        });
        for ordinal in 0..pages.max(unrelated) {
            if ordinal < unrelated {
                live.page_backings.push(receipt(
                    0x100000 + ordinal as u64 * PAGE_SIZE,
                    0x40000000 + ordinal as u64 * PAGE_SIZE,
                ));
            }
            if ordinal < pages {
                let leaf = identity.leaf(ordinal).unwrap();
                live.page_backings.push(PageBackingReceipt {
                    va: leaf.virtual_page(),
                    physical: leaf.physical_page(),
                    backing_ownership: MappingBackingOwnership::ExternalBorrowed,
                    resource: None,
                    allocator_identity: None,
                    provenance: PageBackingProvenanceV1::EndpointBar(leaf),
                    permission_ceiling: identity.permissions,
                });
            }
        }
        // A distinct borrowed mapping aliases the first PA outside the request.
        // Its receipt/index ownership must survive the projection's removal.
        live.page_backings.push(PageBackingReceipt {
            va: identity.virtual_start + identity.byte_len + PAGE_SIZE,
            physical: identity.physical_start,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: None,
            allocator_identity: None,
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 1,
        });
        (live, identity)
    }

    #[test]
    fn endpoint_unproject_large_unrelated_inventory_requires_only_bounded_range_storage() {
        let (mut live, identity) = endpoint_unproject_fixture(16, 4096);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let mut requests = Vec::new();
        let prepared = PreparedProcMemUnmapV1::prepare_with_reservation(
            &mut live,
            identity.virtual_start,
            identity.byte_len as usize,
            |bytes| {
                requests.push(bytes);
                if bytes > 512 { Err(ENOMEM) } else { Ok(()) }
            },
        )
        .unwrap();
        assert!(prepared.view() == &before);
        assert_eq!(inventory_storage(prepared.view()), storage);
        assert_eq!(
            prepared.ranges(),
            [(identity.virtual_start, identity.byte_len as usize)]
        );
        assert!(prepared.low_blocks().is_empty());
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0], 17 * core::mem::size_of::<(u64, usize)>());
        assert!(requests[1..].iter().all(|bytes| *bytes == 0));
        let (_, retired) = prepared.commit_with(|| Ok(())).unwrap();
        assert!(retired.is_empty());
        assert_eq!(live.page_backings.len(), 4097);
        assert_eq!(inventory_storage(&live), storage);
        assert_eq!(
            live.page_backings.by_pa.get(identity.physical_start),
            Some(1)
        );
        for page in live.page_backings.iter() {
            assert_eq!(live.page_backing(page.va), Some(*page));
        }
        // This caps the real core's allocation requests. It does not reproduce
        // R134's physical allocator state or identify which clone Vec failed.
    }

    #[test]
    fn munmap_plan_deduplicates_vma_and_external_pages_and_respects_partial_range() {
        let mut live = record(0);
        live.areas
            .push(area(0x330010000, (3 * PAGE_SIZE) as usize, 3));
        for ordinal in 0..5 {
            let mut page = receipt(
                0x330010000 + ordinal * PAGE_SIZE,
                0x40000000 + ordinal * PAGE_SIZE,
            );
            page.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
            live.page_backings.push(page);
        }
        let ranges = live
            .unmap_ranges(0x330011000, (3 * PAGE_SIZE) as usize)
            .unwrap();
        assert_eq!(ranges, [(0x330011000, (3 * PAGE_SIZE) as usize)]);
        let mut next = live.try_clone_for_mapping_transaction().unwrap();
        next.remove_overlaps(0x330011000, (3 * PAGE_SIZE) as usize)
            .unwrap();
        assert_eq!(next.page_backings.len(), 2);
        assert_eq!(next.areas.len(), 1);
        assert_eq!(next.areas[0].len, PAGE_SIZE as usize);
        assert_eq!(live.page_backings.len(), 5);
        assert!(live.unmap_ranges(u64::MAX - 4095, 4096).is_err());
        let mut malformed = record(0);
        let mut page = receipt(0x330010001, 0x40000000);
        page.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        malformed.page_backings.push(page);
        assert!(malformed.unmap_ranges(0x330010000, 4096).is_err());
    }

    fn stage(
        prepared: &mut PreparedProcMemRecord<'_>,
        area: Vma,
        receipt: PageBackingReceipt,
    ) -> Result<(), Errno> {
        if let Some(next) = prepared.full_record_mut() {
            next.register_range_with_ownership(
                area.start,
                area.len,
                area.prot,
                area.flags,
                area.backing_ownership,
            )?;
            if next.record_exact_page_backing(receipt)?.is_some() {
                return Err(EBUSY);
            }
        }
        Ok(())
    }

    #[test]
    fn reserved_heap_prefix_matches_snapshot_without_copying_or_exposing_an_uncommitted_page() {
        let mut live = record(32);
        let start = 0x200000;
        let guard = Vma {
            flags: MAP_PRIVATE | MAP_ANONYMOUS,
            zero_fill_on_discard: true,
            ..area(start, 3 * PAGE_SIZE as usize, 0)
        };
        live.areas.push(guard);
        let mut expected = live.try_clone_for_mapping_transaction().unwrap();
        for page in 0..3 {
            let va = start + page * PAGE_SIZE;
            let a = area(va, PAGE_SIZE as usize, 3);
            let r = receipt(va, 0x60000000 + page * PAGE_SIZE);
            let before = live.try_clone_for_mapping_transaction().unwrap();
            {
                let mut abandoned =
                    PreparedProcMemRecord::prepare(&mut live, 1, Some((a, r))).unwrap();
                assert!(abandoned.full_record_mut().is_none());
            }
            assert!(live == before);
            expected
                .register_range_with_ownership(a.start, a.len, a.prot, a.flags, a.backing_ownership)
                .unwrap();
            expected.reserve_page_backings(1).unwrap();
            expected.record_exact_page_backing(r).unwrap();
            let prepared = PreparedProcMemRecord::prepare(&mut live, 1, Some((a, r))).unwrap();
            prepared.commit();
            assert!(live == expected);
        }
    }

    #[test]
    fn fresh_page_metadata_bridge_matches_snapshot_and_explicit_result() {
        let mut live = record(0);
        live.areas = vec![area(0x1000, 4096, 3), area(0x3000, 4096, 3)];
        let mut expected = live.try_clone_for_mapping_transaction().unwrap();
        let a = area(0x2000, 4096, 3);
        let r = receipt(0x2000, 0x50000000);
        expected
            .register_range_with_ownership(a.start, a.len, a.prot, a.flags, a.backing_ownership)
            .unwrap();
        expected.reserve_page_backings(1).unwrap();
        expected.record_exact_page_backing(r).unwrap();
        let mut prepared = PreparedProcMemRecord::prepare(&mut live, 1, Some((a, r))).unwrap();
        stage(&mut prepared, a, r).unwrap();
        prepared.commit();
        assert!(live == expected);
        assert!(live.areas == vec![area(0x1000, 3 * 4096, 3)]);
        assert!(live.page_backings.iter().eq([&r]));
    }

    #[test]
    fn fresh_page_metadata_matches_full_snapshot_across_neighbor_attributes() {
        for left_prot in [1, 3] {
            for right_prot in [1, 3] {
                for right_flags in [0x32, 0x22] {
                    for ownership in [
                        MappingBackingOwnership::UserPagePoolOwned,
                        MappingBackingOwnership::ExternalBorrowed,
                    ] {
                        let mut live = record(0);
                        let mut right = area(0x3000, 4096, right_prot);
                        right.flags = right_flags;
                        right.backing_ownership = ownership;
                        live.areas = vec![area(0x1000, 4096, left_prot), right];
                        let a = area(0x2000, 4096, 3);
                        let r = receipt(a.start, 0x50000000);
                        let mut expected = live.try_clone_for_mapping_transaction().unwrap();
                        expected
                            .register_range_with_ownership(
                                a.start,
                                a.len,
                                a.prot,
                                a.flags,
                                a.backing_ownership,
                            )
                            .unwrap();
                        expected.reserve_page_backings(1).unwrap();
                        expected.record_exact_page_backing(r).unwrap();
                        let mut prepared =
                            PreparedProcMemRecord::prepare(&mut live, 1, Some((a, r))).unwrap();
                        assert!(prepared.full_record_mut().is_none());
                        stage(&mut prepared, a, r).unwrap();
                        prepared.commit();
                        assert!(
                            live == expected,
                            "every VMA attribute and both neighbors must match the existing operation"
                        );
                        assert!(live.page_backings.iter().eq([&r]));
                    }
                }
            }
        }
    }

    #[test]
    fn file_overlap_uses_snapshot_and_preserves_exact_file_fragments() {
        let mut live = record(0);
        live.file_maps = vec![FileLazyMap {
            start: 0x1000,
            len: 0x4000,
            maximum_prot: None,
            snapshot: None,
            file_addr: 0x900000,
            file_len: 0x4000,
            file_off: 0,
            valid_len: 0x4000,
        }];
        let a = area(0x2000, 4096, 3);
        let r = receipt(a.start, 0x50000000);
        let mut prepared = PreparedProcMemRecord::prepare(&mut live, 1, Some((a, r))).unwrap();
        assert!(prepared.full_record_mut().is_some());
        stage(&mut prepared, a, r).unwrap();
        prepared.commit();
        assert!(
            live.file_maps
                == vec![
                    FileLazyMap {
                        start: 0x1000,
                        len: 0x1000,
                        maximum_prot: None,
                        snapshot: None,
                        file_addr: 0x900000,
                        file_len: 0x4000,
                        file_off: 0,
                        valid_len: 0x1000
                    },
                    FileLazyMap {
                        start: 0x3000,
                        len: 0x2000,
                        maximum_prot: None,
                        snapshot: None,
                        file_addr: 0x900000,
                        file_len: 0x4000,
                        file_off: 0x2000,
                        valid_len: 0x2000
                    },
                ]
        );
        assert!(live.page_backings.iter().eq([&r]));
    }

    #[test]
    fn ambiguous_or_duplicate_metadata_cannot_select_fresh_page_preparation() {
        let a = area(0x2000, 4096, 3);
        let r = receipt(a.start, 0x50000000);
        for case in 0..12 {
            let mut live = record(0);
            let mut next_area = a;
            let mut next_receipt = r;
            match case {
                0 => live.areas.push(area(a.start, 4096, 1)),
                1 => live.page_backings.push(receipt(a.start, 0x60000000)),
                2 => live.page_backings.push(receipt(0x8000, r.physical)),
                3 => next_area.start += 1,
                4 => next_area.len = 8192,
                5 => {
                    next_area.start = u64::MAX - 4095;
                    next_receipt.va = next_area.start;
                }
                6 => next_receipt.va += 4096,
                7 => next_receipt.physical = 0,
                8 => next_receipt.physical += 1,
                9 => next_receipt.backing_ownership = MappingBackingOwnership::ExternalBorrowed,
                10 => live.areas = vec![area(0x9000, 4096, 3), area(0x6000, 4096, 3)],
                11 => live.areas = vec![area(0x6000, 4096, 3), area(0x7000, 4096, 3)],
                _ => unreachable!(),
            }
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let mut prepared =
                PreparedProcMemRecord::prepare(&mut live, 1, Some((next_area, next_receipt)))
                    .unwrap();
            assert!(
                prepared.full_record_mut().is_some(),
                "case {case} must retain the full preparation and adapter validation"
            );
            drop(prepared);
            assert!(live == before);
        }
    }

    #[test]
    fn absent_capacity_and_snapshot_capacity_overflow_fail_before_publication() {
        let mut live = record(0);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let a = area(0x1000, 4096, 3);
        let r = receipt(a.start, 0x50000000);
        let error =
            PreparedProcMemRecord::prepare_with_reservation(&mut live, 1, Some((a, r)), |_, _| {
                Ok(())
            })
            .err();
        assert_eq!(error, Some(ENOMEM));
        assert!(live == before);
        assert_eq!(
            PreparedProcMemRecord::prepare(&mut live, usize::MAX, None).err(),
            Some(ENOMEM)
        );
        assert!(live == before);
    }

    fn range_edit_fixture(pages: usize) -> ProcMemRecord {
        let mut live = record(pages);
        live.file_maps.push(FileLazyMap {
            start: 0x100000,
            len: pages * PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: 0x70000000,
            file_len: pages * PAGE_SIZE as usize + 64,
            file_off: 64,
            valid_len: pages * PAGE_SIZE as usize - 128,
        });
        live
    }

    #[test]
    fn external_unmap_only_edits_selected_ranges_of_the_existing_inventory() {
        let mut live = range_edit_fixture(4096);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let page = 0x100000 + 2048 * PAGE_SIZE;
        let ranges = [(page, PAGE_SIZE), (page + 2 * PAGE_SIZE, 2 * PAGE_SIZE)];
        let mut expected = live.try_clone_for_mapping_transaction().unwrap();
        for (start, len) in ranges {
            expected.remove_overlaps(start, len as usize).unwrap();
        }
        assert_eq!(
            live.prepare_external_unmap(&[(page, 2 * PAGE_SIZE), (page + PAGE_SIZE, PAGE_SIZE)]),
            Err(abi::errno::EINVAL as Errno)
        );
        assert!(live == before);
        live.prepare_external_unmap(&ranges).unwrap();
        assert!(live == before);
        for (start, len) in ranges {
            live.commit_unmap_metadata_range(start, start + len);
        }
        assert_eq!(inventory_storage(&live), storage);
        assert!(live == expected);
    }

    #[test]
    fn range_unmap_prepare_drop_every_reservation_and_failed_apply_keep_logical_bytes() {
        for fail in 0..4 {
            let mut live = range_edit_fixture(16);
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let mut call = 0;
            let result =
                PreparedProcMemUnmapV1::prepare_with_reservation(&mut live, 0x102000, 4096, |_| {
                    let current = call;
                    call += 1;
                    if current == fail { Err(ENOMEM) } else { Ok(()) }
                });
            assert_eq!(result.err(), Some(ENOMEM));
            assert!(live == before);
        }
        let mut live = range_edit_fixture(16);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        drop(PreparedProcMemUnmapV1::prepare(&mut live, 0x102000, 4096).unwrap());
        assert!(live == before);
        let error = PreparedProcMemUnmapV1::prepare(&mut live, 0x102000, 4096)
            .unwrap()
            .commit_with(|| Err::<(), _>(EBUSY))
            .err();
        assert_eq!(error, Some(EBUSY));
        assert!(
            live == before,
            "failed real adapter callback cannot publish metadata"
        );
        PreparedProcMemUnmapV1::prepare(&mut live, 0x102000, 4096)
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
        assert_eq!(live.page_backings.len(), 15);
    }

    #[test]
    fn range_unmap_split_and_file_bytes_match_all_partial_and_hole_cases() {
        for offset in 0..12 {
            for pages in 1..12 {
                let mut live = range_edit_fixture(8);
                live.areas.push(area(0x200000, 4 * 4096, 5));
                live.file_maps.push(FileLazyMap {
                    start: 0x200000,
                    len: 4 * 4096,
                    maximum_prot: None,
                    snapshot: None,
                    file_addr: 0x71000000,
                    file_len: 6 * 4096,
                    file_off: 2 * 4096,
                    valid_len: 3 * 4096,
                });
                let start = 0xfe000 + offset * PAGE_SIZE;
                let len = pages * PAGE_SIZE as usize;
                let mut expected = live.try_clone_for_mapping_transaction().unwrap();
                expected.remove_overlaps(start, len).unwrap();
                PreparedProcMemUnmapV1::prepare(&mut live, start, len)
                    .unwrap()
                    .commit_with(|| Ok(()))
                    .unwrap();
                assert!(
                    live == expected,
                    "head/tail/whole/hole and unaffected file bytes must match"
                );
            }
        }
        let mut live = range_edit_fixture(8);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        assert_eq!(
            PreparedProcMemUnmapV1::prepare(&mut live, u64::MAX - 4095, 4096).err(),
            Some(abi::errno::EINVAL as Errno)
        );
        assert!(live == before);
    }

    #[test]
    fn address_and_range_lookup_match_byte_coverage_across_protections_and_holes() {
        let mut live = record(0);
        assert!(live.find_vma(0).is_none());
        assert!(live.range_is_mapped(u64::MAX, 0));
        assert!(!live.range_is_mapped(u64::MAX, 1));
        live.areas = vec![area(3, 5, 1), area(8, 2, 3), area(10, 7, 1), area(18, 4, 3)];
        for start in 0..24 {
            let expected = live
                .areas
                .iter()
                .find(|area| area.start <= start && start < area.end());
            assert!(live.find_vma(start).as_ref() == expected);
            for len in 0..25 {
                let covered = (start..start + len as u64).all(|byte| {
                    live.areas
                        .iter()
                        .any(|area| area.start <= byte && byte < area.end())
                });
                assert_eq!(live.range_is_mapped(start, len), covered);
            }
        }
        live.areas = vec![area(u64::MAX - 16, 32, 1)];
        assert!(live.find_vma(u64::MAX - 1).is_some());
        assert!(live.find_vma(u64::MAX).is_none());
        assert!(live.range_is_mapped(u64::MAX - 1, 8));
        assert!(!live.range_is_mapped(u64::MAX, 1));
    }

    #[test]
    fn vacant_ranges_touch_no_area() {
        let mut live = record(0);
        live.areas = vec![area(3, 5, 1), area(8, 2, 3), area(10, 7, 1), area(18, 4, 3)];
        for start in 0..24 {
            for len in 0..25 {
                let free = (start..start + len as u64).all(|byte| {
                    live.areas
                        .iter()
                        .all(|area| byte < area.start || area.end() <= byte)
                });
                assert_eq!(live.range_is_vacant(start, len), free);
            }
        }
        // glibc realloc grew a 0x21000 block by mremap. The next 0x20000
        // bytes held a gap and then a library's text: not wholly mapped, and
        // not free either. Growing in place there replaced the text.
        let block = MMAP_BASE;
        live.areas = vec![area(block, 0x21000, 3), area(block + 0x2f000, 0x20000, 5)];
        assert!(!live.range_is_mapped(block + 0x21000, 0x20000));
        assert!(!live.range_is_vacant(block + 0x21000, 0x20000));
        assert!(live.range_is_vacant(block + 0x21000, 0xe000));
        assert!(!live.range_is_vacant(block + 0x21000, 0xf000));
        // The tail is now allocated without replacing anything.
        assert_eq!(
            live.select_mmap_start(
                Some(block + 0x21000),
                0x20000,
                true,
                MMAP_BASE,
                MmapPlacement::NoReplace
            ),
            Err(abi::errno::EEXIST)
        );
        assert_eq!(
            live.select_mmap_start(
                Some(block + 0x21000),
                0xe000,
                true,
                MMAP_BASE,
                MmapPlacement::NoReplace
            ),
            Ok((block + 0x21000, false))
        );
        assert!(!live.range_is_vacant(u64::MAX - 1, 8));
    }

    #[test]
    fn free_vma_search_matches_page_occupancy_across_fragmented_ranges() {
        let mut live = record(0);
        let mut state = 0x94b3_120d_u32;
        for _ in 0..48 {
            let mut occupied = [false; 80];
            live.areas.clear();
            for (p, used) in occupied.iter_mut().enumerate() {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                *used = state >> 30 == 0;
                if *used {
                    live.areas
                        .push(area(p as u64 * PAGE_SIZE, PAGE_SIZE as usize, 3));
                }
            }
            for cursor in (0..=occupied.len()).step_by(3) {
                for pages in [1, 2, 4, 9, 17] {
                    let expected = (cursor..=occupied.len()).find(|&p| {
                        occupied
                            .get(p..p + pages)
                            .is_some_and(|s| !s.iter().any(|v| *v))
                    });
                    assert_eq!(
                        live.first_free_vma_range(
                            cursor as u64 * PAGE_SIZE,
                            pages as u64 * PAGE_SIZE,
                            occupied.len() as u64 * PAGE_SIZE,
                            PAGE_SIZE,
                        ),
                        expected.map(|p| p as u64 * PAGE_SIZE)
                    );
                }
            }
        }
        assert_eq!(
            live.first_free_vma_range(u64::MAX - 1, 2, u64::MAX, PAGE_SIZE),
            None
        );
    }

    #[test]
    fn mmap_hint_uses_free_pages_and_relocates_collisions_under_the_same_guard() {
        let mut live = record(0);
        let hint = MMAP_BASE + 0x10_0000;
        let bytes = 327_680;
        assert_eq!(
            live.select_mmap_start(
                Some(hint + 73),
                bytes,
                true,
                MMAP_BASE,
                MmapPlacement::Prefer
            ),
            Ok((hint, false))
        );
        live.commit_range_metadata(hint, bytes as usize, false, 3, 0x22, true)
            .unwrap();
        let before = live.try_clone_for_mapping_transaction().unwrap();
        for length in [327_680, 393_216] {
            let (alternate, automatic) = live
                .select_mmap_start(Some(hint), length, true, MMAP_BASE, MmapPlacement::Prefer)
                .unwrap();
            assert!(automatic);
            assert!(!ranges_overlap(
                hint,
                hint + bytes,
                alternate,
                alternate + length
            ));
            assert_eq!(
                live.select_mmap_start(
                    Some(hint),
                    length,
                    true,
                    MMAP_BASE,
                    MmapPlacement::NoReplace
                ),
                Err(abi::errno::EEXIST)
            );
            assert_eq!(
                live.select_mmap_start(Some(hint), length, true, MMAP_BASE, MmapPlacement::Require),
                Err(abi::errno::EINVAL)
            );
        }
        assert!(live == before);
    }

    #[test]
    fn mmap_hint_keeps_guards_and_exact_nonreplacement_semantics() {
        let live = record(0);
        for hint in [0, MMAP_PRIMARY_END, USER_LIMIT, u64::MAX] {
            assert_eq!(
                live.select_mmap_start(
                    Some(hint),
                    PAGE_SIZE,
                    true,
                    MMAP_BASE,
                    MmapPlacement::Prefer
                ),
                Ok((MMAP_BASE, true))
            );
            assert_eq!(
                live.select_mmap_start(
                    Some(hint),
                    PAGE_SIZE,
                    true,
                    MMAP_BASE,
                    MmapPlacement::NoReplace
                ),
                Err(abi::errno::EINVAL)
            );
        }
        assert_eq!(
            live.select_mmap_start(
                Some(MMAP_PRIVATE_START),
                PAGE_SIZE,
                true,
                MMAP_BASE,
                MmapPlacement::NoReplace
            ),
            Ok((MMAP_PRIVATE_START, false))
        );
        assert_eq!(
            live.select_mmap_start(
                Some(MMAP_PRIVATE_START),
                PAGE_SIZE,
                false,
                MMAP_BASE,
                MmapPlacement::Prefer
            ),
            Ok((MMAP_BASE, true))
        );
        assert_eq!(
            live.select_mmap_start(None, PAGE_SIZE, true, MMAP_BASE, MmapPlacement::NoReplace),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            live.select_mmap_start(
                Some(MMAP_PRIVATE_START + 1),
                PAGE_SIZE,
                true,
                MMAP_BASE,
                MmapPlacement::NoReplace
            ),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            live.select_mmap_start(
                Some(MMAP_BASE),
                USER_LIMIT,
                true,
                MMAP_BASE,
                MmapPlacement::Prefer
            ),
            Err(ENOMEM)
        );
    }

    #[test]
    fn unmap_reuses_only_released_address_ranges_after_successful_apply() {
        let mut live = record(0);
        let chunk = 2 * 1024 * 1024;
        let start = MMAP_PRIVATE_START;
        live.commit_range_metadata(start, chunk, true, 3, 0x22, true)
            .unwrap();
        let high = live.mmap_cursor;
        let tail = start + PAGE_SIZE;
        let bytes = chunk - PAGE_SIZE as usize;
        let failed = PreparedProcMemUnmapV1::prepare(&mut live, tail, bytes)
            .unwrap()
            .commit_with(|| Err::<(), _>(EBUSY));
        assert_eq!(failed.err(), Some(EBUSY));
        assert_eq!(live.mmap_cursor, high);
        PreparedProcMemUnmapV1::prepare(&mut live, MMAP_BASE, chunk)
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
        assert_eq!(live.mmap_cursor, high);
        PreparedProcMemUnmapV1::prepare(&mut live, tail, bytes)
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
        assert_eq!(live.mmap_cursor, tail);
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, bytes as u64, true, PAGE_SIZE),
            Some(tail)
        );
        assert!(live.find_vma(start).is_some());
        for _ in 0..4097 {
            let allocated = live
                .find_free_auto_range(MMAP_BASE, bytes as u64, true, PAGE_SIZE)
                .unwrap();
            assert_eq!(allocated, tail);
            live.commit_range_metadata(allocated, bytes, true, 3, 0x22, true)
                .unwrap();
            PreparedProcMemUnmapV1::prepare(&mut live, allocated, bytes)
                .unwrap()
                .commit_with(|| Ok(()))
                .unwrap();
        }
        assert!(live.find_vma(start).is_some());
    }

    #[test]
    fn private_arena_can_reserve_compiler_extent_past_the_previous_limit() {
        let mut live = record(0);
        let old_limit =
            MMAP_PRIVATE_START + 5 * abi::aarch64_private_memory::SLOT_BYTES - PAGE_SIZE;
        let extent = 58_785_792; // jemalloc's mmap for the 50,855,944-byte compiler allocation
        let primary = MMAP_PRIMARY_END - MMAP_BASE - 10_158_080;
        let private = old_limit - MMAP_PRIVATE_START - 35_389_440;
        live.commit_range_metadata(MMAP_BASE, primary as usize, true, 3, 0x22, true)
            .unwrap();
        live.commit_range_metadata(MMAP_PRIVATE_START, private as usize, true, 3, 0x22, true)
            .unwrap();
        let (start, auto) = live
            .select_mmap_start(None, extent, true, MMAP_BASE, MmapPlacement::Prefer)
            .unwrap();
        assert!(auto && start + extent > old_limit && start + extent <= USER_LIMIT);
        assert_eq!(live.page_backings.entries.len(), 0);
        assert_eq!(
            live.select_mmap_start(None, extent, false, MMAP_BASE, MmapPlacement::Prefer),
            Err(ENOMEM)
        );
    }

    #[test]
    fn private_compiler_mapping_spills_and_wraps_with_both_guards_intact() {
        let mut live = record(0);
        let request = 14_745_600;
        let primary_len = MMAP_PRIMARY_END - MMAP_BASE;
        live.commit_range_metadata(MMAP_BASE, primary_len as usize, true, 3, 0x22, false)
            .unwrap();
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, request, false, PAGE_SIZE),
            None
        );
        let start = live
            .find_free_auto_range(MMAP_BASE, request, true, PAGE_SIZE)
            .unwrap();
        assert_eq!(start, MMAP_PRIVATE_START);
        live.commit_range_metadata(start, request as usize, true, 3, 0x22, false)
            .unwrap();
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, request, true, PAGE_SIZE),
            Some(start + request)
        );
        live.mmap_cursor = USER_LIMIT;
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, request, true, PAGE_SIZE),
            Some(start + request)
        );
        // A compiler request that exhausted the old single private slot can
        // cross its former limit while keeping both external guards intact.
        let boundary = MMAP_PRIVATE_START + (1 << 30);
        let cross = boundary - PAGE_SIZE;
        let rounded = 50_855_944_u64.next_multiple_of(PAGE_SIZE);
        live.commit_range_metadata(
            start + request,
            (cross - start - request) as usize,
            true,
            3,
            0x22,
            false,
        )
        .unwrap();
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, rounded, true, PAGE_SIZE),
            Some(cross)
        );
        assert!(mmap_span_permitted(cross, rounded, true));
        assert!(!mmap_span_permitted(cross, rounded, false));
        // A reserved capability or IPC page cannot migrate into the private band.
        assert!(!mmap_span_permitted(start, request, false));
        assert!(mmap_span_permitted(start, request, true));
        for (begin, bytes) in [
            (MMAP_PRIMARY_END - PAGE_SIZE, 2 * PAGE_SIZE),
            (MMAP_PRIMARY_END, PAGE_SIZE),
            (USER_LIMIT, PAGE_SIZE),
            (u64::MAX - 1023, PAGE_SIZE),
            (start, 0),
        ] {
            assert!(!mmap_span_permitted(begin, bytes, true));
        }
        live.areas.remove(0);
        assert_eq!(
            live.find_free_auto_range(MMAP_BASE, PAGE_SIZE, false, PAGE_SIZE),
            Some(MMAP_BASE)
        );
    }

    fn fresh_file_mapping(start: u64) -> FileLazyMap {
        FileLazyMap {
            start,
            len: PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: 0x70000000,
            file_len: PAGE_SIZE as usize,
            file_off: 0,
            valid_len: PAGE_SIZE as usize,
        }
    }

    #[test]
    fn sparse_image_range_counts_in_full_and_inherits_only_metadata_for_holes() {
        let end = abi::linux_memory::BREAK_BASE_V1;
        let len = 640 * 1024 * 1024;
        let start = end - len;
        let mut parent = record(0);
        let cursor = parent.mmap_cursor;
        parent.install_zero_image_range(start, len).unwrap();
        assert_eq!(parent.mmap_cursor, cursor);
        assert!(parent.find_vma(end).is_none());
        assert!(parent.find_vma(start - 1).is_none());
        assert_eq!(parent.areas.len(), 1);
        assert_eq!(
            parent.install_zero_image_range(start, len + PAGE_SIZE),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(parent.install_zero_image_range(start, len), Err(EBUSY));
        let mut child = parent
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        for state in [&parent, &child] {
            assert_eq!(state.private_writable_bytes(), len);
            assert_eq!(state.check_private_growth(len, PAGE_SIZE, 0), Err(ENOMEM));
            assert_eq!(state.page_backings.len(), 0);
            assert!(state.file_maps.is_empty());
            assert!(state.validate_private_discard(start, end).is_ok());
            assert!(state.private_zero_fill_area(start, end).is_ok());
            assert!(
                state
                    .private_zero_fill_area(start, end + PAGE_SIZE)
                    .is_err()
            );
            let area = state.fault_area(start).unwrap();
            assert!(state.fault_area(end - 1) == Some(area));
            assert_eq!(area.prot, PROT_READ | PROT_WRITE);
            assert_eq!(
                area.flags,
                MAP_PRIVATE | MAP_ANONYMOUS | abi::linux_memory::MAP_FIXED
            );
            assert!(area.zero_fill_on_discard && !area.initial_exec_stack);
            assert!(parent.can_inherit_fork_holes(start, end, Some(area), &state.file_maps));
        }
        let middle = start + len / 2;
        child.remove_overlaps(middle, PAGE_SIZE as usize).unwrap();
        assert!(child.fault_area(middle).is_none());
        assert_eq!(child.private_writable_bytes(), len - PAGE_SIZE);
        assert!(parent.fault_area(middle).is_some());
        assert_eq!(parent.private_writable_bytes(), len);
    }

    #[test]
    fn image_zero_reservation_never_replaces_a_stack_page_file_or_backing() {
        static FILE: [u8; 4096] = [0x7e; 4096];
        let start = abi::image_replacement::OWN_MAP_FD_LAZY_START_V1;
        let middle = start + PAGE_SIZE;
        let len = 3 * PAGE_SIZE;
        let file = abi::rootfs::InitialImageFileRangeV1 {
            file_len: FILE.len() as u64,
            digest: [0; 32],
            file_offset: 0,
            target: middle,
            len: PAGE_SIZE,
            permissions: PROT_READ as u64,
        };
        let mut files = record(0);
        files.install_immutable_image_range(&file, &FILE).unwrap();
        assert_eq!(files.install_zero_image_range(start, len), Err(EBUSY));
        assert_eq!(files.file_maps.len(), 1);
        assert_eq!(files.find_vma(middle).unwrap().prot, PROT_READ);
        let mut stack = record(0);
        stack.areas.push(Vma {
            initial_exec_stack: true,
            ..area(middle, PAGE_SIZE as usize, PROT_READ | PROT_WRITE)
        });
        assert_eq!(stack.install_zero_image_range(start, len), Err(EBUSY));
        assert!(stack.find_vma(middle).unwrap().initial_exec_stack);
        let mut backed = record(0);
        backed.page_backings.push(receipt(middle, 0x40000000));
        assert_eq!(backed.install_zero_image_range(start, len), Err(EBUSY));
        assert!(backed.areas.is_empty());
        let mut zero = record(0);
        zero.install_zero_image_range(start, len).unwrap();
        assert_eq!(zero.install_immutable_image_range(&file, &FILE), Err(EBUSY));
        assert!(zero.file_maps.is_empty());
        assert_eq!(zero.private_writable_bytes(), len);
    }

    #[test]
    fn fork_can_keep_only_exact_low_immutable_file_holes_across_a_batch() {
        static FILE: [u8; 4 * 4096] = [0x42; 4 * 4096];
        let start = 0x400000;
        let end = start + 3 * PAGE_SIZE;
        let range = abi::rootfs::InitialImageFileRangeV1 {
            file_len: FILE.len() as u64,
            digest: [0; 32],
            file_offset: PAGE_SIZE,
            target: start,
            len: end - start,
            permissions: (PROT_READ | PROT_EXEC) as u64,
        };
        let mut parent = record(0);
        parent.install_immutable_image_range(&range, &FILE).unwrap();
        let child = parent
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        let area = child.find_vma(start).unwrap();
        let fill = file_fill_for_page_from_maps(&child.file_maps, start).unwrap();
        assert!(parent.can_inherit_low_archive_page(start, fill));
        assert!(!parent.can_inherit_low_archive_page(start + PAGE_SIZE, fill));
        assert!(parent.can_inherit_fork_holes(start, end, Some(area), &child.file_maps));
        assert!(!parent.can_inherit_fork_holes(
            start,
            end + PAGE_SIZE,
            Some(area),
            &child.file_maps
        ));
        assert!(!parent.can_inherit_fork_holes(start, end, Some(area), &[]));
        parent
            .remove_overlaps(start + PAGE_SIZE, PAGE_SIZE as usize)
            .unwrap();
        assert!(!parent.can_inherit_fork_holes(start, end, Some(area), &child.file_maps));
        assert!(child.low_immutable_image_page(area, start + PAGE_SIZE));
    }

    #[test]
    fn initial_image_file_range_is_atomic_and_protects_faults_across_fork_and_unmap() {
        let page = PAGE_SIZE as usize;
        static FILE: [u8; 4 * 4096] = [0xa5; 4 * 4096];
        let mut mem = record(0);
        let range = abi::rootfs::InitialImageFileRangeV1 {
            file_len: FILE.len() as u64,
            digest: [0; 32],
            file_offset: PAGE_SIZE,
            target: MMAP_BASE,
            len: 2 * PAGE_SIZE,
            permissions: (PROT_READ | PROT_EXEC) as u64,
        };
        mem.install_immutable_image_range(&range, &FILE).unwrap();
        assert_eq!(mem.page_backings.len(), 0);
        assert!(mem.install_immutable_image_range(&range, &FILE).is_err());
        assert_eq!(mem.areas.len(), 1);
        assert_eq!(mem.file_maps.len(), 1);
        let mut child = mem
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        for record in [&mem, &child] {
            let fill =
                file_fill_for_page_from_maps(&record.file_maps, MMAP_BASE + PAGE_SIZE).unwrap();
            assert_eq!((fill.src_off, fill.copy_len), (2 * page, page));
            assert_eq!(fill.src_ptr, FILE[2 * page..].as_ptr());
            assert_eq!(
                record.validate_page_permission_ceiling(MMAP_BASE, page, PROT_EXEC),
                Ok(())
            );
            assert_eq!(
                record.validate_page_permission_ceiling(MMAP_BASE, page, PROT_WRITE),
                Err(abi::errno::EACCES)
            );
        }
        child.remove_overlaps(MMAP_BASE, page).unwrap();
        assert!(file_mapping_at(&child.file_maps, MMAP_BASE).is_none());
        assert!(file_mapping_at(&mem.file_maps, MMAP_BASE).is_some());
        let readonly = abi::rootfs::InitialImageFileRangeV1 {
            target: MMAP_BASE + 4 * PAGE_SIZE,
            permissions: PROT_READ as u64,
            ..range
        };
        mem.install_immutable_image_range(&readonly, &FILE).unwrap();
        assert!(
            mem.validate_page_permission_ceiling(readonly.target, page, PROT_EXEC)
                .is_err()
        );
        for bad in [
            abi::rootfs::InitialImageFileRangeV1 {
                permissions: 7,
                ..range
            },
            abi::rootfs::InitialImageFileRangeV1 {
                file_offset: range.file_len,
                ..range
            },
            abi::rootfs::InitialImageFileRangeV1 {
                len: PAGE_SIZE - 1,
                ..range
            },
            abi::rootfs::InitialImageFileRangeV1 {
                file_len: range.file_len + 1,
                ..range
            },
        ] {
            assert!(mem.install_immutable_image_range(&bad, &FILE).is_err());
        }
        assert_eq!(mem.file_maps.len(), 2);
    }

    #[test]
    fn read_only_archive_matches_last_partial_page_and_checks_the_requested_access() {
        let page = PAGE_SIZE as usize;
        assert_eq!(
            validate_read_only_file_span(2 * page, PROT_READ, page + 3, 0),
            Ok(())
        );
        assert_eq!(
            validate_read_only_file_span(page, 0, page + 3, page),
            Ok(())
        );
        assert_eq!(
            validate_read_only_file_span(1, PROT_WRITE, page, 0),
            Err(abi::errno::EACCES)
        );
        assert_eq!(
            validate_read_only_file_span(1, PROT_EXEC, page, 0),
            Err(abi::errno::EACCES)
        );
        assert_eq!(
            validate_read_only_file_span(0, PROT_READ, page, 0),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            validate_read_only_file_span(1, PROT_READ, page, 1),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            validate_read_only_file_span(1, PROT_READ, page, page),
            Err(abi::errno::EOPNOTSUPP)
        );
    }

    #[test]
    fn current_user_regions_keep_protections_and_original_image_offsets() {
        let mut memory = record(0);
        let start = MMAP_BASE;
        let page = PAGE_SIZE;
        memory
            .areas
            .push(area(start, (page * 3) as usize, PROT_EXEC | PROT_READ));
        let mut file = fresh_file_mapping(start + page);
        file.file_off = 0x4000;
        memory.file_maps.push(file);
        let visible = memory.user_regions(|addr| addr >= start).unwrap();
        let spans: Vec<_> = visible
            .iter()
            .map(|r| (r.start, r.end, r.file_offset))
            .collect();
        assert_eq!(
            spans,
            [
                (start, start + page, 0),
                (start + page, start + 2 * page, 0x4000),
                (start + 2 * page, start + 3 * page, 0)
            ]
        );
        assert!(
            visible
                .iter()
                .all(|r| r.prot == PROT_READ | PROT_EXEC && r.flags == memory.areas[0].flags)
        );
        // The break is no region of the Kernel's (stage B3).
        let all = memory.user_regions(|_| true).unwrap();
        assert_eq!(all.len(), visible.len());
    }

    #[test]
    fn captured_mapping_survives_fork_split_and_parent_release() {
        use crate::memory::image_copy::{CapturedPages, MAX_IMAGE_COPY_BYTES, MappingSnapshot};
        let page = PAGE_SIZE as usize;
        let start = MMAP_BASE;
        let len = MAX_IMAGE_COPY_BYTES + 17;
        let capture = CapturedPages::capture(len, |offset, size| {
            Ok((offset..offset + size).map(|n| (n / page) as u8).collect())
        })
        .unwrap();
        let snapshot = MappingSnapshot::new(capture);
        let mut parent = record(0);
        parent
            .areas
            .push(area(start, len.next_multiple_of(page), PROT_READ));
        parent.file_maps.push(FileLazyMap {
            start,
            len: len.next_multiple_of(page),
            maximum_prot: None,
            snapshot: Some(snapshot.source().unwrap().clone()),
            file_addr: 0,
            file_len: len,
            file_off: 0,
            valid_len: len,
        });
        drop(snapshot);
        let fork = parent.try_snapshot_for_fork().unwrap();
        let mut child = fork.try_child_record().unwrap();
        drop(fork);
        parent
            .replace_file_range(start, start + len.next_multiple_of(page) as u64, None)
            .unwrap();
        assert!(parent.file_maps.is_empty());
        drop(parent);
        let original_head = file_fill_for_page_from_maps(&child.file_maps, start).unwrap();
        assert_eq!(unsafe { *original_head.src_ptr }, 0);
        child
            .replace_file_range(start + PAGE_SIZE, start + 3 * PAGE_SIZE, None)
            .unwrap();
        assert!(file_fill_for_page_from_maps(&child.file_maps, start + 2 * PAGE_SIZE).is_none());
        let tail =
            file_fill_for_page_from_maps(&child.file_maps, start + MAX_IMAGE_COPY_BYTES as u64)
                .unwrap();
        assert_eq!(tail.copy_len, 17);
        assert_eq!(
            unsafe { core::slice::from_raw_parts(tail.src_ptr, tail.copy_len) },
            &[16; 17]
        );
        let middle = file_fill_for_page_from_maps(&child.file_maps, start + 3 * PAGE_SIZE).unwrap();
        assert_eq!(unsafe { *middle.src_ptr }, 3);
        assert!(
            child.file_maps[1]
                .source_ptr(MAX_IMAGE_COPY_BYTES - 1, 2)
                .is_none()
        );
        assert!(child.file_maps[1].source_ptr(len, 1).is_none());
    }

    #[test]
    fn replacing_disjoint_file_ranges_preserves_only_the_two_outer_fragments() {
        let base = MMAP_BASE;
        let mut live = record(0);
        let mut expected = [None; 32];
        let mut random = 73u32;
        for step in 0..128usize {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let first = ((random >> 16) % 29) as usize;
            let count = ((random as usize % 9) + 1).min(expected.len() - first);
            let start = base + first as u64 * PAGE_SIZE;
            let length = count * PAGE_SIZE as usize;
            let mapping = (step % 3 != 0).then(|| FileLazyMap {
                start,
                len: length,
                maximum_prot: None,
                snapshot: None,
                file_addr: 0x100000 + step * PAGE_SIZE as usize,
                file_off: 17,
                file_len: length + 11,
                valid_len: length,
            });
            live.replace_file_range(start, start + length as u64, mapping.clone())
                .unwrap();
            for (n, slot) in expected[first..first + count].iter_mut().enumerate() {
                *slot = mapping.as_ref().map(|file| {
                    let src_off = file.file_off + n * PAGE_SIZE as usize;
                    FilePageFill {
                        src_ptr: (file.file_addr + src_off) as *const u8,
                        src_off,
                        copy_len: (PAGE_SIZE as usize).min(file.file_len - src_off),
                    }
                });
            }
            for (n, fill) in expected.iter().enumerate() {
                let va = base + n as u64 * PAGE_SIZE;
                assert_eq!(file_fill_for_page_from_maps(&live.file_maps, va), *fill);
            }
        }
    }

    #[test]
    fn absent_fork_file_page_requires_the_same_private_source_and_no_retained_backing() {
        static IMAGE: [u8; 4096 + 17] = [0x5a; 4096 + 17];
        let start = MMAP_BASE;
        let last = start + PAGE_SIZE;
        let mut parent = record(0);
        parent
            .commit_range_metadata(start, 2 * PAGE_SIZE as usize, true, 3, 0x22, false)
            .unwrap();
        let mapping = FileLazyMap {
            start,
            len: 2 * PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: IMAGE.as_ptr() as usize,
            file_len: IMAGE.len(),
            file_off: 0,
            valid_len: IMAGE.len(),
        };
        assert_eq!(parent.try_register_fresh_file_map(mapping), Ok(true));
        let child = parent
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        let first = file_fill_for_page_from_maps(&child.file_maps, start).unwrap();
        let tail = file_fill_for_page_from_maps(&child.file_maps, last).unwrap();
        assert_eq!(tail.copy_len, 17);
        assert!(parent.can_inherit_unfaulted_file_page(start, first));
        assert!(parent.can_inherit_unfaulted_file_page(last, tail));
        assert!(!parent.can_inherit_unfaulted_file_page(last, first));
        assert!(!parent.can_inherit_unfaulted_file_page(last + 1, tail));
        assert!(!parent.can_inherit_unfaulted_file_page(0, first));
        parent.reserve_page_backings(1).unwrap();
        parent.page_backings.push(receipt(last, 0x70400000));
        assert!(!parent.can_inherit_unfaulted_file_page(last, tail));
        assert!(parent.take_page_backing(last).is_some());
        parent.areas[0].flags = 0x21;
        assert!(!parent.can_inherit_unfaulted_file_page(last, tail));
        parent.areas[0].flags = 0x22;
        parent.areas[0].backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        assert!(!parent.can_inherit_unfaulted_file_page(last, tail));
        parent.areas[0].backing_ownership = MappingBackingOwnership::UserPagePoolOwned;
        parent.areas[0].prot = 1;
        assert!(!parent.can_inherit_unfaulted_file_page(last, tail));
        parent.areas[0].prot = 3;
        parent.file_maps[0].valid_len -= 1;
        assert!(!parent.can_inherit_unfaulted_file_page(last, tail));
        assert!(child.can_inherit_unfaulted_file_page(last, tail));
    }

    #[test]
    fn fresh_file_source_changes_only_the_file_list_and_refuses_any_resident_overlap() {
        let mut live = record(4096);
        let start = MMAP_BASE;
        live.commit_range_metadata(start, 4 * PAGE_SIZE as usize, true, 1, 0x22, false)
            .unwrap();
        live.reserve_page_backings(1).unwrap();
        let original = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let first = fresh_file_mapping(start);
        assert_eq!(live.try_register_fresh_file_map(first.clone()), Ok(true));
        assert_eq!(live.try_register_fresh_file_map(first.clone()), Ok(false));
        assert_eq!(
            live.try_register_fresh_file_map(fresh_file_mapping(0x100000)),
            Ok(false)
        );
        assert_eq!(
            live.try_register_fresh_file_map(fresh_file_mapping(start + 4 * PAGE_SIZE)),
            Ok(false)
        );
        assert_eq!(
            live.try_register_fresh_file_map(fresh_file_mapping(start + PAGE_SIZE)),
            Ok(true)
        );
        let existing = start + 2 * PAGE_SIZE;
        live.page_backings.push(receipt(existing, 0x70400000));
        assert_eq!(
            live.try_register_fresh_file_map(fresh_file_mapping(existing)),
            Ok(false)
        );
        assert!(live.take_page_backing(existing).is_some());
        assert!(live.file_maps == [first, fresh_file_mapping(start + PAGE_SIZE)]);
        assert!(
            live.areas == original.areas
                && live.page_backings == original.page_backings
                && live.low_blocks == original.low_blocks
        );
        assert_eq!(inventory_storage(&live), storage);
        assert_eq!(live.mmap_cursor, original.mmap_cursor);
    }

    #[test]
    fn unmap_selection_visits_external_pages_in_narrow_and_wide_ranges() {
        let mut live = record(0);
        let base = 0x300000;
        live.reserve_page_backings(128).unwrap();
        // Insert out of address order so the dense and indexed traversals
        // exercise different orders before the unmap planner coalesces them.
        for i in (0..128).rev() {
            let mut page = receipt(base + i * PAGE_SIZE, 0x60000000 + i * PAGE_SIZE);
            if i % 3 == 0 {
                page.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
            }
            live.page_backings.push(page);
        }
        for start in 0..130 {
            for count in [1, 2, 8, 17, 80] {
                let expected: Vec<_> = (start..(start + count).min(128))
                    .filter(|i| i % 3 == 0)
                    .map(|i| (base + i * PAGE_SIZE, PAGE_SIZE as usize))
                    .collect();
                let ranges = live
                    .unmap_ranges(
                        base + start * PAGE_SIZE,
                        count as usize * PAGE_SIZE as usize,
                    )
                    .unwrap();
                assert_eq!(ranges, expected);
            }
        }
        assert_eq!(
            live.unmap_ranges(base, PAGE_SIZE as usize - 1),
            Err(abi::errno::EINVAL)
        );
    }

    #[test]
    fn discard_requires_the_creating_source_across_the_whole_mapping() {
        let base = MMAP_BASE;
        let page = PAGE_SIZE as usize;
        let mut live = record(0);
        live.commit_range_metadata(base, 2 * page, false, 3, 0x22, true)
            .unwrap();
        live.commit_range_metadata(base + 2 * PAGE_SIZE, page, false, 3, 0x22, false)
            .unwrap();
        live.commit_range_metadata(base + 4 * PAGE_SIZE, page, false, 1, 0x22, true)
            .unwrap();
        assert_eq!(live.areas.len(), 3);
        assert_eq!(
            live.validate_private_discard(base, base + 2 * PAGE_SIZE),
            Ok(())
        );
        assert_eq!(
            live.validate_private_discard(base + PAGE_SIZE, base + 3 * PAGE_SIZE),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            live.validate_private_discard(base + 3 * PAGE_SIZE, base + 5 * PAGE_SIZE),
            Err(ENOMEM)
        );
        live.file_maps.push(FileLazyMap {
            start: base + PAGE_SIZE,
            len: page,
            maximum_prot: None,
            snapshot: None,
            file_addr: 0,
            file_len: page,
            file_off: 0,
            valid_len: page,
        });
        assert_eq!(
            live.validate_private_discard(base, base + 2 * PAGE_SIZE),
            Err(abi::errno::EINVAL)
        );
        assert_eq!(
            live.validate_private_discard(base, base + PAGE_SIZE),
            Ok(())
        );
        live.file_maps.clear();
        let mut protected = live.try_clone_for_mapping_transaction().unwrap();
        PreparedProcMemProtectionV1::prepare(&mut protected, base, page, 1)
            .unwrap()
            .commit_with(|| Ok(()))
            .unwrap();
        assert_eq!(protected.areas[0].prot, 1);
        assert_eq!(
            protected.validate_private_discard(base, base + 2 * PAGE_SIZE),
            Ok(())
        );
        let [left, right] =
            split_removed_area(live.areas[0], base + PAGE_SIZE, base + 2 * PAGE_SIZE);
        assert!(left.unwrap().zero_fill_on_discard && right.is_none());
        let snapshot = live.areas[1];
        assert!(!snapshot.zero_fill_on_discard && !live.areas[0].can_merge_with(&snapshot));
    }

    #[test]
    fn anonymous_vma_commit_preserves_neighbors_and_only_reserves_for_a_new_entry() {
        let base = 0x340000000;
        for left_prot in [1, 3] {
            for right_flags in [0x12, 0x22] {
                let mut live = record(0);
                live.areas.clear();
                live.commit_range_metadata(base, 4096, false, left_prot, 0x22, false)
                    .unwrap();
                live.commit_range_metadata(base + 8192, 4096, false, 3, right_flags, false)
                    .unwrap();
                let mut expected = live.areas.clone();
                expected.push(Vma {
                    flags: 0x22,
                    ..area(base + 4096, 4096, 3)
                });
                ProcMemRecord::coalesce_areas(&mut expected);
                let mut reservations = 0;
                live.commit_range_metadata_with_reservation(
                    base + 4096,
                    4096,
                    true,
                    3,
                    0x22,
                    false,
                    |_| {
                        reservations += 1;
                        Ok(())
                    },
                )
                .unwrap();
                assert!(live.areas == expected);
                assert_eq!(live.mmap_cursor, base + 8192);
                assert_eq!(
                    reservations,
                    usize::from(left_prot != 3 && right_flags != 0x22)
                );
                let before = live.try_clone_for_mapping_transaction().unwrap();
                assert_eq!(
                    live.commit_range_metadata(base + 4096, 4096, true, 3, 0x22, false),
                    Err(abi::errno::EINVAL as Errno)
                );
                assert!(live == before);
            }
        }
    }

    #[test]
    fn lazy_range_metadata_reserves_only_vma_and_never_copies_page_inventory() {
        let mut live = record(4096);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let storage = inventory_storage(&live);
        let start = 0x33f000000;
        assert_eq!(
            live.commit_range_metadata_with_reservation(
                start,
                4096,
                true,
                3,
                0x22,
                false,
                |_| Err(ENOMEM)
            ),
            Err(ENOMEM)
        );
        assert!(
            live == before,
            "reserve failure must not advance cursor or publish VMA"
        );
        let mut reserved = 0usize;
        live.commit_range_metadata_with_reservation(start, 4096, true, 3, 0x22, false, |bytes| {
            reserved += bytes;
            if bytes > 512 { Err(ENOMEM) } else { Ok(()) }
        })
        .unwrap();
        assert_eq!(live.mmap_cursor, start + 4096);
        assert_eq!(live.page_backings.len(), 4096);
        assert!(live.page_backings == before.page_backings);
        assert!(live.file_maps == before.file_maps && live.low_blocks == before.low_blocks);
        assert_eq!(inventory_storage(&live), storage);
        assert!(reserved <= 512);
    }

    fn shared_batch_receipt(va: u64, physical: u64) -> PageBackingReceipt {
        use crate::memory::allocator_provenance_core::{
            AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
        };
        let mut ledger = AllocationProvenanceLedgerV1::<93>::new(AllocatorDomainV1::UserPage4K);
        let identity = ledger
            .issue_fresh(
                physical,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        PageBackingReceipt {
            va,
            physical,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: None,
            allocator_identity: Some(identity),
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 7,
        }
    }

    #[test]
    fn shared_batch_all_reserve_failures_partial_stage_and_failed_apply_keep_logical_bytes() {
        let start = 0x33f000000;
        for fail in 0..4 {
            let mut live = record(MAPPING_DEPENDENCY_CHUNK_ENTRIES);
            live.page_backings = live.page_backings.try_clone().unwrap();
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let mut calls = 0;
            let result = PreparedProcMemSharedBackingsV1::prepare_with_reservation(
                &mut live,
                start,
                2,
                7,
                |buffer, bytes| {
                    assert_eq!(buffer, calls);
                    calls += 1;
                    assert!(bytes > 0, "each buffer really needs a fallible reservation");
                    if buffer == fail { Err(ENOMEM) } else { Ok(()) }
                },
            );
            assert_eq!(result.err(), Some(ENOMEM));
            assert!(live == before);
        }
        let mut live = record(64);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let first = shared_batch_receipt(start, 0x70000000);
        let second = shared_batch_receipt(start + PAGE_SIZE, 0x70001000);
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 2).unwrap();
        prepared.stage(first).unwrap();
        assert!(prepared.view() == &before);
        drop(prepared);
        assert!(live == before);
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 2).unwrap();
        prepared.stage(first).unwrap();
        assert_eq!(
            prepared
                .commit_with::<()>(|| panic!("partial batch cannot apply descriptors"))
                .err(),
            Some(abi::errno::EINVAL as Errno)
        );
        assert!(live == before);
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 2).unwrap();
        prepared.stage(first).unwrap();
        prepared.stage(second).unwrap();
        assert_eq!(
            prepared.commit_with(|| Err::<(), _>(EBUSY)).err(),
            Some(EBUSY)
        );
        assert!(
            live == before,
            "descriptor rollback must not expose any replacement receipt"
        );
    }

    #[test]
    fn shared_batch_commits_the_alias_ceiling_only_after_checking_allocator_provenance() {
        let start = 0x33f000000;
        let mut live = record(0);
        let receipt = shared_batch_receipt(start, 0x70000000);
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare_with_reservation(
            &mut live,
            start,
            1,
            5,
            |_, _| Ok(()),
        )
        .unwrap();
        let mut changed = receipt;
        changed.permission_ceiling = 5;
        assert_eq!(prepared.stage(changed), Err(abi::errno::EINVAL as Errno));
        prepared.stage(receipt).unwrap();
        prepared.commit_with(|| Ok(())).unwrap();
        assert_eq!(live.page_backing(start).unwrap().permission_ceiling, 5);
        assert_eq!(
            live.validate_page_permission_ceiling(start, PAGE_SIZE as usize, 2),
            Err(abi::errno::EPERM as Errno)
        );
    }

    #[test]
    fn shared_batch_duplicate_identity_and_foreign_provenance_are_rejected_before_apply() {
        let start = 0x100000;
        for case in 0..9 {
            let mut live = record(64);
            let before = live.try_clone_for_mapping_transaction().unwrap();
            let mut prepared =
                PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 2).unwrap();
            let first = shared_batch_receipt(start, 0x70000000);
            let mut bad = first;
            match case {
                0 => bad.va += 1,
                1 => bad.physical += 1,
                2 => bad.backing_ownership = MappingBackingOwnership::UserPagePoolOwned,
                3 => bad.resource = before.page_backing(start).unwrap().resource,
                4 => bad.allocator_identity = None,
                5 => bad.permission_ceiling = 3,
                6 => bad.physical += PAGE_SIZE,
                7 => {
                    prepared.stage(first).unwrap();
                    bad.va += PAGE_SIZE;
                }
                _ => bad.va += 2 * PAGE_SIZE,
            }
            assert_eq!(
                prepared.stage(bad),
                Err(abi::errno::EINVAL as Errno),
                "case {case}"
            );
            drop(prepared);
            assert!(live == before);
        }
        let mut live = record(64);
        let alias = shared_batch_receipt(0x33f000000, 0x70000000);
        live.page_backings.push(alias);
        live.page_backings
            .by_pa
            .set_existing(alias.physical, usize::MAX);
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 1).unwrap();
        assert_eq!(
            prepared.stage(PageBackingReceipt { va: start, ..alias }),
            Err(ENOMEM)
        );
        drop(prepared);
        assert!(live == before);
        assert_eq!(
            live.page_backings.by_pa.get(alias.physical),
            Some(usize::MAX),
            "alias overflow is rejected before descriptor application or count mutation"
        );
        let start = 0x0000_0003_3400_0000;
        let mut live = record(64);
        let mut old = receipt(start, 0x74000000);
        let identity = crate::memory::endpoint_mmio_core::EndpointMmioIdentityV1 {
            generation: 1,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 2,
            target: crate::memory::endpoint_mmio_core::EndpointMmioTargetV1 {
                pid: 2,
                root: 0x400000,
                address_revision: 3,
                address_space_incarnation: 4,
            },
            virtual_start: start,
            physical_start: old.physical,
            byte_len: PAGE_SIZE,
            permissions: 3,
        };
        old.provenance = PageBackingProvenanceV1::EndpointBar(identity.leaf(0).unwrap());
        live.page_backings.insert_reserved(old).unwrap();
        let before = live.try_clone_for_mapping_transaction().unwrap();
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare(&mut live, start, 1).unwrap();
        assert_eq!(
            prepared.stage(shared_batch_receipt(start, 0x70000000)),
            Err(abi::errno::EPERM as Errno)
        );
        drop(prepared);
        assert!(live == before);
        for (va, count) in [(start + 1, 1), (start, 0), (u64::MAX - 4095, 1)] {
            assert_eq!(
                PreparedProcMemSharedBackingsV1::prepare(&mut live, va, count).err(),
                Some(abi::errno::EINVAL as Errno)
            );
            assert!(live == before);
        }
    }

    #[test]
    fn actual_shared_replacement_uses_prepared_batch_and_tlbi_before_old_owned_return() {
        let source = include_str!("aarch64.rs");
        let replacement = source
            .split_once("pub fn replace_with_shared_user_page_pool_pages_exact(")
            .unwrap()
            .1
            .split_once("pub(crate) fn retire_shared_aliases<")
            .unwrap()
            .0;
        for forbidden in [
            "try_clone_for_mapping_transaction",
            "next_record",
            "*record =",
            "journal.push",
        ] {
            assert!(!replacement.contains(forbidden));
        }
        let order = [
            "ExactPageTableMutationAuthorityV1::capture_quiescent_deferred_with_failure",
            "PROC_MEM.lock()",
            "reject_endpoint_mmio_overlap",
            "PreparedProcMemSharedBackingsV1::prepare_with_reservation",
            "AddressSpaceMappingTransactionV1::prepare",
            "read_user_page_desc_4k_in_context",
            "page_backing_receipt_provenance_matches",
            "mutation.permits_physical_reclaim",
            "ProcMemRecord::capture_shared_allocator_page_backing",
            "prepared.stage(next)?",
            "transaction.stage_leaf",
            "prepared.commit_with",
            "transaction.apply_fresh_pages(prot)?",
            "transaction.finish_fresh_pages(completion)",
            "if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned",
            "free_proc_page_receipt_guarded(receipt, mutation)",
        ]
        .map(|text| replacement.find(text).unwrap());
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(replacement.contains("failure.site = Site::Apply"));
        let capture = source
            .split_once("fn capture_shared_allocator_page_backing(")
            .unwrap()
            .1
            .split_once("fn allocate_range(")
            .unwrap()
            .0;
        for required in [
            "observe_user_page_allocation",
            "witness.identity() != identity",
            "backing_resource_witness(physical).is_some()",
        ] {
            assert!(capture.contains(required));
        }
    }

    #[test]
    fn actual_mmap_and_unmap_use_range_preparation_and_keep_tlbi_before_typed_return() {
        let source = include_str!("aarch64.rs");
        let mmap = source
            .split_once("pub fn mmap_anonymous(")
            .unwrap()
            .1
            .split_once("pub fn register_file_lazy_mapping(")
            .unwrap()
            .0;
        let lazy = mmap
            .split_once("if !populate {")
            .unwrap()
            .1
            .split_once("let mut added = Vec::new();")
            .unwrap()
            .0;
        assert!(lazy.contains("record.commit_range(pid, &alloc, prot, flags)?"));
        assert!(!lazy.contains("*record = next_record"));
        assert!(
            mmap.find("record.allocate_range(").unwrap() < mmap.find("if !populate {").unwrap()
        );
        let unmap = source
            .split_once("pub fn munmap(")
            .unwrap()
            .1
            .split_once("pub fn mprotect(")
            .unwrap()
            .0;
        assert!(!unmap.contains("try_clone_for_mapping_transaction"));
        assert!(!unmap.contains("take_unreferenced_low_blocks"));
        assert!(unmap.contains("let high_capacity = if dense_resident"));
        assert!(unmap.contains("covers_resident_pages("));
        let lazy_file = source
            .split_once("pub fn register_file_lazy_mapping(")
            .unwrap()
            .1
            .split_once("fn preflight_unmap_ranges(")
            .unwrap()
            .0;
        assert!(lazy_file.contains("let capacity = preflight_unmap_ranges("));
        let preflight = source
            .split_once("fn preflight_unmap_ranges(")
            .unwrap()
            .1
            .split_once("fn preflight_low_user_blocks(")
            .unwrap()
            .0;
        let checked = source
            .split_once("fn checked_unmap_leaf(")
            .unwrap()
            .1
            .split_once("fn preflight_unmap_ranges(")
            .unwrap()
            .0;
        assert!(
            checked.find("permits_physical_reclaim").unwrap()
                < checked.find("Ok(Some((desc, receipt)))").unwrap()
        );
        assert!(checked.contains("(None, None) => Ok(None)"));
        assert!(checked.contains("_ => Err(EINVAL)"));
        assert!(
            preflight.find("checked_unmap_leaf").unwrap()
                < preflight.find("installed.checked_add(1)").unwrap()
        );
        assert!(preflight.contains("Ok(installed)"));
        let dense = source
            .split_once("fn stage_resident_data_unmap(")
            .unwrap()
            .1
            .split_once("fn apply_owned_data_run(")
            .unwrap()
            .0;
        let dense_order = [
            ".permits(self.authority.pid(), first, len as u64)",
            "for va in (first..end)",
            "checked_unmap_leaf(",
            "receipt.backing_ownership",
            ".try_push(",
            "returns.push(receipt)",
            "self.authority.revalidate()",
        ]
        .map(|token| dense.find(token).unwrap());
        assert!(dense_order.windows(2).all(|x| x[0] < x[1]));
        let positions = [
            "ExactPageTableMutationAuthorityV1::capture",
            "PROC_MEM.lock()",
            "reject_endpoint_mmio_overlap",
            "PreparedProcMemUnmapV1::prepare",
            "preflight_unmap_ranges",
            "transaction.stage_leaf",
            "let ((transaction, completion), low_blocks) = prepared.commit_with",
            "transaction.apply_owned_data_run(Retire)?",
            "transaction.apply()?",
            "transaction.finish_owned_data_run(Retire, completion)",
            "transaction.commit()",
            "dependencies.commit_after_tlbi_infallible()",
            "free_proc_page_receipt_guarded",
            "free_user_block_2m_exact_guarded",
        ]
        .map(|text| unmap.find(text).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(unmap.contains("MappingBackingOwnership::ExternalBorrowed =>"));
        assert!(
            unmap.contains(
                "if block.backing_ownership == MappingBackingOwnership::ExternalBorrowed"
            )
        );
    }

    struct LentPages(Option<PageBackingReceipt>);

    impl LazySharedPageSourceV1 for LentPages {
        fn page_at(
            &self,
            va: u64,
        ) -> Option<(
            crate::memory::allocator_provenance_core::AllocationIdentityV1,
            u32,
        )> {
            let receipt = self.0.filter(|page| page.va == va)?;
            Some((receipt.allocator_identity?, receipt.permission_ceiling))
        }
    }

    fn lazy_shared_fixture(first: u64, pages: usize, prot: u32) -> ProcMemRecord {
        let mut live = record(0);
        let mut borrowed = area(first, pages * PAGE_SIZE as usize, prot);
        borrowed.backing_ownership = MappingBackingOwnership::ExternalBorrowed;
        live.areas.push(borrowed);
        live
    }

    #[test]
    fn lazy_shared_range_never_admits_a_private_page() {
        let first = 0x3_3400_0000;
        let end = first + 16 * PAGE_SIZE;
        let mut live = lazy_shared_fixture(first, 16, 3);
        // The single-page private fault, the copy-out batch, the EL0 fault
        // window and a fresh file source all refuse the borrowed VMA.
        let mut private = receipt(first, 0x5000_0000);
        private.resource = None;
        let before = live.try_clone_for_mapping_transaction().unwrap();
        assert!(matches!(
            PreparedProcMemRecord::prepare_existing_backing(&mut live, private),
            Err(EBUSY)
        ));
        assert!(live.private_zero_fill_area(first, end).is_err());
        assert!(live.validate_private_discard(first, end).is_err());
        assert!(live.el0_fault_window_pages(first + 8 * PAGE_SIZE).is_none());
        let borrowed = live.areas[0];
        let mut batch = [private, receipt(first + PAGE_SIZE, 0x5000_1000)];
        live.reserve_page_backings(2).unwrap();
        assert!(
            live.validate_fresh_page_batch(
                Vma {
                    len: 2 * PAGE_SIZE as usize,
                    ..borrowed
                },
                &mut batch
            )
            .is_err()
        );
        assert_eq!(
            live.try_register_fresh_file_map(fresh_file_mapping(first)),
            Ok(false)
        );
        assert!(live.page_backings.is_empty());
        assert!(live.areas == before.areas && live.file_maps == before.file_maps);
        // The same holds with zero_fill_on_discard set by mistake.
        live.areas[0].zero_fill_on_discard = true;
        assert!(live.private_zero_fill_area(first, end).is_err());
    }

    #[test]
    fn lazy_shared_fault_borrows_only_untouched_pages_of_one_borrowed_vma() {
        let first = 0x3_3400_0000;
        let mut live = lazy_shared_fixture(first, 8, 3);
        let absent = |_| Ok(false);
        assert_eq!(live.lazy_shared_fault_span(first, 3, 1, absent), Ok(1));
        assert_eq!(live.lazy_shared_fault_span(first, 3, 4, absent), Ok(4));
        // The window stops at the VMA end, at a resident receipt and at an
        // installed leaf; an already resident first page admits nothing.
        assert_eq!(
            live.lazy_shared_fault_span(first + 6 * PAGE_SIZE, 3, 4, absent),
            Ok(2)
        );
        assert_eq!(
            live.lazy_shared_fault_span(first, 3, 4, |page| Ok(page == first + 2 * PAGE_SIZE)),
            Ok(2)
        );
        live.reserve_page_backings(1).unwrap();
        live.page_backings
            .push(shared_batch_receipt(first + PAGE_SIZE, 0x7000_0000));
        assert_eq!(live.lazy_shared_fault_span(first, 3, 4, absent), Ok(1));
        assert_eq!(
            live.lazy_shared_fault_span(first + PAGE_SIZE, 3, 4, absent),
            Err(EBUSY)
        );
        assert_eq!(
            live.lazy_shared_fault_span(first, 3, 4, |_| Err(EBUSY)),
            Err(EBUSY)
        );
        // Outside the range, with a changed protection, off a page boundary
        // or in a private VMA there is nothing to borrow.
        assert_eq!(
            live.lazy_shared_fault_span(first + 8 * PAGE_SIZE, 3, 1, absent),
            Err(EBUSY)
        );
        assert_eq!(live.lazy_shared_fault_span(first, 1, 1, absent), Err(EBUSY));
        assert_eq!(
            live.lazy_shared_fault_span(first + 1, 3, 1, absent),
            Err(EBUSY)
        );
        live.areas[0].backing_ownership = MappingBackingOwnership::UserPagePoolOwned;
        assert_eq!(live.lazy_shared_fault_span(first, 3, 1, absent), Err(EBUSY));
    }

    #[test]
    fn lazy_shared_fork_child_keeps_borrowed_vmas_and_resolves_through_its_own_source() {
        let first = 0x3_3400_0000;
        let mut parent = lazy_shared_fixture(first, 4, 3);
        let parent_source: alloc::sync::Arc<dyn LazySharedPageSourceV1> =
            alloc::sync::Arc::new(LentPages(None));
        parent.lazy_shared = LazySharedSourceSlotV1(Some(parent_source.clone()));
        parent.reserve_page_backings(1).unwrap();
        let resident = shared_batch_receipt(first, 0x7000_0000);
        parent.page_backings.push(resident);
        // A mapping transaction keeps the source; a fork child starts without
        // one and receives its own with the bindings.
        let copy = parent.try_clone_for_mapping_transaction().unwrap();
        assert!(copy == parent);
        let child = parent
            .try_snapshot_for_fork()
            .unwrap()
            .try_child_record()
            .unwrap();
        assert!(child.lazy_shared.0.is_none());
        assert!(child.page_backings.is_empty());
        assert!(child.areas == parent.areas);
        assert_eq!(
            child.lazy_shared_fault_span(first, 3, 1, |_| Ok(false)),
            Ok(1)
        );

        let child_source: alloc::sync::Arc<dyn LazySharedPageSourceV1> =
            alloc::sync::Arc::new(LentPages(Some(resident)));
        assert!(
            LazySharedSourceSlotV1(Some(child_source.clone()))
                != LazySharedSourceSlotV1(Some(parent_source))
        );
        let borrowed = MappingBackingOwnership::ExternalBorrowed;
        let eager = ForkSharedAllocatorBindingsV1::from_sorted(&[]).unwrap();
        // Without a child source every resident shared page needs a binding.
        assert!(!eager.leaves_to_child_fault(borrowed, resident));
        let lazy = ForkSharedAllocatorBindingsV1::from_sorted(&[])
            .unwrap()
            .with_lazy_source(child_source.clone());
        assert!(lazy.leaves_to_child_fault(borrowed, resident));
        let absent = ForkSharedAllocatorBindingsV1::from_sorted(&[])
            .unwrap()
            .with_lazy_source(alloc::sync::Arc::new(LentPages(None)));
        assert!(!absent.leaves_to_child_fault(borrowed, resident));
        let other = shared_batch_receipt(first, resident.physical + PAGE_SIZE);
        assert!(!lazy.leaves_to_child_fault(borrowed, other));
        let mut reduced = resident;
        reduced.permission_ceiling = 1;
        assert!(!lazy.leaves_to_child_fault(borrowed, reduced));
        // Private pages, resources, endpoint leaves, a private VMA and a
        // bound alias are never left to a later fault.
        assert!(!lazy.leaves_to_child_fault(MappingBackingOwnership::UserPagePoolOwned, resident));
        let mut owned = resident;
        owned.backing_ownership = MappingBackingOwnership::UserPagePoolOwned;
        assert!(!lazy.leaves_to_child_fault(borrowed, owned));
        let mut resource = resident;
        resource.resource = receipt(first, 0x7000_0000).resource;
        assert!(!lazy.leaves_to_child_fault(borrowed, resource));
        let bound = [ForkSharedAllocatorPageV1 {
            va: first,
            allocation: resident.allocator_identity.unwrap(),
            permissions: 3,
        }];
        let bound = ForkSharedAllocatorBindingsV1::from_sorted(&bound)
            .unwrap()
            .with_lazy_source(child_source);
        assert!(!bound.leaves_to_child_fault(borrowed, resident));
        assert_eq!(
            fork_resident_backing_ownership(borrowed, resident, 3, &bound),
            Ok(borrowed)
        );
    }
}

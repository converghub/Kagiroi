pub mod maptx;
pub mod reclaim;

use crate::sync::Mutex;
use alloc::vec::Vec;
use core::ptr;
use x86_64::{
    PhysAddr, VirtAddr,
    registers::control::Cr3,
    structures::paging::{
        FrameAllocator, Mapper, OffsetPageTable, Page, PageSize, PageTableFlags, PhysFrame,
        Size4KiB,
    },
};

use abi::errno::{EINVAL, ENOMEM, ENOSYS};

use crate::arch::x86_64::paging::{self, phys_to_virt};
use crate::cap::res_table::ResTable;
use crate::proc::{MAX_ENVS, pid_index};

const PAGE_SIZE: u64 = 4096;
const HEAP_BASE: u64 = 0x0000_4000_0000;
const MMAP_BASE: u64 = 0x0000_8000_0000;
const HEAP_GUARD: u64 = 0x0000_0010_0000; // 1 MiB guard between heap and mmap arena
const USER_LIMIT: u64 = 0x0000_FFFF_FFFF_F000;

const PROT_READ: u32 = 0x1;
const PROT_WRITE: u32 = 0x2;
const PROT_EXEC: u32 = 0x4;

const MAP_SHARED: u32 = 0x01;
const MAP_PRIVATE: u32 = 0x02;
const MAP_SHARED_VALIDATE: u32 = 0x03;
const MAP_TYPE_MASK: u32 = 0x0f;
const MAP_FIXED: u32 = 0x10;
const MAP_ANONYMOUS: u32 = 0x20;

type Errno = isize;

fn boot_pfn_inventory_limit<const N: usize>() -> usize {
    let extra_headroom = if N >= 4096 { 512 } else { 0 };
    N.saturating_sub((N / 4).saturating_add(extra_headroom))
}

/// Transfer each published RAM frame out of the ordinary allocator first.
/// Otherwise the same physical page can be issued both as boot inventory and
/// as a privately constructed image or endpoint.
pub fn reserve_boot_pfns<const N: usize>(
    table: &ResTable<N>,
    allocator: &mut paging::SimpleFrameAllocator<'_>,
) -> usize {
    let limit = boot_pfn_inventory_limit::<N>().min((allocator.free_frames() / 2) as usize);
    let mut published = 0;
    for _ in 0..limit {
        let Some(frame) = allocator.allocate_frame() else {
            break;
        };
        let Some(res) = super::checked_pfn_res_v2(frame.start_address().as_u64() / PAGE_SIZE)
        else {
            break;
        };
        if table.register_unowned_hardware_identity(res).is_err() {
            break;
        }
        published += 1;
    }
    published
}

/// Register framebuffer physical frames into the resource table as unowned resources.
pub fn register_fb_pfns_raw<const N: usize>(
    table: &ResTable<N>,
    phys_start: u64,
    len: usize,
) -> usize {
    let Some(range) = super::checked_physical_pfn_range_v2(phys_start, len) else {
        return 0;
    };
    let mut count = 0usize;
    for offset in 0..range.page_count() {
        let Some(pfn) = range.pfn_at(offset) else {
            return count;
        };
        let Some(res) = super::checked_pfn_res_v2(pfn) else {
            return count;
        };
        if table.register_unowned_hardware_identity(res).is_err() {
            return count;
        }
        count += 1;
    }
    count
}

/// Register an IRQ line as an unowned resource in the table.
pub fn register_irq_line_raw<const N: usize>(table: &ResTable<N>, irq: u8) -> bool {
    let res = crate::irq_line!(irq);
    table.register_unowned_hardware_identity(res).is_ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VmaFrameOwnershipV1 {
    ProcMemOwned,
    ExternalResOwned,
}

#[derive(Clone)]
struct Vma {
    start: u64,
    len: usize,
    _prot: u32,
    _flags: u32,
    frame_ownership: VmaFrameOwnershipV1,
}

struct ProcMemRecord {
    heap_base: u64,
    heap_brk: u64,
    heap_pages: usize,
    mmap_cursor: u64,
    areas: Vec<Vma>,
}

struct RangeAlloc {
    start: u64,
    len: usize,
    auto: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcMemGenerationIdentityV1 {
    full_pid: u32,
    registration_root: u64,
    publication_epoch: u64,
}

impl ProcMemGenerationIdentityV1 {
    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }

    pub(crate) const fn registration_root(self) -> u64 {
        self.registration_root
    }
}

struct PublishedProcMemRecordV1 {
    identity: ProcMemGenerationIdentityV1,
    record: ProcMemRecord,
}

struct ProcMemSlotV1 {
    published: Option<PublishedProcMemRecordV1>,
    reservation: Option<ProcMemGenerationIdentityV1>,
    next_publication_epoch: u64,
}

impl ProcMemSlotV1 {
    const fn vacant() -> Self {
        Self {
            published: None,
            reservation: None,
            next_publication_epoch: 1,
        }
    }
}

struct ProcMemTable {
    slots: Vec<ProcMemSlotV1>,
}

impl ProcMemTable {
    const fn empty() -> Self {
        Self { slots: Vec::new() }
    }

    fn init(&mut self) {
        if self.slots.is_empty() {
            self.slots = core::iter::repeat_with(ProcMemSlotV1::vacant)
                .take(MAX_ENVS)
                .collect();
        }
    }

    fn reserve_unpublished_generation(
        &mut self,
        full_pid: u32,
        registration_root: u64,
    ) -> Option<ProcMemGenerationIdentityV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || registration_root & (PAGE_SIZE - 1) != 0
        {
            return None;
        }
        self.init();
        let slot = self.slots.get_mut(pid_index(full_pid))?;
        if slot.published.is_some() || slot.reservation.is_some() {
            return None;
        }
        let publication_epoch = slot.next_publication_epoch;
        if publication_epoch == 0 || publication_epoch.checked_add(1).is_none() {
            return None;
        }
        let identity = ProcMemGenerationIdentityV1 {
            full_pid,
            registration_root,
            publication_epoch,
        };
        slot.reservation = Some(identity);
        Some(identity)
    }

    fn rollback_unpublished_generation(&mut self, identity: ProcMemGenerationIdentityV1) -> bool {
        self.init();
        let Some(slot) = self.slots.get_mut(pid_index(identity.full_pid)) else {
            return false;
        };
        if slot.published.is_some()
            || slot.reservation != Some(identity)
            || slot.next_publication_epoch != identity.publication_epoch
        {
            return false;
        }
        slot.reservation = None;
        true
    }

    fn commit_unpublished_generation(
        &mut self,
        identity: ProcMemGenerationIdentityV1,
        record: ProcMemRecord,
    ) -> Result<(), ProcMemRecord> {
        self.init();
        let Some(slot) = self.slots.get_mut(pid_index(identity.full_pid)) else {
            return Err(record);
        };
        let Some(next_epoch) = identity.publication_epoch.checked_add(1) else {
            return Err(record);
        };
        if slot.published.is_some()
            || slot.reservation != Some(identity)
            || slot.next_publication_epoch != identity.publication_epoch
        {
            return Err(record);
        }
        slot.published = Some(PublishedProcMemRecordV1 { identity, record });
        slot.reservation = None;
        slot.next_publication_epoch = next_epoch;
        Ok(())
    }

    fn record_exact_mut(&mut self, full_pid: u32) -> Option<&mut ProcMemRecord> {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
            return None;
        }
        self.init();
        let published = self
            .slots
            .get_mut(pid_index(full_pid))?
            .published
            .as_mut()?;
        (published.identity.full_pid == full_pid
            && crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                full_pid,
                published.identity.registration_root,
            ))
        .then_some(&mut published.record)
    }

    fn published_heap_identity_is_exact(&mut self, full_pid: u32) -> bool {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
            return false;
        }
        self.init();
        self.slots
            .get(pid_index(full_pid))
            .and_then(|slot| slot.published.as_ref())
            .is_some_and(|published| {
                published.identity.full_pid == full_pid
                    && crate::proc::unpublished_generation::
                        execution_generation_commit_is_published_exact(
                            full_pid,
                            published.identity.registration_root,
                        )
                    && published.record.heap_identity_is_exact_v1()
            })
    }

    fn installed_generation_is_exact(&mut self, identity: ProcMemGenerationIdentityV1) -> bool {
        self.init();
        self.slots
            .get(pid_index(identity.full_pid))
            .and_then(|slot| slot.published.as_ref())
            .is_some_and(|published| published.identity == identity)
    }

    fn published_generation_is_exact(&mut self, identity: ProcMemGenerationIdentityV1) -> bool {
        self.installed_generation_is_exact(identity)
            && crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                identity.full_pid,
                identity.registration_root,
            )
    }

    fn rollback_hidden_generation(&mut self, identity: ProcMemGenerationIdentityV1) -> bool {
        self.init();
        let Some(slot) = self.slots.get_mut(pid_index(identity.full_pid)) else {
            return false;
        };
        let Some(next_epoch) = identity.publication_epoch.checked_add(1) else {
            return false;
        };
        if crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
            identity.full_pid,
            identity.registration_root,
        ) || slot.reservation.is_some()
            || slot.next_publication_epoch != next_epoch
            || slot
                .published
                .as_ref()
                .is_none_or(|published| published.identity != identity)
        {
            return false;
        }
        let _ = slot.published.take();
        true
    }
}

#[cold]
#[track_caller]
fn proc_mem_generation_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MemoryStopReason::ProcMemGeneration,
        &[],
    );
}

#[must_use = "an unpublished ProcMem generation must publish or roll back exactly"]
pub(crate) struct UnpublishedProcMemGenerationV1 {
    identity: ProcMemGenerationIdentityV1,
    record: Option<ProcMemRecord>,
    armed: bool,
}

impl UnpublishedProcMemGenerationV1 {
    pub(crate) const fn identity(&self) -> ProcMemGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn stage_hidden_exact(
        mut self,
        expected: ProcMemGenerationIdentityV1,
    ) -> Result<HiddenProcMemGenerationV1, Self> {
        if self.identity != expected || !self.armed {
            return Err(self);
        }
        let Some(record) = self.record.take() else {
            return Err(self);
        };
        if let Err(record) = PROC_MEM
            .lock()
            .commit_unpublished_generation(expected, record)
        {
            self.record = Some(record);
            return Err(self);
        }
        self.armed = false;
        Ok(HiddenProcMemGenerationV1 {
            identity: expected,
            armed: true,
        })
    }
}

impl Drop for UnpublishedProcMemGenerationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if !PROC_MEM
            .lock()
            .rollback_unpublished_generation(self.identity)
        {
            proc_mem_generation_fail_stop();
        }
        self.armed = false;
    }
}

/// Move-only handle for a fully installed ProcMem record which remains
/// invisible until the common execution-generation selector CAS is current.
#[must_use = "hidden ProcMem custody must enter runtime ownership or roll back"]
pub(crate) struct HiddenProcMemGenerationV1 {
    identity: ProcMemGenerationIdentityV1,
    armed: bool,
}

impl HiddenProcMemGenerationV1 {
    pub(crate) const fn identity(&self) -> ProcMemGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn revalidate_hidden_exact(&self) -> bool {
        self.armed
            && PROC_MEM.lock().installed_generation_is_exact(self.identity)
            && !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid,
                self.identity.registration_root,
            )
    }

    pub(crate) fn into_hidden_runtime_custody_infallible(mut self) -> PublishedProcMemGenerationV1 {
        if !self.armed {
            core::mem::forget(self);
            proc_mem_generation_fail_stop();
        }
        self.armed = false;
        PublishedProcMemGenerationV1 {
            identity: self.identity,
            armed: true,
        }
    }
}

impl Drop for HiddenProcMemGenerationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if !PROC_MEM.lock().rollback_hidden_generation(self.identity) {
            self.armed = false;
            proc_mem_generation_fail_stop();
        }
        self.armed = false;
    }
}

#[must_use = "a published ProcMem generation must remain in runtime custody until retirement"]
pub(crate) struct PublishedProcMemGenerationV1 {
    identity: ProcMemGenerationIdentityV1,
    armed: bool,
}

impl PublishedProcMemGenerationV1 {
    pub(crate) const fn identity(&self) -> ProcMemGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn revalidate_exact(&self) -> bool {
        self.armed && PROC_MEM.lock().published_generation_is_exact(self.identity)
    }
}

impl Drop for PublishedProcMemGenerationV1 {
    fn drop(&mut self) {
        if self.armed {
            proc_mem_generation_fail_stop();
        }
    }
}

pub(crate) fn reserve_unpublished_proc_mem_generation_v1(
    full_pid: u32,
    registration_root: u64,
) -> Option<UnpublishedProcMemGenerationV1> {
    let identity = PROC_MEM
        .lock()
        .reserve_unpublished_generation(full_pid, registration_root)?;
    Some(UnpublishedProcMemGenerationV1 {
        identity,
        record: Some(ProcMemRecord::new()),
        armed: true,
    })
}

/// Read-only readiness predicate for a runnable exact x86 generation.
///
/// This never creates or repairs a ProcMem record. The exact installed record,
/// common selector admission, and heap invariants must already agree.
pub(crate) fn published_heap_identity_is_exact_v1(full_pid: u32) -> bool {
    PROC_MEM.lock().published_heap_identity_is_exact(full_pid)
}

impl ProcMemRecord {
    fn new() -> Self {
        crate::serial_println!("[PROC_MEM] new record heap_base=0x{:x}", HEAP_BASE);
        Self {
            heap_base: HEAP_BASE,
            heap_brk: HEAP_BASE,
            heap_pages: 0,
            mmap_cursor: MMAP_BASE,
            areas: Vec::new(),
        }
    }

    fn heap_identity_is_exact_v1(&self) -> bool {
        self.heap_base == HEAP_BASE && self.heap_brk >= self.heap_base
    }

    fn heap_limit(&self) -> u64 {
        MMAP_BASE.saturating_sub(HEAP_GUARD)
    }

    fn mapped_heap_end(&self) -> u64 {
        self.heap_base + (self.heap_pages as u64).saturating_mul(PAGE_SIZE)
    }

    fn allocate_range(
        &mut self,
        requested: Option<u64>,
        len: usize,
        flags: u32,
    ) -> Result<RangeAlloc, Errno> {
        let length = align_up_usize(len, PAGE_SIZE as usize);
        if length == 0 {
            return Err(EINVAL);
        }
        let length_u64 = length as u64;
        let alloc = if let Some(addr) = requested {
            if addr & (PAGE_SIZE - 1) != 0 {
                return Err(EINVAL);
            }
            if addr < MMAP_BASE && (flags & MAP_FIXED) == 0 {
                // fallback to auto placement below
                return self.allocate_range(None, len, flags);
            }
            if !self.range_is_free(addr, length_u64) {
                return Err(EINVAL);
            }
            RangeAlloc {
                start: addr,
                len: length,
                auto: false,
            }
        } else {
            let mut start = align_up(self.mmap_cursor.max(MMAP_BASE), PAGE_SIZE);
            if start < self.mapped_heap_end() + HEAP_GUARD {
                start = align_up(self.mapped_heap_end() + HEAP_GUARD, PAGE_SIZE);
            }
            if start < MMAP_BASE {
                start = MMAP_BASE;
            }
            loop {
                if !self.range_is_free(start, length_u64) {
                    start = align_up(start + PAGE_SIZE, PAGE_SIZE);
                    if start.checked_add(length_u64).unwrap_or(u64::MAX) >= USER_LIMIT {
                        return Err(ENOMEM);
                    }
                    continue;
                }
                break;
            }
            RangeAlloc {
                start,
                len: length,
                auto: true,
            }
        };
        let end = alloc.start.checked_add(length_u64).ok_or(ENOMEM)?;
        if end > USER_LIMIT {
            return Err(ENOMEM);
        }
        Ok(alloc)
    }

    fn commit_range(&mut self, range: &RangeAlloc, prot: u32, flags: u32) {
        if range.auto {
            self.mmap_cursor = range.start + range.len as u64;
        }
        self.areas.push(Vma {
            start: range.start,
            len: range.len,
            _prot: prot,
            _flags: flags,
            frame_ownership: VmaFrameOwnershipV1::ProcMemOwned,
        });
    }

    fn register_external_res_owned_range(&mut self, start: u64, len: usize, prot: u32, flags: u32) {
        let Some(aligned_len) = len
            .checked_add(PAGE_SIZE as usize - 1)
            .map(|value| value / PAGE_SIZE as usize * PAGE_SIZE as usize)
            .filter(|aligned| *aligned != 0)
        else {
            proc_mem_generation_fail_stop();
        };
        if start & (PAGE_SIZE - 1) != 0
            || start
                .checked_add(aligned_len as u64)
                .is_none_or(|end| end > USER_LIMIT)
            || !self.range_is_free(start, aligned_len as u64)
        {
            proc_mem_generation_fail_stop();
        }
        self.areas.push(Vma {
            start,
            len: aligned_len,
            _prot: prot,
            _flags: flags,
            frame_ownership: VmaFrameOwnershipV1::ExternalResOwned,
        });
    }

    fn remove_range(&mut self, addr: u64, len: usize) -> Result<Vma, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        if addr & (PAGE_SIZE - 1) != 0 {
            return Err(EINVAL);
        }
        if let Some(pos) = self
            .areas
            .iter()
            .position(|v| v.start == addr && v.len == align_up_usize(len, PAGE_SIZE as usize))
        {
            Ok(self.areas.swap_remove(pos))
        } else {
            Err(EINVAL)
        }
    }

    fn find_vma(&self, addr: u64) -> Option<Vma> {
        self.areas
            .iter()
            .find(|v| addr >= v.start && addr < v.start.saturating_add(v.len as u64))
            .cloned()
    }

    fn range_is_free(&self, start: u64, len: u64) -> bool {
        let end = start.saturating_add(len);
        if end > USER_LIMIT {
            return false;
        }
        let heap_start = self.heap_base;
        let heap_end = self.mapped_heap_end();
        if ranges_overlap(heap_start, heap_end, start, end) {
            return false;
        }
        for area in &self.areas {
            let area_end = area.start + area.len as u64;
            if ranges_overlap(area.start, area_end, start, end) {
                return false;
            }
        }
        true
    }
}

fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    let a_end = a_end.max(a_start);
    let b_end = b_end.max(b_start);
    !(a_end <= b_start || b_end <= a_start)
}

fn align_up(value: u64, align: u64) -> u64 {
    if align == 0 {
        return value;
    }
    ((value + align - 1) / align) * align
}

fn align_up_usize(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    ((value + align - 1) / align) * align
}

fn flags_from_prot(prot: u32) -> PageTableFlags {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if (prot & PROT_WRITE) != 0 {
        flags |= PageTableFlags::WRITABLE;
    }
    if (prot & PROT_EXEC) == 0 {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    flags
}

fn phys_offset() -> VirtAddr {
    VirtAddr::new(crate::BOOT_INFO.get().unwrap().physical_memory_offset)
}

fn current_pml4_phys() -> PhysAddr {
    let (frame, _) = Cr3::read();
    frame.start_address()
}

fn zero_frame(frame: PhysFrame<Size4KiB>, offset: VirtAddr) {
    let pa = frame.start_address().as_u64();
    let kva = phys_to_virt(offset, pa).as_mut_ptr::<u8>();
    unsafe { ptr::write_bytes(kva, 0, Size4KiB::SIZE as usize) };
}

static PROC_MEM: Mutex<ProcMemTable> = Mutex::new(ProcMemTable::empty());

pub fn mmap_anonymous(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
) -> Result<u64, Errno> {
    if len == 0 {
        return Err(EINVAL);
    }
    if (flags & MAP_ANONYMOUS) == 0 {
        return Err(ENOSYS);
    }
    if (flags & MAP_FIXED) != 0 && addr.is_none() {
        return Err(EINVAL);
    }
    match flags & MAP_TYPE_MASK {
        MAP_SHARED | MAP_PRIVATE | MAP_SHARED_VALIDATE => {}
        _ => return Err(EINVAL),
    }
    let pml4_phys = current_pml4_phys();
    let authority =
        paging::acquire_deferred_live_page_table_mutation_authority_v1(pid).map_err(|_| ENOMEM)?;
    if authority.root() != pml4_phys.as_u64() {
        return Err(EINVAL);
    }
    let mut table = PROC_MEM.lock();
    let record = table.record_exact_mut(pid).ok_or(EINVAL)?;
    let mut requested = addr;
    if let Some(hint) = requested {
        if hint < MMAP_BASE {
            requested = None;
        }
    }
    let alloc = record.allocate_range(requested, len, flags)?;
    let pages = alloc.len / PAGE_SIZE as usize;
    if pages == 0 {
        return Err(EINVAL);
    }
    if !authority.permits_range(alloc.start, alloc.len as u64) {
        return Err(EINVAL);
    }

    let offset = phys_offset();
    let mut mapper = paging::init(offset);
    let mut fa_guard = crate::FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().ok_or(ENOMEM)?;

    let mut mapped: Vec<(u64, PhysFrame<Size4KiB>)> = Vec::with_capacity(pages);
    for i in 0..pages {
        let va = alloc.start + (i as u64) * PAGE_SIZE;
        let page = Page::containing_address(VirtAddr::new(va));
        let frame = match fa.allocate_frame() {
            Some(f) => f,
            None => {
                rollback_map(&authority, pml4_phys.as_u64(), &mut mapper, fa, &mapped);
                return Err(ENOMEM);
            }
        };
        zero_frame(frame, offset);
        let flags = flags_from_prot(prot);
        if let Err(_) = unsafe {
            paging::map_page(
                &authority,
                pml4_phys.as_u64(),
                page,
                frame,
                flags,
                &mut mapper,
                fa,
            )
        } {
            fa.free_frame(frame);
            rollback_map(&authority, pml4_phys.as_u64(), &mut mapper, fa, &mapped);
            return Err(ENOMEM);
        }
        mapped.push((va, frame));
    }

    record.commit_range(&alloc, prot, flags);
    Ok(alloc.start)
}

fn rollback_map(
    authority: &paging::PageTableMutationAuthorityV1,
    mapper_root: u64,
    mapper: &mut OffsetPageTable<'static>,
    fa: &mut crate::arch::x86_64::paging::SimpleFrameAllocator<'static>,
    mapped: &[(u64, PhysFrame<Size4KiB>)],
) {
    if authority.root() != mapper_root {
        return;
    }
    for (va, _) in mapped.iter().rev() {
        if let Ok((frame, flush)) = mapper.unmap(Page::containing_address(VirtAddr::new(*va))) {
            flush.ignore();
            let _receipt = authority.shootdown_page(VirtAddr::new(*va));
            if authority.permits_physical_reclaim(frame.start_address().as_u64(), PAGE_SIZE) {
                fa.free_frame(frame);
            } else {
                return;
            }
        }
    }
}

pub fn munmap(pid: u32, addr: u64, len: usize) -> Result<(), Errno> {
    if len == 0 {
        return Err(EINVAL);
    }
    let root = current_pml4_phys();
    let authority = paging::acquire_live_page_table_mutation_authority_v1(
        pid,
        &[(addr, align_up_usize(len, PAGE_SIZE as usize) as u64)],
    )
    .map_err(|_| EINVAL)?;
    if authority.root() != root.as_u64() {
        return Err(EINVAL);
    }
    let mut table = PROC_MEM.lock();
    let record = table.record_exact_mut(pid).ok_or(EINVAL)?;
    let expected_len = align_up_usize(len, PAGE_SIZE as usize);
    let vma = record
        .find_vma(addr)
        .filter(|vma| vma.start == addr && vma.len == expected_len)
        .ok_or(EINVAL)?;
    if vma.frame_ownership != VmaFrameOwnershipV1::ProcMemOwned {
        return Err(EINVAL);
    }

    let offset = phys_offset();
    for i in 0..(vma.len / PAGE_SIZE as usize) {
        let va = vma.start + (i as u64) * PAGE_SIZE;
        let physical = paging::translate_addr_at(root, VirtAddr::new(va), offset).ok_or(EINVAL)?;
        let frame_start = physical.as_u64() & !(PAGE_SIZE - 1);
        if !authority.permits_physical_reclaim(frame_start, PAGE_SIZE) {
            return Err(EINVAL);
        }
    }
    let _ = record.remove_range(addr, len)?;
    let mut mapper = paging::init(offset);
    let mut fa_guard = crate::FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().ok_or(ENOMEM)?;

    let pages = vma.len / PAGE_SIZE as usize;
    for i in 0..pages {
        let va = vma.start + (i as u64) * PAGE_SIZE;
        let (frame, flush) = mapper
            .unmap(Page::containing_address(VirtAddr::new(va)))
            .unwrap_or_else(|_| panic!("preflighted munmap leaf disappeared"));
        flush.ignore();
        let _receipt = authority.shootdown_page(VirtAddr::new(va));
        fa.free_frame(frame);
    }
    Ok(())
}

pub fn register_rootless_mapping(pid: u32, addr: u64, len: usize, prot: u32, flags: u32) {
    let mut table = PROC_MEM.lock();
    let record = table
        .record_exact_mut(pid)
        .unwrap_or_else(|| proc_mem_generation_fail_stop());
    record.register_external_res_owned_range(addr, len, prot, flags);
}

pub fn current_brk(pid: u32) -> u64 {
    let mut table = PROC_MEM.lock();
    let record = table
        .record_exact_mut(pid)
        .unwrap_or_else(|| proc_mem_generation_fail_stop());
    if !record.heap_identity_is_exact_v1() {
        proc_mem_generation_fail_stop();
    }
    crate::serial_println!("[KBRK] pid={} current=0x{:x}", pid, record.heap_brk);
    record.heap_brk
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrkError {
    OutOfRange,
    AllocFailed,
    Invalid,
}

pub fn brk(pid: u32, new_brk: u64) -> Result<u64, BrkError> {
    if new_brk == 0 {
        return Ok(current_brk(pid));
    }
    let pml4_phys = current_pml4_phys();
    let authority = paging::acquire_deferred_live_page_table_mutation_authority_v1(pid)
        .map_err(|_| BrkError::AllocFailed)?;
    if authority.root() != pml4_phys.as_u64() {
        return Err(BrkError::Invalid);
    }
    let mut table = PROC_MEM.lock();
    let record = table.record_exact_mut(pid).ok_or(BrkError::Invalid)?;
    crate::serial_println!(
        "[KBRK-DBG] pid={} base=0x{:x} cur=0x{:x} req=0x{:x}",
        pid,
        record.heap_base,
        record.heap_brk,
        new_brk
    );
    if new_brk < record.heap_base {
        return Err(BrkError::Invalid);
    }
    if new_brk > record.heap_limit() {
        return Err(BrkError::OutOfRange);
    }

    let offset = phys_offset();
    let mut mapper = paging::init(offset);
    let mut fa_guard = crate::FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().ok_or(BrkError::AllocFailed)?;

    let old_aligned = align_up(record.heap_brk - record.heap_base, PAGE_SIZE);
    let new_aligned = align_up(new_brk - record.heap_base, PAGE_SIZE);
    let old_pages = (old_aligned / PAGE_SIZE) as usize;
    let new_pages = (new_aligned / PAGE_SIZE) as usize;
    let changed_start =
        record.heap_base + (core::cmp::min(old_pages, new_pages) as u64) * PAGE_SIZE;
    let changed_len = (old_pages.abs_diff(new_pages) as u64) * PAGE_SIZE;
    if changed_len != 0 && !authority.permits_range(changed_start, changed_len) {
        return Err(BrkError::Invalid);
    }

    if new_pages > old_pages {
        let add_pages = new_pages - old_pages;
        for i in 0..add_pages {
            let page_idx = old_pages + i;
            let va = record.heap_base + (page_idx as u64) * PAGE_SIZE;
            let frame = match fa.allocate_frame() {
                Some(f) => f,
                None => {
                    // rollback newly added pages
                    for rollback_i in old_pages..page_idx {
                        let rva = record.heap_base + (rollback_i as u64) * PAGE_SIZE;
                        if let Ok((frame, flush)) =
                            mapper.unmap(Page::containing_address(VirtAddr::new(rva)))
                        {
                            flush.ignore();
                            let _receipt = authority.shootdown_page(VirtAddr::new(rva));
                            if authority
                                .permits_physical_reclaim(frame.start_address().as_u64(), PAGE_SIZE)
                            {
                                fa.free_frame(frame);
                            }
                        }
                    }
                    return Err(BrkError::AllocFailed);
                }
            };
            let page = Page::containing_address(VirtAddr::new(va));
            let flags = flags_from_prot(PROT_READ | PROT_WRITE);
            zero_frame(frame, offset);
            if let Err(_) = unsafe {
                paging::map_page(
                    &authority,
                    pml4_phys.as_u64(),
                    page,
                    frame,
                    flags,
                    &mut mapper,
                    fa,
                )
            } {
                fa.free_frame(frame);
                // rollback pages already mapped in this expansion pass
                for rollback_i in old_pages..page_idx {
                    let rva = record.heap_base + (rollback_i as u64) * PAGE_SIZE;
                    if let Ok((frame, flush)) =
                        mapper.unmap(Page::containing_address(VirtAddr::new(rva)))
                    {
                        flush.ignore();
                        let _receipt = authority.shootdown_page(VirtAddr::new(rva));
                        if authority
                            .permits_physical_reclaim(frame.start_address().as_u64(), PAGE_SIZE)
                        {
                            fa.free_frame(frame);
                        }
                    }
                }
                return Err(BrkError::AllocFailed);
            }
        }
    } else if new_pages < old_pages {
        for page_idx in new_pages..old_pages {
            let va = record.heap_base + (page_idx as u64) * PAGE_SIZE;
            let physical = paging::translate_addr_at(pml4_phys, VirtAddr::new(va), offset)
                .ok_or(BrkError::Invalid)?;
            if !authority.permits_physical_reclaim(physical.as_u64() & !(PAGE_SIZE - 1), PAGE_SIZE)
            {
                return Err(BrkError::Invalid);
            }
        }
        for page_idx in (new_pages..old_pages).rev() {
            let va = record.heap_base + (page_idx as u64) * PAGE_SIZE;
            let (frame, flush) = mapper
                .unmap(Page::containing_address(VirtAddr::new(va)))
                .unwrap_or_else(|_| panic!("preflighted brk leaf disappeared"));
            flush.ignore();
            let _receipt = authority.shootdown_page(VirtAddr::new(va));
            fa.free_frame(frame);
        }
    }

    record.heap_brk = new_brk;
    record.heap_pages = new_pages;
    Ok(record.heap_brk)
}

extern crate alloc;

mod data_leaf_run;
mod initial_image_export_mapping_core;
mod kernel_alias_core;
mod mapping_lease;
mod user_page_layout;
use super::virt_ram;

pub(crate) use initial_image_export_mapping_core::BOOTINFO_UVA;
use initial_image_export_mapping_core::{
    BOOTINFO_RESERVED_PAGE_BYTES_V1, InitialImageExportJournalObservationV1, TABLE_ADDR_MASK,
    initial_image_export_allocations_match_exact_with_observer_v1,
    initial_image_export_journal_observations_match_exact_v1,
    initial_image_export_mapping_page_count_v1, virtual_ranges_are_disjoint_exact_v1,
};

pub(crate) use user_page_layout::EmptyUserLeafProbe;
use user_page_layout::{UserL2EntryV1, UserPageRegionV1};

pub(crate) use mapping_lease::{observe_user_mapping_for_lease, observe_user_ram_mapping_for_copy};

use alloc::vec::Vec;
use core::arch::asm;
use core::marker::PhantomData;
use core::ptr::{self, addr_of, addr_of_mut};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::sync::{Mutex, MutexGuard};

use super::mmu::AARCH64_USER_MMU_CONFIG_V1;
#[cfg(test)]
use super::mmu::CONFIGURED_TCR_EL1_V1;
use crate::memory::allocator_provenance_core::{
    AllocationClassV1, AllocationIdentityV1, AllocationOriginV1, AllocationProvenanceLedgerV1,
    AllocatorDomainV1, AllocatorProvenanceError, AllocatorReturnTokenV1, FixedSlotWitnessV1,
    LiveAllocationLookupHintsV1, LiveAllocationWitnessV1,
    allocation_identity_sets_have_duplicates_v1,
};
use crate::memory::mapping_lease::{MappingLeaseKernelError, MappingMutationAuthority};

// === MMU: identity map + high-half alias ===
const KERNEL_VIRT_ROOT_INDEX: usize = 256; // corresponds to VA >= 0xffff_8000_0000_0000
const KERNEL_PHYS_OFFSET: u64 = 0xffff_8000_0000_0000;

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
pub(crate) struct PageTable(pub(crate) [u64; 512]);

pub(crate) static mut L0_TABLE: PageTable = PageTable([0; 512]);
/// Permanent kernel-owned TTBR0 root without any user mapping, used by the
/// execution-retirement park transition and by cores with no current
/// identity. The Kernel executes from its low identity, so this root carries
/// exactly the shared Kernel identity (text/vectors/EL1 stacks and Kernel
/// DRAM) and nothing else. It is not allocator-backed, is never registered in
/// ProcTable, and remains private so user-mapping APIs cannot mutate it.
static mut PARKED_TTBR0_TABLE: PageTable = PageTable([0; 512]);
static mut PARKED_TTBR0_L1: PageTable = PageTable([0; 512]);
const PARKED_TTBR0_ROOT_GENERATION: u64 = 1;
static PARKED_TTBR0_TRANSITION_ACTIVE: [AtomicBool; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicBool::new(false) }; crate::arch::aarch64::cpu::MAX_CORE];
static PARKED_TTBR0_TRANSITION_FAILED: [AtomicBool; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicBool::new(false) }; crate::arch::aarch64::cpu::MAX_CORE];
static PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE: [AtomicBool; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicBool::new(false) }; crate::arch::aarch64::cpu::MAX_CORE];
static PARKED_TTBR0_TLBI_SEQUENCE: [AtomicU64; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::aarch64::cpu::MAX_CORE];
/// Monotonic completion sequence for architecturally completed
/// inner-shareable EL1 stage-1 invalidations.  The sequence is published only
/// after the trailing DSB/ISB, so a typed receipt can never describe an
/// in-flight shootdown.
static INNER_SHAREABLE_TLB_SHOOTDOWN_SEQUENCE_V1: AtomicU64 = AtomicU64::new(0);
static mut L1_LOW: PageTable = PageTable([0; 512]);
static mut L1_HIGH: PageTable = PageTable([0; 512]);
static mut L2_LOW0: PageTable = PageTable([0; 512]); // 0..1GiB を 2MiB 粒度で管理（userland 兼用）
// Permanent Kernel identity table, inherited by user roots but never returned
// by their allocator/reclaim inventory. Only linked Kernel code blocks execute.
#[cfg_attr(
    feature = "aarch64-live-entry-cycle",
    unsafe(export_name = "KAGIROI_LIVE_L2")
)]
static mut L2_KERNEL_DRAM_IDENTITY: PageTable = PageTable([0; 512]);

/// Only the fixed, paired diagnostic may exchange these four shared blocks.
/// The caller must have all online PEs masked and outside both slots at BBM.
#[cfg(feature = "aarch64-live-entry-trial")]
pub(super) unsafe fn handoff_blocks() -> *mut u64 {
    unsafe { addr_of_mut!(L2_KERNEL_DRAM_IDENTITY).cast::<u64>().add(1) }
}
// Permanent architecture storage: identical low/high aliases, shared by all
// fresh roots. Never allocated, split, reclaimed, or remapped as a Frame.
static mut EL1_STACK_L3: [PageTable; super::el1_stack_core::CORES] =
    [const { PageTable([0; 512]) }; super::el1_stack_core::CORES];
static mut L2_HIGH1: PageTable = PageTable([0; 512]); // 1..2GiB を 2MiB 粒度で管理（kernel/dma 用）
static mut L2_HIGH2: PageTable = PageTable([0; 512]); // 2..3GiB を 2MiB 粒度で管理（2GiB RAM headroom）
static mut L2_EXTRA_DRAM: [PageTable; virt_ram::MAX_EXTRA_GIBS] =
    [PageTable([0; 512]); virt_ram::MAX_EXTRA_GIBS];
static mut L1_BOOTINFO: PageTable = PageTable([0; 512]);
static mut L2_BOOTINFO0: PageTable = PageTable([0; 512]);
static mut L2_USERHI12: PageTable = PageTable([0; 512]); // 12GiB 台の user UVA
static mut L2_USERHI13: PageTable = PageTable([0; 512]); // 13GiB 台の user UVA
static mut L2_PRIVATE: [PageTable; abi::aarch64_private_memory::PRIVATE_SLOTS] =
    [PageTable([0; 512]); abi::aarch64_private_memory::PRIVATE_SLOTS];

const ATTR_NORMAL_WB: u64 = 0;
const ATTR_DEVICE: u64 = 1;
const ATTR_NORMAL_NC: u64 = 2;
const SH_INNER: u64 = 0b11 << 8;
const SH_NONE: u64 = 0;
const AF: u64 = 1 << 10;
const BLOCK: u64 = 0b01;
pub(crate) const TABLE: u64 = 0b11;
pub(crate) const PAGE: u64 = 0b11;
pub(crate) const PXN: u64 = 1 << 53;
pub(crate) const UXN: u64 = 1 << 54;
pub(crate) const UXN_PXN: u64 = UXN | PXN;
pub(crate) const AP_USER_RW: u64 = 0b01 << 6; // EL1 RW + EL0 RW
pub(crate) const AP_USER_RO: u64 = 0b11 << 6; // EL1 RO + EL0 RO

const BLOCK_2M: u64 = 0x20_0000;
const L2_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_FFE0_0000; // [47:21]
const QEMU_AARCH64_DRAM_BASE: u64 = 0x4000_0000;
const QEMU_AARCH64_DRAM_1GIB_END: u64 = 0x8000_0000;
const QEMU_AARCH64_DRAM_2GIB_END: u64 = kernel_alias_core::DRAM_END;
const USER_PAGE_POOL_LEDGER_BRAND: u64 = 0x5550_4147_4534_4b31;
const USER_BLOCK_POOL_LEDGER_BRAND: u64 = 0x5542_4c4f_434b_3231;

// One potential L3 for each L2 slot across the supported user regions. This
// is a shared physical table budget; sparse mappings in different roots each
// consume their own slot. The backing and owner records grow together.
const USER_L2_ENTRIES: usize = core::mem::size_of::<PageTable>() / core::mem::size_of::<u64>();
// Shared physical translation storage. Increasing the virtual aperture alone
// must not provision one physical L3 for each possible 2 MiB address range.
const USERHI12_L3_POOL_SIZE: usize = 4096;
const _: () = assert!(USERHI12_L3_POOL_SIZE <= u16::MAX as usize);
static mut L3_USERHI12_POOL: [PageTable; USERHI12_L3_POOL_SIZE] =
    [PageTable([0; 512]); USERHI12_L3_POOL_SIZE];

type UserHiL3PoolState = crate::memory::allocator_provenance_core::FixedSlotPool<
    USERHI12_L3_POOL_SIZE,
    { USERHI12_L3_POOL_SIZE.div_ceil(u64::BITS as usize) },
>;
static USERHI12_L3_STATE: Mutex<UserHiL3PoolState> = Mutex::new(UserHiL3PoolState::new());

static XCHAN_V1_BASE_PFN: AtomicU64 = AtomicU64::new(0);
static XCHAN_V1_END_PFN: AtomicU64 = AtomicU64::new(0);

struct UserPagePool {
    next: u64,
    end: u64,
    provenance: AllocationProvenanceLedgerV1<USER_PAGE_POOL_LEDGER_BRAND>,
    translation_table_lookup: LiveAllocationLookupHintsV1,
}

impl UserPagePool {
    const fn new() -> Self {
        Self {
            next: 0,
            end: 0,
            provenance: AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserPage4K),
            translation_table_lookup: LiveAllocationLookupHintsV1::new(),
        }
    }

    fn observe_translation_table(&mut self, physical: u64) -> Option<LiveAllocationWitnessV1> {
        self.translation_table_lookup
            .observe(&self.provenance, physical)
    }

    fn alloc_page(
        &mut self,
        class: AllocationClassV1,
    ) -> Result<LiveAllocationWitnessV1, AllocatorProvenanceError> {
        const PAGE_SIZE: u64 = 4096;
        if self.provenance.free_count() != 0 {
            return self.provenance.issue_recycled(class);
        }
        let reservation = self
            .provenance
            .prepare_fresh_issue(class, AllocationOriginV1::FreshExtent)?;
        if self.next == 0 || self.next.saturating_add(PAGE_SIZE) > self.end {
            let base = super::entry::alloc_user_phys_range(BLOCK_2M);
            if base == 0 {
                self.provenance.abort_fresh_issue_infallible(reservation);
                return Err(AllocatorProvenanceError::PhysicalExtentExhausted);
            }
            self.next = base;
            self.end = base + BLOCK_2M;
        }
        let pa = self.next;
        self.next = self.next.saturating_add(PAGE_SIZE);
        Ok(unsafe {
            self.provenance
                .commit_fresh_issue_infallible(reservation, pa)
        })
    }

    fn free_page(&mut self, pa: u64) -> Option<AllocationClassV1> {
        let witness = self.provenance.observe_live(pa)?;
        let class = witness.identity().class();
        let token = self.provenance.reserve_return(witness).ok()?;
        self.provenance.commit_return_infallible(token);
        Some(class)
    }
}

static USER_PAGE_POOL: Mutex<UserPagePool> = Mutex::new(UserPagePool::new());

pub(crate) struct UserPageReturnReservationV1 {
    token: AllocatorReturnTokenV1<USER_PAGE_POOL_LEDGER_BRAND>,
    class: AllocationClassV1,
}

/// Exact reserved return in the 2 MiB user-block allocator. The private token
/// binds allocation id, generation, range, domain and class until an explicit
/// abort or infallible commit consumes this value.
pub(crate) struct UserBlockReturnReservationV1 {
    token: AllocatorReturnTokenV1<USER_BLOCK_POOL_LEDGER_BRAND>,
}

/// All storage and both exact identity lists are retained before the RES frontier.
pub(crate) struct UserAllocatorReturnBatchPreparedStorageV1 {
    root: u64,
    address_space_incarnation: u64,
    page_identities: Vec<AllocationIdentityV1>,
    block_identities: Vec<AllocationIdentityV1>,
    block_returns: Vec<UserBlockReturnReservationV1>,
}

type OwnedPageReturns =
    crate::memory::allocator_provenance_core::OwnedAllocatorReturnsV1<USER_PAGE_POOL_LEDGER_BRAND>;

/// The page ledger consumes its existing identity vector when arming. No
/// second copy of every identity or nullable per-page reservation is needed.
pub(crate) struct UserAllocatorReturnBatchV1 {
    root: u64,
    address_space_incarnation: u64,
    page_returns: Option<OwnedPageReturns>,
    block_identities: Vec<AllocationIdentityV1>,
    block_returns: Vec<UserBlockReturnReservationV1>,
    terminal: bool,
}

impl UserAllocatorReturnBatchV1 {
    fn exact_address_space_identity(&self) -> Option<(u64, u64)> {
        self.page_returns.as_ref()?;
        Some((self.root, self.address_space_incarnation))
    }

    fn matches_address_space(&self, root: u64, address_space_incarnation: u64) -> bool {
        self.exact_address_space_identity() == Some((root, address_space_incarnation))
    }

    pub(crate) fn matches_exact_binding(
        &self,
        root: u64,
        address_space_incarnation: u64,
        page_identities: &[AllocationIdentityV1],
        block_identities: &[AllocationIdentityV1],
    ) -> bool {
        self.matches_address_space(root, address_space_incarnation)
            && self.exact_page_identities() == Some(page_identities)
            && self.block_identities.as_slice() == block_identities
    }

    pub(crate) fn exact_page_identities(&self) -> Option<&[AllocationIdentityV1]> {
        Some(self.page_returns.as_ref()?.identities())
    }

    pub(crate) fn exact_block_identities(&self) -> Option<&[AllocationIdentityV1]> {
        self.page_returns.as_ref()?;
        Some(&self.block_identities)
    }

    fn commit_pages(&mut self, page_pool: &mut UserPagePool) {
        let owner = self
            .page_returns
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let count = owner.identities().len();
        page_pool.provenance.commit_owned_returns(owner);
        for _ in 0..count {
            account_user_page_return_infallible(AllocationClassV1::UserData, false);
        }
    }

    fn abort_with_pools(&mut self, block_pool: &mut UserBlockPool, page_pool: &mut UserPagePool) {
        if self.terminal {
            return;
        }
        let owner = self
            .page_returns
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        page_pool.provenance.abort_owned_returns(owner);
        while let Some(reservation) = self.block_returns.pop() {
            block_pool
                .provenance
                .abort_return_infallible(reservation.token);
        }
        self.terminal = true;
    }
}

impl Drop for UserAllocatorReturnBatchV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        let mut block_pool = USER_BLOCK_POOL.lock();
        let mut page_pool = USER_PAGE_POOL.lock();
        self.abort_with_pools(&mut block_pool, &mut page_pool);
    }
}

/// The RAM lifetime owner issues this permit only after exact MappingLease
/// quiescence and the still-locked RES terminal have both been checked.
pub(crate) fn reclaim_ram_return_batch_infallible(
    mut batch: UserAllocatorReturnBatchV1,
    permit: crate::memory::ram_resource::RamBackingReclaimPermitV1<'_>,
) {
    if batch.terminal
        || !permit.matches_exact(&batch)
        || !batch.block_returns.is_empty()
        || batch.page_returns.is_none()
    {
        core::mem::forget(batch);
        paging_post_effect_ack_fail_stop();
    }
    batch.terminal = true;
    let mut pool = USER_PAGE_POOL.lock();
    batch.commit_pages(&mut pool);
}

struct UserBlockPool {
    provenance: AllocationProvenanceLedgerV1<USER_BLOCK_POOL_LEDGER_BRAND>,
}

impl UserBlockPool {
    const fn new() -> Self {
        Self {
            provenance: AllocationProvenanceLedgerV1::new(AllocatorDomainV1::UserBlock2M),
        }
    }

    fn alloc_block_2m(
        &mut self,
        class: AllocationClassV1,
        origin: AllocationOriginV1,
    ) -> Result<LiveAllocationWitnessV1, AllocatorProvenanceError> {
        if origin == AllocationOriginV1::InitialBootInfo
            && !self.provenance.can_issue_initial_bootinfo()
        {
            return Err(AllocatorProvenanceError::ConflictingAdoption);
        }
        if self.provenance.free_count() != 0 {
            if origin == AllocationOriginV1::InitialBootInfo {
                return Err(AllocatorProvenanceError::ConflictingAdoption);
            }
            return self.provenance.issue_recycled(class);
        }
        let reservation = self.provenance.prepare_fresh_issue(class, origin)?;
        let base = super::entry::alloc_user_phys_range(BLOCK_2M);
        if base == 0 {
            self.provenance.abort_fresh_issue_infallible(reservation);
            return Err(AllocatorProvenanceError::CapacityExhausted);
        }
        Ok(unsafe {
            self.provenance
                .commit_fresh_issue_infallible(reservation, base)
        })
    }
}

static USER_BLOCK_POOL: Mutex<UserBlockPool> = Mutex::new(UserBlockPool::new());
static USERHI12_TOTAL_FRAMES: AtomicU64 = AtomicU64::new(0);
static USERHI12_ALLOCATED_FRAMES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserPageTables {
    pub l0_phys: u64,
    pub l2_low_phys: u64,
    pub l2_userhi_phys: u64,
    pub l2_userhi13_phys: u64,
    pub l2_private_phys: abi::aarch64_private_memory::PrivateL2,
}

impl Default for UserPageTables {
    fn default() -> Self {
        Self {
            l0_phys: 0,
            l2_low_phys: 0,
            l2_userhi_phys: 0,
            l2_userhi13_phys: 0,
            l2_private_phys: [0; abi::aarch64_private_memory::PRIVATE_SLOTS],
        }
    }
}

impl UserPageTables {
    /// Allocator journal order shared by allocation validation and exact return.
    fn structural_pages(
        self,
        l1_low: u64,
        l1_boot: u64,
        l2_boot: u64,
        l3_boot: u64,
    ) -> [u64; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT] {
        let mut pages = [0; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT];
        pages[..8].copy_from_slice(&[
            self.l0_phys,
            l1_low,
            l1_boot,
            self.l2_low_phys,
            self.l2_userhi_phys,
            self.l2_userhi13_phys,
            l2_boot,
            l3_boot,
        ]);
        pages[8..].copy_from_slice(&self.l2_private_phys);
        pages
    }
}

#[derive(Debug, Eq, PartialEq)]
enum UnpublishedUserPageTablesStateV1 {
    Allocated,
    Consumed,
}

/// Move-only allocator custody for one unpublished BootInfo backing extent.
///
/// The raw allocation identity is intentionally not exposed. Observation
/// methods return only non-authoritative range data; exact reclaim can happen
/// only by consuming this owner, or after the owner is consumed into
/// `UnpublishedUserPageTablesOwnerV1` by the exact seal operation.
#[must_use = "unpublished BootInfo storage must be sealed into one generation or reclaimed exactly"]
pub(crate) struct UnpublishedBootInfoBlockOwnerV1 {
    identity: Option<AllocationIdentityV1>,
}

#[must_use = "prepared BootInfo write must return to the same exact unpublished allocation"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "T1b exact BootInfo writer is connected by the Phase 6 N=2 compositor, not the current N=1 initial generation"
    )
)]
struct AarchPreparedProtectedEndpointBootInfoWriteV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    allocation_identity: AllocationIdentityV1,
    rendered: crate::proc::bootinfo_seal::RenderedBootInfoProtectedEndpointWriteV1,
}

impl UnpublishedBootInfoBlockOwnerV1 {
    pub(crate) fn physical_start(&self) -> u64 {
        self.identity
            .as_ref()
            .map(|identity| identity.physical_start())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn byte_len(&self) -> u64 {
        self.identity
            .as_ref()
            .map(|identity| identity.byte_len())
            .unwrap_or(0)
    }

    fn identity(&self) -> Option<AllocationIdentityV1> {
        self.identity
    }

    fn consume_into_sealed_generation(mut self) -> AllocationIdentityV1 {
        self.identity
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
    }

    fn prepare_protected_endpoint_write_exact_v1(
        &self,
        generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        content_len: usize,
        request: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRequestV1,
    ) -> Result<
        AarchPreparedProtectedEndpointBootInfoWriteV1,
        crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    > {
        use crate::proc::bootinfo_seal::{
            BootInfoProtectedEndpointWriteRejectV1,
            prepare_bootinfo_protected_endpoint_write_exact_v1,
        };

        let identity = self
            .identity()
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity)?;
        if content_len == 0
            || content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1
            || identity.domain() != AllocatorDomainV1::UserBlock2M
            || identity.class() != AllocationClassV1::BootInfoBlock
            || identity.byte_len() != BLOCK_2M
            || u64::try_from(content_len)
                .ok()
                .is_none_or(|len| len > identity.byte_len())
            || observe_user_block_allocation(identity.physical_start())
                .is_none_or(|witness| witness.identity() != identity)
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                phys_to_virt(identity.physical_start()) as *const u8,
                content_len,
            )
        };
        let rendered =
            prepare_bootinfo_protected_endpoint_write_exact_v1(bytes, request)?.render_exact();
        Ok(AarchPreparedProtectedEndpointBootInfoWriteV1 {
            generation_identity,
            allocation_identity: identity,
            rendered,
        })
    }

    fn apply_protected_endpoint_write_borrowed_exact_v1(
        &mut self,
        prepared: &AarchPreparedProtectedEndpointBootInfoWriteV1,
    ) -> Result<
        crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1,
        crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    > {
        use crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1;

        let identity = self
            .identity()
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity)?;
        if identity != prepared.allocation_identity
            || prepared.generation_identity.full_pid() != prepared.rendered.full_pid()
            || observe_user_block_allocation(identity.physical_start())
                .is_none_or(|witness| witness.identity() != identity)
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
        }
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                phys_to_virt(identity.physical_start()) as *mut u8,
                prepared.rendered.content_len(),
            )
        };
        prepared
            .rendered
            .apply_to_contiguous_snapshot_exact(bytes)
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::ContentChanged)
    }

    fn rollback_protected_endpoint_write_borrowed_infallible(
        &mut self,
        prepared: &AarchPreparedProtectedEndpointBootInfoWriteV1,
    ) {
        let Some(identity) = self.identity() else {
            paging_post_effect_ack_fail_stop();
        };
        if identity != prepared.allocation_identity
            || observe_user_block_allocation(identity.physical_start())
                .is_none_or(|witness| witness.identity() != identity)
        {
            paging_post_effect_ack_fail_stop();
        }
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                phys_to_virt(identity.physical_start()) as *mut u8,
                prepared.rendered.content_len(),
            )
        };
        if !prepared.rendered.rollback_contiguous_snapshot_exact(bytes) {
            paging_post_effect_ack_fail_stop();
        }
    }

    pub(crate) fn reclaim_exact(mut self) {
        let Some(identity) = self.identity.take() else {
            paging_post_effect_ack_fail_stop();
        };
        if !free_bootinfo_block_identity_exact(identity) {
            // Preserve the exact allocator custody on invariant failure. Drop
            // must not run with an active owner while the fail-stop path is
            // entered, and the identity must not disappear from the only
            // move-only authority object.
            self.identity = Some(identity);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
    }
}

impl Drop for UnpublishedBootInfoBlockOwnerV1 {
    fn drop(&mut self) {
        if self.identity.is_some() {
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Linear allocator custody for one complete, not-yet-Proc-owned page-table
/// hierarchy.
///
/// The owner seals all nine translation-table allocations, including the
/// intermediate and dedicated BootInfo L3 tables not present in the public
/// observation snapshot. It can be consumed exactly once by either Proc
/// publication or exact unpublished reclamation; a copied root value grants
/// no authority.
#[must_use = "unpublished user page tables must transfer to one Proc identity or reclaim exactly"]
pub(crate) struct UnpublishedUserPageTablesOwnerV1 {
    tables: UserPageTables,
    allocation_identities:
        alloc::boxed::Box<[AllocationIdentityV1; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT]>,
    bootinfo_identity: Option<AllocationIdentityV1>,
    bootinfo_full_pid: u32,
    bootinfo_page_count: u32,
    bootinfo_content_len: usize,
    bootinfo_content_digest: abi::proof::Digest256,
    bootinfo_mapping_receipt_digest: abi::proof::Digest256,
    bootinfo_shootdown_sequence: u64,
    bootinfo_seal: Option<crate::proc::bootinfo_seal::BootInfoSealReceiptV1>,
    bootinfo_detached: bool,
    state: UnpublishedUserPageTablesStateV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UnpublishedBootInfoSealIdentityV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    page_count: u32,
    content_digest: abi::proof::Digest256,
    mapping_receipt_digest: abi::proof::Digest256,
    shootdown_sequence: u64,
}

impl UnpublishedBootInfoSealIdentityV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }
}

/// Move-only custody for the exact sealed BootInfo allocation and receipt
/// while it is split from the unpublished page-table owner for generation
/// composition. It has no standalone reclaim path: rollback or publication
/// must reattach it to the exact root owner first.
#[must_use = "detached BootInfo seal custody must reattach to its exact unpublished root"]
pub(crate) struct UnpublishedBootInfoSealOwnerV1 {
    seal_identity: UnpublishedBootInfoSealIdentityV1,
    allocation_identity: AllocationIdentityV1,
    content_len: usize,
    seal: crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
    active: bool,
}

impl UnpublishedBootInfoSealOwnerV1 {
    fn rollback_protected_endpoint_write_borrowed_infallible(
        &self,
        prepared: &AarchPreparedProtectedEndpointBootInfoWriteV1,
    ) {
        if !self.active
            || self.allocation_identity != prepared.allocation_identity
            || self.content_len != prepared.rendered.content_len()
            || observe_user_block_allocation(self.allocation_identity.physical_start())
                .is_none_or(|witness| witness.identity() != self.allocation_identity)
        {
            paging_post_effect_ack_fail_stop();
        }
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                phys_to_virt(self.allocation_identity.physical_start()) as *mut u8,
                self.content_len,
            )
        };
        if !prepared.rendered.rollback_contiguous_snapshot_exact(bytes) {
            paging_post_effect_ack_fail_stop();
        }
    }

    fn into_unpublished_bootinfo_storage_infallible(mut self) -> UnpublishedBootInfoBlockOwnerV1 {
        if !self.active
            || observe_user_block_allocation(self.allocation_identity.physical_start())
                .is_none_or(|witness| witness.identity() != self.allocation_identity)
        {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        self.active = false;
        UnpublishedBootInfoBlockOwnerV1 {
            identity: Some(self.allocation_identity),
        }
    }
}

impl crate::proc::bootinfo_seal::BootInfoSealBindingSourceV1 for UnpublishedBootInfoSealOwnerV1 {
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
        use sha2::{Digest, Sha256};

        let seal = self.seal_identity;
        if !self.active
            || seal.full_pid != full_pid
            || seal.root != root
            || seal.root_generation != root_generation
            || seal.page_count == 0
            || seal.content_digest.is_zero()
            || seal.mapping_receipt_digest.is_zero()
            || seal.shootdown_sequence == 0
            || exact_bootinfo_page_count_v1(self.content_len) != Some(seal.page_count)
            || observe_user_block_allocation(self.allocation_identity.physical_start())
                .is_none_or(|witness| witness.identity() != self.allocation_identity)
            || !self.seal.matches_exact(
                seal.full_pid,
                seal.root,
                seal.root_generation,
                BOOTINFO_UVA,
                seal.page_count,
                seal.content_digest,
                seal.mapping_receipt_digest,
                seal.shootdown_sequence,
            )
        {
            return None;
        }
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.aarch64.bootinfo-seal-admission.v1");
        hasher.update(seal.full_pid.to_le_bytes());
        hasher.update(seal.root.to_le_bytes());
        hasher.update(seal.root_generation.to_le_bytes());
        hasher.update(seal.page_count.to_le_bytes());
        hasher.update(seal.content_digest.as_bytes());
        hasher.update(seal.mapping_receipt_digest.as_bytes());
        hasher.update(seal.shootdown_sequence.to_le_bytes());
        Some((self.seal, self.content_len, hasher.finalize().into()))
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for UnpublishedBootInfoSealOwnerV1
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

impl Drop for UnpublishedBootInfoSealOwnerV1 {
    fn drop(&mut self) {
        if self.active {
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UnpublishedMappingJournalEntryV1 {
    UserHiLeaf4K { va: u64, before: u64, after: u64 },
    LowUserBlock2M { va: u64, before: u64, after: u64 },
}

impl UnpublishedMappingJournalEntryV1 {
    const fn va(self) -> u64 {
        match self {
            Self::UserHiLeaf4K { va, .. } | Self::LowUserBlock2M { va, .. } => va,
        }
    }

    const fn byte_len(self) -> u64 {
        match self {
            Self::UserHiLeaf4K { .. } => 4096,
            Self::LowUserBlock2M { .. } => BLOCK_2M,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UnpublishedMappingsTerminalReceiptV1 {
    root: u64,
    root_generation: u64,
    mapping_count: u32,
    final_shootdown_sequence: u64,
}

impl UnpublishedMappingsTerminalReceiptV1 {
    pub(crate) const fn root(self) -> u64 {
        self.root
    }

    pub(crate) const fn root_generation(self) -> u64 {
        self.root_generation
    }

    pub(crate) const fn mapping_count(self) -> u32 {
        self.mapping_count
    }

    pub(crate) const fn final_shootdown_sequence(self) -> u64 {
        self.final_shootdown_sequence
    }
}

/// Bounded descriptor mutation owner tied to a mutable borrow of the complete
/// unpublished page-table owner. It cannot be constructed from a live Proc
/// pin or a copied root and therefore cannot become an ambient mapping path.
#[must_use = "unpublished mapping transaction must commit or roll back exactly"]
pub(crate) struct UnpublishedUserMappingTransactionV1<'owner> {
    full_pid: u32,
    context: AddressSpaceMutationContext,
    mutation: crate::memory::mapping_lease::AddressSpaceMutationGuard,
    staged_addresses: initial_image_export_mapping_core::StagedVirtualAddresses,
    journal: Vec<UnpublishedMappingJournalEntryV1>,
    rollback_ranges: Vec<(u64, u64)>,
    exec_publications: Vec<crate::memory::physical_access::ExecPublicationPermit>,
    prepared_l3: Vec<PreparedUserL3TableV1>,
    published_l3: Vec<PublishedUserL3TableV1>,
    applied: usize,
    last_shootdown_sequence: u64,
    terminal: bool,
    _owner: PhantomData<&'owner mut UnpublishedUserPageTablesOwnerV1>,
}

/// Generic descriptor effects retained by the fresh-fork compositor.
///
/// This owner deliberately does not implement the protected-endpoint mapping
/// contract. It still requires the exact page-table owner for rollback or a
/// closed Proc handoff, so a fork journal cannot be reinterpreted as endpoint
/// authority.
#[must_use = "committed fork mappings require exact rollback or closed Proc handoff"]
pub(crate) struct CommittedUnpublishedForkMappingsV1 {
    root: u64,
    root_generation: u64,
    journal: Vec<UnpublishedMappingJournalEntryV1>,
    rollback_ranges: Vec<(u64, u64)>,
    final_shootdown_sequence: u64,
    active: bool,
}

/// Exact reversible AArch64 journal for one protected-endpoint target.
///
/// Construction consumes the still-armed unpublished mapping transaction only
/// after binding every 4 KiB leaf to the four-range protected-endpoint spec.
/// Unlike the generic fork commit, it retains any newly published L3 table
/// descriptor owner. Drop removes the exact leaf effects, then the empty L3
/// descriptors and allocator slots, before the common MappingLease registry
/// releases its hidden or selector-closed slot.
#[must_use = "protected endpoint mappings must remain in exact journal custody"]
#[allow(
    dead_code,
    reason = "Phase 5 retains the architecture effect owner before the Phase 6 lifecycle caller"
)]
pub(crate) struct CommittedUnpublishedUserMappingsV1 {
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    full_pid: u32,
    tables: UserPageTables,
    root: u64,
    root_generation: u64,
    journal: Vec<UnpublishedMappingJournalEntryV1>,
    published_l3: Vec<PublishedUserL3TableV1>,
    final_shootdown_sequence: u64,
    active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InitialImageExportMappingsPhaseV1 {
    Hidden,
    VisibleRetained { address_revision: u64 },
    PoisonRetained,
}

/// Initial-image leaf and upper-table effects, retained independently of the
/// four-range protected-endpoint contract. The compositor must keep the actual
/// root and data allocation owners alive until this journal is retired.
#[must_use = "initial export mappings require exact rollback or retained Proc custody"]
pub(crate) struct InitialImageExportMappingsOwnerV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    tables: UserPageTables,
    regions: [abi::initial_image_export::InitialImageExportRegionProjectionV1;
        abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: Vec<AllocationIdentityV1>,
    journal: Vec<UnpublishedMappingJournalEntryV1>,
    published_l3: Vec<PublishedUserL3TableV1>,
    final_shootdown_sequence: u64,
    // None is terminal: exact leaf and L3 rollback has completed.
    phase: Option<InitialImageExportMappingsPhaseV1>,
}

/// The borrowed unpublished root authorizes construction; copied projections
/// and allocator observations only constrain its exact descriptor effects.
/// Every allocation and capacity reservation precedes the first mutation.
pub(crate) fn prepare_initial_image_export_mappings_v1(
    owner: &mut UnpublishedUserPageTablesOwnerV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: &[AllocationIdentityV1],
) -> Result<InitialImageExportMappingsOwnerV1, MappingLeaseKernelError> {
    let page_count = initial_image_export_mapping_page_count_v1(regions)
        .ok_or(MappingLeaseKernelError::Invalid)?;
    if !initial_image_export_allocations_match_exact_with_observer_v1(
        regions,
        allocations,
        |physical| observe_user_page_allocation(physical).map(|witness| witness.identity()),
    ) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let mut retained_allocations = Vec::new();
    retained_allocations
        .try_reserve_exact(page_count)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    retained_allocations.extend_from_slice(allocations);
    let mut ranges = Vec::new();
    ranges
        .try_reserve_exact(page_count)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    for region in regions {
        for page in 0..region.page_count {
            ranges.push((region.start_va + u64::from(page) * 4096, 4096));
        }
    }
    let mut transaction =
        owner.begin_unpublished_initial_image_mapping_transaction(identity, &ranges, page_count)?;
    for (ordinal, &(va, _)) in ranges.iter().enumerate() {
        let allocation = retained_allocations[ordinal];
        let region = regions
            .iter()
            .find(|region| va >= region.start_va && va < region.start_va + region.byte_len)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        transaction.stage_userhi_page_exact(
            va,
            allocation.physical_start(),
            region.guest_perms,
            Some(allocation),
        )?;
    }
    transaction.apply()?;
    if transaction.applied != page_count
        || !transaction.prepared_l3.is_empty()
        || !initial_image_export_journal_matches_exact_v1(
            identity,
            regions,
            &retained_allocations,
            &transaction.journal,
            transaction.last_shootdown_sequence,
            &transaction.context,
            &transaction.mutation,
        )
        || !transaction
            .published_l3
            .iter()
            .all(|l3| l3.resident_exact(&transaction.context))
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let mappings = InitialImageExportMappingsOwnerV1 {
        identity,
        tables: transaction.context.tables(),
        regions: *regions,
        allocations: retained_allocations,
        journal: core::mem::take(&mut transaction.journal),
        published_l3: core::mem::take(&mut transaction.published_l3),
        final_shootdown_sequence: transaction.last_shootdown_sequence,
        phase: Some(InitialImageExportMappingsPhaseV1::Hidden),
    };
    transaction.applied = 0;
    transaction.terminal = true;
    Ok(mappings)
}

/// Build one exact protected-endpoint journal from the architecture-neutral
/// four-range mapping spec while the complete AArch64 root remains
/// unpublished.
///
/// The transaction owns every descriptor effect. Any rejection before the
/// returned owner is constructed drops the transaction and restores the exact
/// preimage; no 2 MiB or scalar fallback mapping path exists here.
pub(crate) fn prepare_aarch_protected_endpoint_unpublished_mapping_journal_v1(
    owner: &mut UnpublishedUserPageTablesOwnerV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
) -> Result<CommittedUnpublishedUserMappingsV1, MappingLeaseKernelError> {
    if spec.target() != identity {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let ranges = spec.ranges();
    let spans = spec.spans();
    let mutation_ranges = ranges.map(|range| (range.start_va, range.byte_len));
    let mapping_capacity =
        usize::try_from(spec.page_count()).map_err(|_| MappingLeaseKernelError::Invalid)?;
    let mut transaction = owner.begin_unpublished_protected_endpoint_mapping_transaction(
        identity,
        &mutation_ranges,
        mapping_capacity,
    )?;
    for ordinal in 0..ranges.len() {
        let range = ranges[ordinal];
        let span = spans[ordinal];
        for page_index in 0..span.page_count {
            let offset = u64::from(page_index)
                .checked_mul(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)
                .ok_or(MappingLeaseKernelError::Invalid)?;
            let va = range
                .start_va
                .checked_add(offset)
                .ok_or(MappingLeaseKernelError::Invalid)?;
            let physical = span
                .physical_base
                .checked_add(offset)
                .ok_or(MappingLeaseKernelError::Invalid)?;
            transaction.stage_userhi_page_exact(va, physical, range.required_perms, None)?;
        }
    }
    transaction.apply()?;
    transaction
        .commit_protected_endpoint(spec)
        .map_err(|(error, transaction)| {
            drop(transaction);
            error
        })
}

/// Allocation- and validation-complete handoff of an unpublished mapping
/// journal to the exact closed Proc generation.
///
/// Construction performs every descriptor read, MappingLease lock acquisition,
/// and temporary range allocation before the common selector CAS.  The
/// post-CAS transition can therefore only consume this retained owner and
/// materialize its already-computed receipt.
#[must_use = "prevalidated unpublished mappings must publish locally or roll back exactly"]
pub(crate) struct PrevalidatedClosedProcUnpublishedMappingsV1 {
    mappings: Option<CommittedUnpublishedForkMappingsV1>,
    receipt: UnpublishedMappingsTerminalReceiptV1,
}

/// Prevalidated one-way transfer from allocator custody into an exact Proc
/// execution-address identity. Dropping an armed transfer is an invariant
/// failure; every fallible check precedes its construction.
#[must_use = "prepared page-table ownership transfer must publish infallibly"]
pub(crate) struct PreparedUnpublishedUserPageTablesTransferV1 {
    owner: Option<UnpublishedUserPageTablesOwnerV1>,
    identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
}

/// Immutable identity and translation-table snapshot for one user address space.
///
/// Page-table mutation helpers consume this value instead of rediscovering the
/// target through TTBR0 or the process-global current-L2 compatibility state.
/// Construction validates the root, its L1 and every user L2 table, and seals
/// the exact allocator generation of each. A raw parent descriptor is never enough
/// to authorize a table dereference, and a recycled physical address cannot
/// revive an old context.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct AddressSpaceMutationContext {
    tables: UserPageTables,
    l1_low_phys: u64,
    table_identities: Option<ObservedRootTables>,
    root_allocation_generation: u64,
    #[cfg(test)]
    test_allocation_seal_current: bool,
}

const AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1: usize = 2;
type AarchProtectedEndpointBootInfoPairIdentitiesV1 =
    [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AarchProtectedEndpointBootInfoDraftObservationV1 {
    tables: UserPageTables,
    root_generation: u64,
    hierarchy_current: bool,
    bootinfo_draft_unsealed: bool,
}

fn aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
) -> bool {
    let [first, second] = identities;
    identities.iter().all(|identity| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            identity.cap_table_owner_generation(),
        ) == Some(*identity)
            && identity.cap_table_owner_generation() == u64::from(identity.full_pid())
    }) && first.full_pid() != second.full_pid()
        && first.root() != second.root()
        && first.full_pid() & abi::proc::PID_SLOT_MASK_V1
            != second.full_pid() & abi::proc::PID_SLOT_MASK_V1
}

fn aarch_protected_endpoint_bootinfo_pair_observations_are_exact_v1(
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    observations: [AarchProtectedEndpointBootInfoDraftObservationV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> bool {
    aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(identities)
        && identities
            .into_iter()
            .zip(observations)
            .all(|(identity, observation)| {
                observation.hierarchy_current
                    && observation.bootinfo_draft_unsealed
                    && observation.tables.l0_phys == identity.root()
                    && observation.root_generation == identity.root_generation()
            })
}

fn aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(
    owner: &UnpublishedUserPageTablesOwnerV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> bool {
    owner.state == UnpublishedUserPageTablesStateV1::Allocated
        && owner.bootinfo_detached
        && owner.bootinfo_identity.is_none()
        && owner.bootinfo_full_pid == 0
        && owner.bootinfo_page_count == 0
        && owner.bootinfo_content_len == 0
        && owner.bootinfo_content_digest.is_zero()
        && owner.bootinfo_mapping_receipt_digest.is_zero()
        && owner.bootinfo_shootdown_sequence == 0
        && owner.bootinfo_seal.is_none()
        && owner.tables.l0_phys == identity.root()
        && owner.allocation_identities[0].generation() == identity.root_generation()
        && owner.detached_translation_hierarchy_is_current_exact_v1()
}

/// Exact two-owner mutation exclusion for the unpublished AArch64 protected
/// endpoint BootInfo pair.
///
/// Construction accepts only the two move-only page-table owners. It derives
/// both roots from those owners, acquires the shared MappingLease batch guard
/// once, then retains the owner borrows and exact contexts for the complete
/// authority lifetime. This foundation exposes no descriptor writer, L3
/// allocator, BootInfo writer, seal, or physical-reclaim authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchProtectedEndpointBootInfoPairAuthorityStateV1 {
    Draft,
    DetachedRollback,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the private AArch64 journal-ready foundation retains this N=2 authority while the combined compositor origin remains caller-zero"
    )
)]
#[must_use = "both unpublished page-table owners must remain under one exact mutation authority"]
struct AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners> {
    mutation: crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    contexts: [AddressSpaceMutationContext; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    state: AarchProtectedEndpointBootInfoPairAuthorityStateV1,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the private AArch64 journal-ready foundation retains this N=2 authority while the combined compositor origin remains caller-zero"
    )
)]
impl<'owners> AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners> {
    fn revalidate_effect_custody_exact(&self) -> bool {
        self.state == AarchProtectedEndpointBootInfoPairAuthorityStateV1::Draft
            && aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(self.identities)
            && self
                .mutation
                .revalidate_exact([self.identities[0].root(), self.identities[1].root()])
            && self
                .contexts
                .iter()
                .zip(self.owners.iter())
                .zip(self.identities)
                .all(|((context, owner), identity)| {
                    owner.state == UnpublishedUserPageTablesStateV1::Allocated
                        && !owner.bootinfo_detached
                        && owner.bootinfo_identity.is_none()
                        && owner.bootinfo_full_pid == 0
                        && owner.bootinfo_page_count == 0
                        && owner.bootinfo_content_len == 0
                        && owner.bootinfo_content_digest.is_zero()
                        && owner.bootinfo_mapping_receipt_digest.is_zero()
                        && owner.bootinfo_shootdown_sequence == 0
                        && owner.bootinfo_seal.is_none()
                        && owner.tables.l0_phys == identity.root()
                        && owner.allocation_identities[0].generation() == identity.root_generation()
                        && translation_table_identity_seal_is_current(&owner.allocation_identities)
                        && context.tables() == owner.tables
                        && context.root_phys() == identity.root()
                        && context.root_allocation_generation() == identity.root_generation()
                        && context.allocation_seal_is_current()
                })
    }

    fn revalidate_detached_rollback_custody_exact(&self) -> bool {
        self.state == AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback
            && aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(self.identities)
            && self
                .mutation
                .revalidate_exact([self.identities[0].root(), self.identities[1].root()])
            && self
                .contexts
                .iter()
                .zip(self.owners.iter())
                .zip(self.identities)
                .all(|((context, owner), identity)| {
                    aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(owner, identity)
                        && context.tables() == owner.tables
                        && context.root_phys() == identity.root()
                        && context.root_allocation_generation() == identity.root_generation()
                        && context.allocation_seal_is_current()
                })
    }

    fn revalidate_pair_exact(
        &self,
        expected: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    ) -> bool {
        let observations = [
            self.owners[0].protected_endpoint_bootinfo_draft_observation_v1(),
            self.owners[1].protected_endpoint_bootinfo_draft_observation_v1(),
        ];
        expected == self.identities
            && self.revalidate_effect_custody_exact()
            && aarch_protected_endpoint_bootinfo_pair_observations_are_exact_v1(
                expected,
                observations,
            )
    }

    fn permits_virtual_mutation(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        start: u64,
        len: u64,
    ) -> bool {
        self.revalidate_pair_exact(self.identities)
            && self
                .identities
                .iter()
                .position(|expected| *expected == identity)
                .is_some_and(|index| {
                    self.contexts[index].permits_virtual_mutation(&self.mutation, start, len)
                })
    }
}

mod aarch_protected_endpoint_mapping_revalidation_authority_sealed_v1 {
    pub trait Sealed {}

    impl Sealed for super::AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_> {}

    impl Sealed for crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'_> {}

    impl Sealed for crate::memory::mapping_lease::PreparedUnpublishedPidAttachPairReadWitnessV1<'_> {}
}

pub(crate) trait AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
>: aarch_protected_endpoint_mapping_revalidation_authority_sealed_v1::Sealed
{
    fn protected_endpoint_mapping_resident_with_authority_exact(
        &self,
        architecture_owner: &ArchitectureOwner,
        expected: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    ) -> bool;
}

impl
    AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<
        CommittedUnpublishedUserMappingsV1,
    > for AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_>
{
    fn protected_endpoint_mapping_resident_with_authority_exact(
        &self,
        architecture_owner: &CommittedUnpublishedUserMappingsV1,
        expected: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    ) -> bool {
        let target = expected.target();
        let Some(index) = self
            .identities
            .iter()
            .position(|identity| *identity == target)
        else {
            return false;
        };
        // The retained MappingLease effects must remain exact while the
        // BootInfo descriptor pair is installed but not yet detached into
        // the endpoint binding.  `revalidate_pair_exact` is the earlier
        // draft-state check and deliberately requires both BootInfo L3 tables
        // to be empty; using it here would reject the valid sealed transient
        // that this authority exists to bind.
        self.revalidate_effect_custody_exact()
            && architecture_owner.spec == expected
            && architecture_owner.full_pid == target.full_pid()
            && architecture_owner.root == target.root()
            && architecture_owner.root_generation == target.root_generation()
            && self.contexts[index].tables() == architecture_owner.tables
            && self.contexts[index].root_phys() == architecture_owner.root
            && self.contexts[index].root_allocation_generation()
                == architecture_owner.root_generation
            && architecture_owner.protected_endpoint_spec_is_exact_with_mutation(&self.mutation)
    }
}

impl
    AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<
        CommittedUnpublishedUserMappingsV1,
    > for crate::memory::mapping_lease::PreparedUnpublishedPidAttachPairReadWitnessV1<'_>
{
    fn protected_endpoint_mapping_resident_with_authority_exact(
        &self,
        architecture_owner: &CommittedUnpublishedUserMappingsV1,
        expected: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    ) -> bool {
        let target = expected.target();
        architecture_owner.spec == expected
            && architecture_owner.full_pid == target.full_pid()
            && architecture_owner.root == target.root()
            && architecture_owner.root_generation == target.root_generation()
            && architecture_owner
                .protected_endpoint_spec_is_exact_with_prepared_pair_read_witness(self)
    }
}

impl
    AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<
        CommittedUnpublishedUserMappingsV1,
    > for crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'_>
{
    fn protected_endpoint_mapping_resident_with_authority_exact(
        &self,
        architecture_owner: &CommittedUnpublishedUserMappingsV1,
        expected: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    ) -> bool {
        let target = expected.target();
        architecture_owner.spec == expected
            && architecture_owner.full_pid == target.full_pid()
            && architecture_owner.root == target.root()
            && architecture_owner.root_generation == target.root_generation()
            && architecture_owner
                .protected_endpoint_spec_is_exact_with_hidden_pair_read_witness(self)
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the private AArch64 journal-ready foundation retains this N=2 authority while the combined compositor origin remains caller-zero"
    )
)]
fn prepare_aarch_protected_endpoint_bootinfo_pair_mutation_authority_exact_v1<'owners>(
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    state: AarchProtectedEndpointBootInfoPairAuthorityStateV1,
) -> Result<AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners>, MappingLeaseKernelError>
{
    let [first_owner, second_owner] = owners;
    let observations = [
        first_owner.protected_endpoint_bootinfo_draft_observation_v1(),
        second_owner.protected_endpoint_bootinfo_draft_observation_v1(),
    ];
    let input_is_exact = match state {
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::Draft => {
            aarch_protected_endpoint_bootinfo_pair_observations_are_exact_v1(
                identities,
                observations,
            )
        }
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback => {
            aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(identities)
                && aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(
                    first_owner,
                    identities[0],
                )
                && aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(
                    second_owner,
                    identities[1],
                )
        }
    };
    if !input_is_exact {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let roots = [
        observations[0].tables.l0_phys,
        observations[1].tables.l0_phys,
    ];
    let mutation =
        crate::memory::mapping_lease::acquire_deferred_mutation_batch_guard_for_roots_exact_v1(
            roots,
        )?;
    let observations_under_guard = [
        first_owner.protected_endpoint_bootinfo_draft_observation_v1(),
        second_owner.protected_endpoint_bootinfo_draft_observation_v1(),
    ];
    let under_guard_is_exact = match state {
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::Draft => {
            observations_under_guard == observations
        }
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback => {
            aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(first_owner, identities[0])
                && aarch_protected_endpoint_detached_bootinfo_owner_is_exact_v1(
                    second_owner,
                    identities[1],
                )
        }
    };
    if !under_guard_is_exact || !mutation.revalidate_exact(roots) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let [Some(first_context), Some(second_context)] = observations.map(|observation| unsafe {
        AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
            observation.tables,
        )
    }) else {
        return Err(MappingLeaseKernelError::Busy);
    };
    let authority = AarchProtectedEndpointBootInfoPairMutationAuthorityV1 {
        mutation,
        identities,
        contexts: [first_context, second_context],
        owners: [first_owner, second_owner],
        state,
        _not_send_sync: PhantomData,
    };
    let authority_is_exact = match state {
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::Draft => {
            authority.revalidate_pair_exact(identities)
        }
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback => {
            authority.revalidate_detached_rollback_custody_exact()
        }
    };
    if !authority_is_exact {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(authority)
}

/// Exact mutation exclusion used only after both sealed BootInfo owners have
/// been detached from their unpublished roots.
///
/// This is deliberately distinct from the draft authority above: it accepts
/// only the sealed/detached state and therefore cannot become a second write
/// or seal origin.
#[must_use = "detached pair rollback authority must be retained through every reverse effect"]
struct AarchProtectedEndpointBootInfoPairRollbackAuthorityV1<'owners> {
    mutation: crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    contexts: [AddressSpaceMutationContext; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    _not_send_sync: PhantomData<*mut ()>,
}

impl AarchProtectedEndpointBootInfoPairRollbackAuthorityV1<'_> {
    fn revalidate_detached_custody_exact(&self) -> bool {
        aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(self.identities)
            && self
                .mutation
                .revalidate_exact([self.identities[0].root(), self.identities[1].root()])
            && self
                .contexts
                .iter()
                .zip(self.owners.iter())
                .zip(self.identities)
                .all(|((context, owner), identity)| {
                    owner.state == UnpublishedUserPageTablesStateV1::Allocated
                        && owner.bootinfo_detached
                        && owner.bootinfo_identity.is_none()
                        && owner.bootinfo_full_pid == 0
                        && owner.bootinfo_page_count == 0
                        && owner.bootinfo_content_len == 0
                        && owner.bootinfo_content_digest.is_zero()
                        && owner.bootinfo_mapping_receipt_digest.is_zero()
                        && owner.bootinfo_shootdown_sequence == 0
                        && owner.bootinfo_seal.is_none()
                        && owner.tables.l0_phys == identity.root()
                        && owner.allocation_identities[0].generation() == identity.root_generation()
                        && owner.detached_translation_hierarchy_is_current_exact_v1()
                        && context.tables() == owner.tables
                        && context.root_phys() == identity.root()
                        && context.root_allocation_generation() == identity.root_generation()
                        && context.allocation_seal_is_current()
                })
    }
}

fn prepare_aarch_protected_endpoint_bootinfo_pair_rollback_authority_exact_v1<'owners>(
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<AarchProtectedEndpointBootInfoPairRollbackAuthorityV1<'owners>, MappingLeaseKernelError>
{
    let authority = prepare_aarch_protected_endpoint_bootinfo_pair_mutation_authority_exact_v1(
        identities,
        owners,
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback,
    )?;
    let AarchProtectedEndpointBootInfoPairMutationAuthorityV1 {
        mutation,
        identities,
        contexts,
        owners,
        state,
        _not_send_sync: _,
    } = authority;
    if state != AarchProtectedEndpointBootInfoPairAuthorityStateV1::DetachedRollback {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let authority = AarchProtectedEndpointBootInfoPairRollbackAuthorityV1 {
        mutation,
        identities,
        contexts,
        owners,
        _not_send_sync: PhantomData,
    };
    if !authority.revalidate_detached_custody_exact() {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(authority)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchProtectedEndpointBootInfoPairPreflightRejectV1 {
    InvalidIdentity,
    InvalidMetadata,
    MutationAuthority(MappingLeaseKernelError),
    ParticipantWrite {
        ordinal: u8,
        reason: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    },
    DescriptorJournal {
        ordinal: u8,
        reason: MappingLeaseKernelError,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchProtectedEndpointBootInfoPairSuffixRejectV1 {
    ParticipantWrite {
        ordinal: u8,
        reason: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    },
    DescriptorInstall {
        ordinal: u8,
        leaf_index: u16,
    },
    Seal {
        ordinal: u8,
        reason: crate::proc::bootinfo_seal::BootInfoSealRejectV1,
    },
    EndpointBinding,
}

#[derive(Clone, Copy)]
struct AarchProtectedEndpointBootInfoPreparedSealV1 {
    seal_identity: UnpublishedBootInfoSealIdentityV1,
    seal: crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AarchProtectedEndpointBootInfoLeafDescriptorJournalEntryV1 {
    va: u64,
    l3_index: u16,
    before: u64,
    after: u64,
}

/// Mutation-zero reservation of the exact dedicated BootInfo L3 identity and
/// every 4 KiB leaf descriptor that one participant will later install.
///
/// The parent descriptor is observation only: this path never publishes or
/// replaces an L3 table. The retained page-table owner keeps both exact table
/// allocations live while the pair batch authority excludes root mutation.
struct AarchProtectedEndpointBootInfoDescriptorJournalV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    storage_identity: AllocationIdentityV1,
    l2_bootinfo_identity: AllocationIdentityV1,
    l3_bootinfo_identity: AllocationIdentityV1,
    l3_parent_index: u16,
    l3_parent_descriptor: u64,
    leaves: Vec<AarchProtectedEndpointBootInfoLeafDescriptorJournalEntryV1>,
}

impl AarchProtectedEndpointBootInfoDescriptorJournalV1 {
    fn revalidate_exact(
        &self,
        authority: &AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_>,
        ordinal: usize,
        storage_identity: AllocationIdentityV1,
    ) -> bool {
        self.revalidate_state_exact(authority, ordinal, storage_identity, false)
    }

    fn revalidate_installed_exact(
        &self,
        authority: &AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_>,
        ordinal: usize,
        storage_identity: AllocationIdentityV1,
    ) -> bool {
        self.revalidate_state_exact(authority, ordinal, storage_identity, true)
    }

    fn revalidate_state_exact(
        &self,
        authority: &AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_>,
        ordinal: usize,
        storage_identity: AllocationIdentityV1,
        installed: bool,
    ) -> bool {
        let Some(identity) = authority.identities.get(ordinal).copied() else {
            return false;
        };
        let Some(owner) = authority.owners.get(ordinal) else {
            return false;
        };
        let Ok(page_count) = u32::try_from(self.leaves.len()) else {
            return false;
        };
        let Some(byte_len) = u64::from(page_count).checked_mul(4096) else {
            return false;
        };
        if self.generation_identity != identity
            || self.storage_identity != storage_identity
            || page_count == 0
            || exact_bootinfo_page_count_v1(byte_len as usize) != Some(page_count)
            || owner.allocation_identities[6] != self.l2_bootinfo_identity
            || owner.allocation_identities[7] != self.l3_bootinfo_identity
            || !authority.revalidate_effect_custody_exact()
            || !translation_table_identity_seal_is_current(&[
                self.l2_bootinfo_identity,
                self.l3_bootinfo_identity,
            ])
            || observe_user_block_allocation(storage_identity.physical_start())
                .is_none_or(|witness| witness.identity() != storage_identity)
            || (!installed && !authority.permits_virtual_mutation(identity, BOOTINFO_UVA, byte_len))
            || (installed
                && !authority.contexts[ordinal].permits_virtual_mutation(
                    &authority.mutation,
                    BOOTINFO_UVA,
                    byte_len,
                ))
        {
            return false;
        }
        let l3_parent_index = ((BOOTINFO_UVA >> 21) & 0x1ff) as usize;
        if usize::from(self.l3_parent_index) != l3_parent_index {
            return false;
        }
        let l2_bootinfo =
            table_const_ptr_from_phys(PhysAddr::new(self.l2_bootinfo_identity.physical_start()));
        let observed_parent = unsafe { (*l2_bootinfo).0[l3_parent_index] };
        if observed_parent != self.l3_parent_descriptor
            || table_phys_from_desc(observed_parent).map(PhysAddr::as_u64)
                != Some(self.l3_bootinfo_identity.physical_start())
        {
            return false;
        }
        let l3_bootinfo =
            table_const_ptr_from_phys(PhysAddr::new(self.l3_bootinfo_identity.physical_start()));
        let leaf_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        let entries_are_exact =
            self.leaves
                .iter()
                .copied()
                .enumerate()
                .all(|(page_index, entry)| {
                    let Some(va) = BOOTINFO_UVA.checked_add(page_index as u64 * 4096) else {
                        return false;
                    };
                    let descriptor_index = leaf_base + page_index;
                    entry.va == va
                        && usize::from(entry.l3_index) == descriptor_index
                        && entry.before == 0
                        && entry.after & 0b11 == PAGE
                        && entry.after & AP_USER_RO == AP_USER_RO
                        && entry.after & UXN_PXN == UXN_PXN
                        && bootinfo_leaf_descriptor_v1(storage_identity, page_index as u32)
                            == Some(entry.after)
                });
        entries_are_exact
            && (0..512usize).all(|index| {
                let expected =
                    if installed && index >= leaf_base && index < leaf_base + self.leaves.len() {
                        self.leaves[index - leaf_base].after
                    } else {
                        0
                    };
                unsafe { (*l3_bootinfo).0[index] == expected }
            })
    }

    fn revalidate_rollback_state_exact(
        &self,
        authority: &AarchProtectedEndpointBootInfoPairRollbackAuthorityV1<'_>,
        ordinal: usize,
        storage_identity: AllocationIdentityV1,
        installed: bool,
    ) -> bool {
        let Some(identity) = authority.identities.get(ordinal).copied() else {
            return false;
        };
        let Some(owner) = authority.owners.get(ordinal) else {
            return false;
        };
        let Ok(page_count) = u32::try_from(self.leaves.len()) else {
            return false;
        };
        let Some(byte_len) = u64::from(page_count).checked_mul(4096) else {
            return false;
        };
        if self.generation_identity != identity
            || self.storage_identity != storage_identity
            || page_count == 0
            || exact_bootinfo_page_count_v1(byte_len as usize) != Some(page_count)
            || owner.allocation_identities[6] != self.l2_bootinfo_identity
            || owner.allocation_identities[7] != self.l3_bootinfo_identity
            || !authority.revalidate_detached_custody_exact()
            || !translation_table_identity_seal_is_current(&[
                self.l2_bootinfo_identity,
                self.l3_bootinfo_identity,
            ])
            || observe_user_block_allocation(storage_identity.physical_start())
                .is_none_or(|witness| witness.identity() != storage_identity)
            || !authority.contexts[ordinal].permits_virtual_mutation(
                &authority.mutation,
                BOOTINFO_UVA,
                byte_len,
            )
        {
            return false;
        }
        let l3_parent_index = ((BOOTINFO_UVA >> 21) & 0x1ff) as usize;
        if usize::from(self.l3_parent_index) != l3_parent_index {
            return false;
        }
        let l2_bootinfo =
            table_const_ptr_from_phys(PhysAddr::new(self.l2_bootinfo_identity.physical_start()));
        let observed_parent = unsafe { (*l2_bootinfo).0[l3_parent_index] };
        if observed_parent != self.l3_parent_descriptor
            || table_phys_from_desc(observed_parent).map(PhysAddr::as_u64)
                != Some(self.l3_bootinfo_identity.physical_start())
        {
            return false;
        }
        let l3_bootinfo =
            table_const_ptr_from_phys(PhysAddr::new(self.l3_bootinfo_identity.physical_start()));
        let leaf_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        let entries_are_exact =
            self.leaves
                .iter()
                .copied()
                .enumerate()
                .all(|(page_index, entry)| {
                    let Some(va) = BOOTINFO_UVA.checked_add(page_index as u64 * 4096) else {
                        return false;
                    };
                    let descriptor_index = leaf_base + page_index;
                    entry.va == va
                        && usize::from(entry.l3_index) == descriptor_index
                        && entry.before == 0
                        && entry.after & 0b11 == PAGE
                        && entry.after & AP_USER_RO == AP_USER_RO
                        && entry.after & UXN_PXN == UXN_PXN
                        && bootinfo_leaf_descriptor_v1(storage_identity, page_index as u32)
                            == Some(entry.after)
                });
        entries_are_exact
            && (0..512usize).all(|index| {
                let expected =
                    if installed && index >= leaf_base && index < leaf_base + self.leaves.len() {
                        self.leaves[index - leaf_base].after
                    } else {
                        0
                    };
                unsafe { (*l3_bootinfo).0[index] == expected }
            })
    }
}

/// Private mutation-zero AArch64 pair journal core.
///
/// Both rendered BootInfo preimages and both exact L3/leaf journals are
/// allocation-complete before this value is constructed. It retains mutable
/// custody of both page-table owners and both BootInfo allocations behind one
/// exact N=2 MappingLease authority.
///
/// This value consumes only endpoint-derived preapply projection; it does not
/// retain the by-value endpoint prepared owner and therefore is deliberately
/// not an apply-ready combined compositor. No partial apply surface is exposed.
#[must_use = "the journal core must be wrapped with endpoint custody before any apply state exists"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 journal core private to its endpoint-bound JournalReady wrapper"
    )
)]
struct AarchProtectedEndpointBootInfoPairJournalCoreV1<'owners> {
    authority: AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners>,
    storages:
        Option<[UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1]>,
    writes: [AarchPreparedProtectedEndpointBootInfoWriteV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    descriptor_journals: [AarchProtectedEndpointBootInfoDescriptorJournalV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 journal core private to its endpoint-bound JournalReady wrapper"
    )
)]
impl AarchProtectedEndpointBootInfoPairJournalCoreV1<'_> {
    fn revalidate_journal_ready_exact(&self) -> bool {
        let Some(storages) = self.storages.as_ref() else {
            return false;
        };
        let identities = self.authority.identities;
        self.authority.revalidate_pair_exact(identities)
            && (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                self.authority.owners[ordinal]
                    .revalidate_protected_endpoint_bootinfo_preimage_exact_v1(
                        identities[ordinal],
                        &storages[ordinal],
                        &self.writes[ordinal],
                    )
                    .is_ok()
                    && storages[ordinal]
                        .identity()
                        .is_some_and(|storage_identity| {
                            self.descriptor_journals[ordinal].revalidate_exact(
                                &self.authority,
                                ordinal,
                                storage_identity,
                            )
                        })
            })
    }

    fn apply_pair_bytes_exact(
        &mut self,
    ) -> Result<
        [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        AarchProtectedEndpointBootInfoPairSuffixRejectV1,
    > {
        if !self.revalidate_journal_ready_exact() {
            return Err(
                AarchProtectedEndpointBootInfoPairSuffixRejectV1::ParticipantWrite {
                    ordinal: 0,
                    reason: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1::ContentChanged,
                },
            );
        }
        let storages = self
            .storages
            .as_mut()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let first =
            match storages[0].apply_protected_endpoint_write_borrowed_exact_v1(&self.writes[0]) {
                Ok(receipt) => receipt,
                Err(reason) => {
                    return Err(
                        AarchProtectedEndpointBootInfoPairSuffixRejectV1::ParticipantWrite {
                            ordinal: 0,
                            reason,
                        },
                    );
                }
            };
        let second = match storages[1]
            .apply_protected_endpoint_write_borrowed_exact_v1(&self.writes[1])
        {
            Ok(receipt) => receipt,
            Err(reason) => {
                storages[0].rollback_protected_endpoint_write_borrowed_infallible(&self.writes[0]);
                return Err(
                    AarchProtectedEndpointBootInfoPairSuffixRejectV1::ParticipantWrite {
                        ordinal: 1,
                        reason,
                    },
                );
            }
        };
        Ok([first, second])
    }

    fn revalidate_pair_applied_exact(
        &self,
        receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) -> bool {
        let Some(storages) = self.storages.as_ref() else {
            return false;
        };
        self.authority
            .revalidate_pair_exact(self.authority.identities)
            && (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                let Some(storage_identity) = storages[ordinal].identity() else {
                    return false;
                };
                if storage_identity != self.writes[ordinal].allocation_identity
                    || !self.descriptor_journals[ordinal].revalidate_exact(
                        &self.authority,
                        ordinal,
                        storage_identity,
                    )
                {
                    return false;
                }
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        phys_to_virt(storage_identity.physical_start()) as *const u8,
                        self.writes[ordinal].rendered.content_len(),
                    )
                };
                self.writes[ordinal].rendered.verify_readback_exact(bytes)
                    == Some(receipts[ordinal])
                    && self.writes[ordinal].rendered.receipt() == receipts[ordinal]
            })
    }

    fn rollback_pair_bytes_infallible(&mut self) {
        let storages = self
            .storages
            .as_mut()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        for ordinal in (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).rev() {
            storages[ordinal]
                .rollback_protected_endpoint_write_borrowed_infallible(&self.writes[ordinal]);
        }
        if !self.revalidate_journal_ready_exact() {
            paging_post_effect_ack_fail_stop();
        }
    }

    fn descriptor_atomic_exact(
        journal: &AarchProtectedEndpointBootInfoDescriptorJournalV1,
        entry: AarchProtectedEndpointBootInfoLeafDescriptorJournalEntryV1,
    ) -> &'static AtomicU64 {
        let l3 = table_ptr_from_phys(PhysAddr::new(journal.l3_bootinfo_identity.physical_start()));
        unsafe { &*core::ptr::addr_of!((*l3).0[usize::from(entry.l3_index)]).cast::<AtomicU64>() }
    }

    fn rollback_descriptor_prefixes_infallible(
        &self,
        installed: [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) {
        for ordinal in (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).rev() {
            let journal = &self.descriptor_journals[ordinal];
            for leaf_index in (0..installed[ordinal]).rev() {
                let entry = journal.leaves[leaf_index];
                let descriptor = Self::descriptor_atomic_exact(journal, entry);
                if !compare_exchange_descriptor(descriptor, entry.after, entry.before) {
                    paging_post_effect_ack_fail_stop();
                }
            }
        }
        if installed.into_iter().any(|count| count != 0) {
            let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
            if !completion.is_complete() {
                paging_post_effect_ack_fail_stop();
            }
        }
        if !self
            .authority
            .revalidate_pair_exact(self.authority.identities)
            || (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).any(|ordinal| {
                !self.descriptor_journals[ordinal].revalidate_exact(
                    &self.authority,
                    ordinal,
                    self.descriptor_journals[ordinal].storage_identity,
                )
            })
        {
            paging_post_effect_ack_fail_stop();
        }
    }

    fn install_pair_descriptors_exact(
        &self,
    ) -> Result<InnerShareableTlbShootdownReceiptV1, AarchProtectedEndpointBootInfoPairSuffixRejectV1>
    {
        let mut installed = [0usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1];
        for ordinal in 0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1 {
            let journal = &self.descriptor_journals[ordinal];
            for (leaf_index, entry) in journal.leaves.iter().copied().enumerate() {
                let descriptor = Self::descriptor_atomic_exact(journal, entry);
                if !compare_exchange_descriptor(descriptor, entry.before, entry.after) {
                    self.rollback_descriptor_prefixes_infallible(installed);
                    return Err(
                        AarchProtectedEndpointBootInfoPairSuffixRejectV1::DescriptorInstall {
                            ordinal: ordinal as u8,
                            leaf_index: u16::try_from(leaf_index)
                                .unwrap_or_else(|_| paging_post_effect_ack_fail_stop()),
                        },
                    );
                }
                installed[ordinal] += 1;
            }
        }
        let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if !completion.is_complete() {
            paging_post_effect_ack_fail_stop();
        }
        Ok(completion)
    }

    fn revalidate_pair_installed_exact(
        &self,
        receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) -> bool {
        let Some(storages) = self.storages.as_ref() else {
            return false;
        };
        self.authority.revalidate_effect_custody_exact()
            && (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                let Some(storage_identity) = storages[ordinal].identity() else {
                    return false;
                };
                if !self.descriptor_journals[ordinal].revalidate_installed_exact(
                    &self.authority,
                    ordinal,
                    storage_identity,
                ) {
                    return false;
                }
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        phys_to_virt(storage_identity.physical_start()) as *const u8,
                        self.writes[ordinal].rendered.content_len(),
                    )
                };
                self.writes[ordinal].rendered.verify_readback_exact(bytes)
                    == Some(receipts[ordinal])
            })
    }

    fn prepare_one_seal_exact(
        &self,
        ordinal: usize,
        receipt: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1,
        completion: InnerShareableTlbShootdownReceiptV1,
    ) -> Result<
        AarchProtectedEndpointBootInfoPreparedSealV1,
        AarchProtectedEndpointBootInfoPairSuffixRejectV1,
    > {
        use crate::proc::bootinfo_seal::BootInfoSealReceiptV1;

        let storages = self
            .storages
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let storage_identity = storages[ordinal]
            .identity()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let identity = self.authority.identities[ordinal];
        let content_len = self.writes[ordinal].rendered.content_len();
        let page_count = u32::try_from(self.descriptor_journals[ordinal].leaves.len())
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        let content_digest = bootinfo_content_digest_for_identity_v1(storage_identity, content_len)
            .map_err(
                |reason| AarchProtectedEndpointBootInfoPairSuffixRejectV1::Seal {
                    ordinal: ordinal as u8,
                    reason,
                },
            )?;
        if receipt != self.writes[ordinal].rendered.receipt()
            || content_digest != receipt.post_content_digest()
        {
            return Err(AarchProtectedEndpointBootInfoPairSuffixRejectV1::Seal {
                ordinal: ordinal as u8,
                reason: crate::proc::bootinfo_seal::BootInfoSealRejectV1::DigestMismatch,
            });
        }
        let mapping_receipt_digest = exact_bootinfo_mapping_receipt_digest_v1(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            storage_identity,
            page_count,
            content_digest,
            completion.sequence(),
        );
        let seal = BootInfoSealReceiptV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            BOOTINFO_UVA,
            page_count,
            content_digest,
            mapping_receipt_digest,
            completion.sequence(),
        )
        .map_err(
            |reason| AarchProtectedEndpointBootInfoPairSuffixRejectV1::Seal {
                ordinal: ordinal as u8,
                reason,
            },
        )?;
        Ok(AarchProtectedEndpointBootInfoPreparedSealV1 {
            seal_identity: UnpublishedBootInfoSealIdentityV1 {
                full_pid: identity.full_pid(),
                root: identity.root(),
                root_generation: identity.root_generation(),
                page_count,
                content_digest,
                mapping_receipt_digest,
                shootdown_sequence: completion.sequence(),
            },
            seal,
        })
    }

    fn prepare_pair_seals_exact(
        &self,
        receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        completion: InnerShareableTlbShootdownReceiptV1,
    ) -> Result<
        [AarchProtectedEndpointBootInfoPreparedSealV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        AarchProtectedEndpointBootInfoPairSuffixRejectV1,
    > {
        if !self.revalidate_pair_installed_exact(receipts) {
            return Err(AarchProtectedEndpointBootInfoPairSuffixRejectV1::Seal {
                ordinal: 0,
                reason: crate::proc::bootinfo_seal::BootInfoSealRejectV1::MappingMismatch,
            });
        }
        Ok([
            self.prepare_one_seal_exact(0, receipts[0], completion)?,
            self.prepare_one_seal_exact(1, receipts[1], completion)?,
        ])
    }

    fn take_pair_seal_sources_infallible(
        &mut self,
        prepared: [AarchProtectedEndpointBootInfoPreparedSealV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) -> [UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        let storages = self
            .storages
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let [first_storage, second_storage] = storages;
        let first_identity = first_storage.consume_into_sealed_generation();
        let second_identity = second_storage.consume_into_sealed_generation();
        if first_identity != self.descriptor_journals[0].storage_identity
            || second_identity != self.descriptor_journals[1].storage_identity
        {
            paging_post_effect_ack_fail_stop();
        }
        [
            UnpublishedBootInfoSealOwnerV1 {
                seal_identity: prepared[0].seal_identity,
                allocation_identity: first_identity,
                content_len: self.writes[0].rendered.content_len(),
                seal: prepared[0].seal,
                active: true,
            },
            UnpublishedBootInfoSealOwnerV1 {
                seal_identity: prepared[1].seal_identity,
                allocation_identity: second_identity,
                content_len: self.writes[1].rendered.content_len(),
                seal: prepared[1].seal,
                active: true,
            },
        ]
    }

    fn rollback_pair_bytes_from_sources_infallible(
        &self,
        sources: &[UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) {
        for ordinal in (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).rev() {
            sources[ordinal]
                .rollback_protected_endpoint_write_borrowed_infallible(&self.writes[ordinal]);
        }
    }

    fn revalidate_pair_sealed_exact(
        &self,
        sources: &[UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) -> bool {
        self.storages.is_none()
            && self.authority.revalidate_effect_custody_exact()
            && (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                let source = &sources[ordinal];
                let seal_identity = source.seal_identity;
                source.active
                    && source.allocation_identity
                        == self.descriptor_journals[ordinal].storage_identity
                    && source.content_len == self.writes[ordinal].rendered.content_len()
                    && seal_identity.full_pid == self.authority.identities[ordinal].full_pid()
                    && seal_identity.root == self.authority.identities[ordinal].root()
                    && seal_identity.root_generation
                        == self.authority.identities[ordinal].root_generation()
                    && seal_identity.content_digest == receipts[ordinal].post_content_digest()
                    && self.descriptor_journals[ordinal].revalidate_installed_exact(
                        &self.authority,
                        ordinal,
                        source.allocation_identity,
                    )
                    && source.seal.matches_exact(
                        seal_identity.full_pid,
                        seal_identity.root,
                        seal_identity.root_generation,
                        BOOTINFO_UVA,
                        seal_identity.page_count,
                        seal_identity.content_digest,
                        seal_identity.mapping_receipt_digest,
                        seal_identity.shootdown_sequence,
                    )
            })
    }

    fn full_descriptor_counts(&self) -> [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        [
            self.descriptor_journals[0].leaves.len(),
            self.descriptor_journals[1].leaves.len(),
        ]
    }

    fn restore_pair_storages_from_sources_infallible(
        &mut self,
        sources: [UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) {
        if self.storages.is_some() {
            core::mem::forget(sources);
            paging_post_effect_ack_fail_stop();
        }
        let [first, second] = sources;
        self.storages = Some([
            first.into_unpublished_bootinfo_storage_infallible(),
            second.into_unpublished_bootinfo_storage_infallible(),
        ]);
    }

    fn take_storages_infallible(
        &mut self,
    ) -> [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        self.storages
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
    }
}

fn prepare_aarch_protected_endpoint_bootinfo_descriptor_journal_exact_v1(
    authority: &AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'_>,
    ordinal: usize,
    storage_identity: AllocationIdentityV1,
    page_count: u32,
    mut leaves: Vec<AarchProtectedEndpointBootInfoLeafDescriptorJournalEntryV1>,
) -> Result<AarchProtectedEndpointBootInfoDescriptorJournalV1, MappingLeaseKernelError> {
    let Some(identity) = authority.identities.get(ordinal).copied() else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    let Some(owner) = authority.owners.get(ordinal) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    let byte_len = u64::from(page_count)
        .checked_mul(4096)
        .ok_or(MappingLeaseKernelError::Invalid)?;
    if page_count == 0
        || leaves.capacity() < page_count as usize
        || !leaves.is_empty()
        || !owner.exact_hierarchy_is_current()
        || observe_user_block_allocation(storage_identity.physical_start())
            .is_none_or(|witness| witness.identity() != storage_identity)
        || !authority.permits_virtual_mutation(identity, BOOTINFO_UVA, byte_len)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l2_bootinfo_identity = owner.allocation_identities[6];
    let l3_bootinfo_identity = owner.allocation_identities[7];
    if !translation_table_identity_seal_is_current(&[l2_bootinfo_identity, l3_bootinfo_identity]) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l3_parent_index = ((BOOTINFO_UVA >> 21) & 0x1ff) as usize;
    let l2_bootinfo =
        table_const_ptr_from_phys(PhysAddr::new(l2_bootinfo_identity.physical_start()));
    let l3_parent_descriptor = unsafe { (*l2_bootinfo).0[l3_parent_index] };
    if table_phys_from_desc(l3_parent_descriptor).map(PhysAddr::as_u64)
        != Some(l3_bootinfo_identity.physical_start())
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l3_bootinfo =
        table_const_ptr_from_phys(PhysAddr::new(l3_bootinfo_identity.physical_start()));
    if (0..512usize).any(|index| unsafe { (*l3_bootinfo).0[index] } != 0) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let leaf_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
    if leaf_base
        .checked_add(page_count as usize)
        .is_none_or(|end| end > 512)
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    for page_index in 0..page_count {
        let index = leaf_base + page_index as usize;
        let va = BOOTINFO_UVA
            .checked_add(u64::from(page_index) * 4096)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let after = bootinfo_leaf_descriptor_v1(storage_identity, page_index)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        leaves.push(AarchProtectedEndpointBootInfoLeafDescriptorJournalEntryV1 {
            va,
            l3_index: u16::try_from(index).map_err(|_| MappingLeaseKernelError::Invalid)?,
            before: 0,
            after,
        });
    }
    let journal = AarchProtectedEndpointBootInfoDescriptorJournalV1 {
        generation_identity: identity,
        storage_identity,
        l2_bootinfo_identity,
        l3_bootinfo_identity,
        l3_parent_index: u16::try_from(l3_parent_index)
            .map_err(|_| MappingLeaseKernelError::Invalid)?,
        l3_parent_descriptor,
        leaves,
    };
    if !journal.revalidate_exact(authority, ordinal, storage_identity) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(journal)
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 journal core private to its endpoint-bound JournalReady wrapper"
    )
)]
fn prepare_aarch_protected_endpoint_bootinfo_pair_journal_core_exact_v1<'owners>(
    preapply: crate::protected_endpoint::ProtectedEndpointBootInfoPairPreapplyV1,
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    storages: [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    content_lens: [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<
    AarchProtectedEndpointBootInfoPairJournalCoreV1<'owners>,
    (
        AarchProtectedEndpointBootInfoPairPreflightRejectV1,
        [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ),
> {
    let participant_writes = preapply.participant_writes_exact();
    let identities = [participant_writes[0].0, participant_writes[1].0];
    if !aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(identities)
        || participant_writes[0].1.full_pid() != identities[0].full_pid()
        || participant_writes[1].1.full_pid() != identities[1].full_pid()
    {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            storages,
        ));
    }
    let [Some(first_page_count), Some(second_page_count)] =
        content_lens.map(exact_bootinfo_page_count_v1)
    else {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidMetadata,
            storages,
        ));
    };
    let [first_owner, second_owner] = owners;
    let first_storage = &storages[0];
    let second_storage = &storages[1];
    let [Some(first_storage_identity), Some(second_storage_identity)] =
        [first_storage.identity(), second_storage.identity()]
    else {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            storages,
        ));
    };
    if first_storage_identity == second_storage_identity
        || first_storage_identity.physical_start() == second_storage_identity.physical_start()
    {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            storages,
        ));
    }

    let first_write = match first_owner.prepare_protected_endpoint_bootinfo_write_exact_v1(
        identities[0],
        first_storage,
        content_lens[0],
        participant_writes[0].1,
    ) {
        Ok(write) => write,
        Err(reason) => {
            return Err((
                AarchProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantWrite {
                    ordinal: 0,
                    reason,
                },
                storages,
            ));
        }
    };
    let second_write = match second_owner.prepare_protected_endpoint_bootinfo_write_exact_v1(
        identities[1],
        second_storage,
        content_lens[1],
        participant_writes[1].1,
    ) {
        Ok(write) => write,
        Err(reason) => {
            return Err((
                AarchProtectedEndpointBootInfoPairPreflightRejectV1::ParticipantWrite {
                    ordinal: 1,
                    reason,
                },
                storages,
            ));
        }
    };

    let mut first_leaves = Vec::new();
    if first_leaves
        .try_reserve_exact(first_page_count as usize)
        .is_err()
    {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::DescriptorJournal {
                ordinal: 0,
                reason: MappingLeaseKernelError::NoMemory,
            },
            storages,
        ));
    }
    let mut second_leaves = Vec::new();
    if second_leaves
        .try_reserve_exact(second_page_count as usize)
        .is_err()
    {
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::DescriptorJournal {
                ordinal: 1,
                reason: MappingLeaseKernelError::NoMemory,
            },
            storages,
        ));
    }

    let authority = match prepare_aarch_protected_endpoint_bootinfo_pair_mutation_authority_exact_v1(
        identities,
        [first_owner, second_owner],
        AarchProtectedEndpointBootInfoPairAuthorityStateV1::Draft,
    ) {
        Ok(authority) => authority,
        Err(reason) => {
            return Err((
                AarchProtectedEndpointBootInfoPairPreflightRejectV1::MutationAuthority(reason),
                storages,
            ));
        }
    };
    let first_journal = match prepare_aarch_protected_endpoint_bootinfo_descriptor_journal_exact_v1(
        &authority,
        0,
        first_storage_identity,
        first_page_count,
        first_leaves,
    ) {
        Ok(journal) => journal,
        Err(reason) => {
            drop(authority);
            return Err((
                AarchProtectedEndpointBootInfoPairPreflightRejectV1::DescriptorJournal {
                    ordinal: 0,
                    reason,
                },
                storages,
            ));
        }
    };
    let second_journal = match prepare_aarch_protected_endpoint_bootinfo_descriptor_journal_exact_v1(
        &authority,
        1,
        second_storage_identity,
        second_page_count,
        second_leaves,
    ) {
        Ok(journal) => journal,
        Err(reason) => {
            drop(first_journal);
            drop(authority);
            return Err((
                AarchProtectedEndpointBootInfoPairPreflightRejectV1::DescriptorJournal {
                    ordinal: 1,
                    reason,
                },
                storages,
            ));
        }
    };
    let mut prepared = AarchProtectedEndpointBootInfoPairJournalCoreV1 {
        authority,
        storages: Some(storages),
        writes: [first_write, second_write],
        descriptor_journals: [first_journal, second_journal],
    };
    if !prepared.revalidate_journal_ready_exact() {
        let storages = prepared.take_storages_infallible();
        drop(prepared);
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            storages,
        ));
    }
    Ok(prepared)
}

/// Apply-gated AArch64 pair custody.
///
/// The private core owns both BootInfo allocation owners by value and borrows
/// both page-table owners behind one exact N=2 authority. No byte has changed.
#[must_use = "endpoint and participant journals must advance or roll back in one order"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the endpoint-bound AArch64 JournalReady origin caller-zero until the pair apply suffix exists"
    )
)]
struct AarchProtectedEndpointBootInfoPairJournalReadyV1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    journal: Option<AarchProtectedEndpointBootInfoPairJournalCoreV1<'owners>>,
    terminal: bool,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the endpoint-bound AArch64 JournalReady origin caller-zero until the pair apply suffix exists"
    )
)]
impl<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> AarchProtectedEndpointBootInfoPairJournalReadyV1<'owners, ArchitectureOwner, ExtentOwner>
{
    fn rollback_endpoint_first_infallible(
        mut self,
    ) -> [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        let mut journal = self
            .journal
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let storages = journal.take_storages_infallible();
        drop(journal);
        self.endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_endpoint_first_infallible();
        self.terminal = true;
        storages
    }

    fn apply_pair_exact(
        mut self,
    ) -> Result<
        AarchProtectedEndpointBootInfoPairAppliedV1<'owners, ArchitectureOwner, ExtentOwner>,
        (
            AarchProtectedEndpointBootInfoPairSuffixRejectV1,
            [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        ),
    > {
        let apply = self
            .journal
            .as_mut()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .apply_pair_bytes_exact();
        let receipts = match apply {
            Ok(receipts) => receipts,
            Err(reason) => {
                let storages = self.rollback_endpoint_first_infallible();
                return Err((reason, storages));
            }
        };
        let applied = AarchProtectedEndpointBootInfoPairAppliedV1 {
            endpoint: self.endpoint.take(),
            journal: self.journal.take(),
            write_receipts: receipts,
            terminal: false,
        };
        self.terminal = true;
        Ok(applied)
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairJournalReadyV1<'_, ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(journal) = self.journal.take() {
                core::mem::forget(journal);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Both exact fixed-seven-segment writes completed and read back. Dedicated L3
/// leaves remain zero until this state installs the pair as one effect.
#[must_use = "both applied BootInfo writes must seal together or roll back together"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 pair suffix private and caller-zero"
    )
)]
struct AarchProtectedEndpointBootInfoPairAppliedV1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    journal: Option<AarchProtectedEndpointBootInfoPairJournalCoreV1<'owners>>,
    write_receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    terminal: bool,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 pair suffix private and caller-zero"
    )
)]
impl<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> AarchProtectedEndpointBootInfoPairAppliedV1<'owners, ArchitectureOwner, ExtentOwner>
{
    fn rollback_endpoint_first_infallible(
        mut self,
    ) -> [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        let mut journal = self
            .journal
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        journal.rollback_pair_bytes_infallible();
        let storages = journal.take_storages_infallible();
        drop(journal);
        self.endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_endpoint_first_infallible();
        self.terminal = true;
        storages
    }

    fn seal_pair_exact(
        mut self,
    ) -> Result<
        AarchProtectedEndpointBootInfoPairSealedV1<'owners, ArchitectureOwner, ExtentOwner>,
        (
            AarchProtectedEndpointBootInfoPairSuffixRejectV1,
            [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        ),
    > {
        let journal = self
            .journal
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if !journal.revalidate_pair_applied_exact(self.write_receipts) {
            let storages = self.rollback_endpoint_first_infallible();
            return Err((
                AarchProtectedEndpointBootInfoPairSuffixRejectV1::Seal {
                    ordinal: 0,
                    reason: crate::proc::bootinfo_seal::BootInfoSealRejectV1::MappingMismatch,
                },
                storages,
            ));
        }
        let completion = match journal.install_pair_descriptors_exact() {
            Ok(completion) => completion,
            Err(reason) => {
                let storages = self.rollback_endpoint_first_infallible();
                return Err((reason, storages));
            }
        };
        let prepared = match journal.prepare_pair_seals_exact(self.write_receipts, completion) {
            Ok(prepared) => prepared,
            Err(reason) => {
                journal.rollback_descriptor_prefixes_infallible(journal.full_descriptor_counts());
                let storages = self.rollback_endpoint_first_infallible();
                return Err((reason, storages));
            }
        };
        let sources = self
            .journal
            .as_mut()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .take_pair_seal_sources_infallible(prepared);
        let sealed = AarchProtectedEndpointBootInfoPairSealedV1 {
            endpoint: self.endpoint.take(),
            journal: self.journal.take(),
            write_receipts: self.write_receipts,
            seal_sources: Some(sources),
            terminal: false,
        };
        self.terminal = true;
        Ok(sealed)
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairAppliedV1<'_, ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(journal) = self.journal.take() {
                core::mem::forget(journal);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Both exact L3 prefixes are globally visible as RO+UXN/PXN and both
/// allocation identities now live only in retained seal sources.
#[must_use = "both retained seals must bind to the endpoint or roll back together"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 pair suffix private and caller-zero"
    )
)]
struct AarchProtectedEndpointBootInfoPairSealedV1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    journal: Option<AarchProtectedEndpointBootInfoPairJournalCoreV1<'owners>>,
    write_receipts: [crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteReceiptV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    seal_sources:
        Option<[UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1]>,
    terminal: bool,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the AArch64 pair suffix private and caller-zero"
    )
)]
impl<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> AarchProtectedEndpointBootInfoPairSealedV1<'owners, ArchitectureOwner, ExtentOwner>
{
    fn rollback_endpoint_first_infallible(
        mut self,
    ) -> [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        let mut journal = self
            .journal
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let sources = self
            .seal_sources
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        journal.rollback_descriptor_prefixes_infallible(journal.full_descriptor_counts());
        journal.rollback_pair_bytes_from_sources_infallible(&sources);
        journal.restore_pair_storages_from_sources_infallible(sources);
        if !journal.revalidate_journal_ready_exact() {
            paging_post_effect_ack_fail_stop();
        }
        let storages = journal.take_storages_infallible();
        drop(journal);
        self.endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_endpoint_first_infallible();
        self.terminal = true;
        storages
    }

    fn bind_pair_exact(
        mut self,
    ) -> Result<
        AarchProtectedEndpointBootInfoPairBoundV1<'owners, ArchitectureOwner, ExtentOwner>,
        (
            AarchProtectedEndpointBootInfoPairSuffixRejectV1,
            [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        ),
    >
    where
        AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners>:
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        let sealed_is_exact = {
            let journal = self
                .journal
                .as_ref()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            let sources = self
                .seal_sources
                .as_ref()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            journal.revalidate_pair_sealed_exact(sources, self.write_receipts)
        };
        if !sealed_is_exact {
            let storages = self.rollback_endpoint_first_infallible();
            return Err((
                AarchProtectedEndpointBootInfoPairSuffixRejectV1::EndpointBinding,
                storages,
            ));
        }
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let bind = {
            let journal = self
                .journal
                .as_ref()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            let sources = self
                .seal_sources
                .as_ref()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            endpoint
                .bind_retained_bootinfo_seal_pair_for_generation_cohort_with_mapping_authority_exact(
                &journal.authority,
                [&sources[0], &sources[1]],
                self.write_receipts,
            )
        };
        let endpoint = match bind {
            Ok(endpoint) => endpoint,
            Err(endpoint) => {
                self.endpoint = Some(endpoint);
                let storages = self.rollback_endpoint_first_infallible();
                return Err((
                    AarchProtectedEndpointBootInfoPairSuffixRejectV1::EndpointBinding,
                    storages,
                ));
            }
        };
        let sources = self
            .seal_sources
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let journal = self
            .journal
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        journal.authority.owners[0].bootinfo_detached = true;
        journal.authority.owners[1].bootinfo_detached = true;
        let AarchProtectedEndpointBootInfoPairJournalCoreV1 {
            authority,
            storages: _,
            writes,
            descriptor_journals,
        } = journal;
        let AarchProtectedEndpointBootInfoPairMutationAuthorityV1 {
            mutation,
            identities,
            contexts: _,
            owners,
            state: _,
            _not_send_sync: _,
        } = authority;
        drop(mutation);
        let participant_ordinals = [0u8, 1u8];
        self.terminal = true;
        Ok(AarchProtectedEndpointBootInfoPairBoundV1 {
            endpoint: Some(endpoint),
            owners: Some(owners),
            seal_sources: Some(sources),
            rollback_writes: Some(writes),
            descriptor_journals: Some(descriptor_journals),
            participant_identities: identities,
            participant_ordinals,
            terminal: false,
        })
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairSealedV1<'_, ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(journal) = self.journal.take() {
                core::mem::forget(journal);
            }
            if let Some(sources) = self.seal_sources.take() {
                core::mem::forget(sources);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Non-decomposable success custody.
///
/// This is the terminal handoff for the future exact-N=2 cohort origin.
///
/// The actual endpoint-set binding, both unpublished root owners, both exact
/// retained BootInfo storage/seal owners, and their canonical identities and
/// ordinals remain one private value. No endpoint-only, seal-only, per-side,
/// or digest-only authority can be extracted from this facade.
///
/// Before this handoff exists, rejection may roll the endpoint back first
/// relative to unpublished root reclaim. Once a cohort compositor consumes
/// this value, its pre-selector rollback must instead unwind page/runtime
/// hidden custody before rolling back the endpoint binding.
#[must_use = "bound endpoint and both retained BootInfo seals must enter one cohort"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 leaves the complete AArch64 pair success caller-zero until cohort composition"
    )
)]
struct AarchProtectedEndpointBootInfoPairBoundV1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
    >,
    owners: Option<
        [&'owners mut UnpublishedUserPageTablesOwnerV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    seal_sources:
        Option<[UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1]>,
    rollback_writes: Option<
        [AarchPreparedProtectedEndpointBootInfoWriteV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    descriptor_journals: Option<
        [AarchProtectedEndpointBootInfoDescriptorJournalV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    participant_identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    participant_ordinals: [u8; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    terminal: bool,
}

/// Borrow-free private terminal used only by the by-value outer origin.
///
/// Closing the two root-owner borrows is a one-way transition. The actual
/// endpoint binding, both retained seal owners, and both reverse journals stay
/// together; no per-participant authority is exposed.
#[must_use = "the borrow-closed pair must enter one by-value cohort bridge"]
struct AarchProtectedEndpointBootInfoPairBorrowClosedV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
    >,
    seal_sources:
        Option<[UnpublishedBootInfoSealOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1]>,
    rollback_writes: Option<
        [AarchPreparedProtectedEndpointBootInfoWriteV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    descriptor_journals: Option<
        [AarchProtectedEndpointBootInfoDescriptorJournalV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    participant_identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    participant_ordinals: [u8; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    terminal: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> AarchProtectedEndpointBootInfoPairBoundV1<'_, ArchitectureOwner, ExtentOwner>
{
    fn close_owner_borrows_infallible(
        mut self,
    ) -> AarchProtectedEndpointBootInfoPairBorrowClosedV1<ArchitectureOwner, ExtentOwner> {
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let owners = self
            .owners
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let seal_sources = self
            .seal_sources
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let rollback_writes = self
            .rollback_writes
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let descriptor_journals = self
            .descriptor_journals
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        drop(owners);
        self.terminal = true;
        AarchProtectedEndpointBootInfoPairBorrowClosedV1 {
            endpoint: Some(endpoint),
            seal_sources: Some(seal_sources),
            rollback_writes: Some(rollback_writes),
            descriptor_journals: Some(descriptor_journals),
            participant_identities: self.participant_identities,
            participant_ordinals: self.participant_ordinals,
            terminal: false,
        }
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairBoundV1<'_, ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(owners) = self.owners.take() {
                core::mem::forget(owners);
            }
            if let Some(sources) = self.seal_sources.take() {
                core::mem::forget(sources);
            }
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(descriptor_journals) = self.descriptor_journals.take() {
                core::mem::forget(descriptor_journals);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairBorrowClosedV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(seal_sources) = self.seal_sources.take() {
                core::mem::forget(seal_sources);
            }
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(descriptor_journals) = self.descriptor_journals.take() {
                core::mem::forget(descriptor_journals);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AarchProtectedEndpointBootInfoPairHandoffRejectV1 {
    Preflight,
    Terminal,
}

/// One exact unpublished AArch64 root paired with its detached sealed
/// BootInfo allocation.
///
/// The type is crate-visible only so the subsequent cohort compositor can
/// carry the exact pair. It exposes no root, seal, digest, or per-side take
/// operation.
#[must_use = "sealed unpublished root custody must stay inside the exact pair bridge"]
pub(crate) struct AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1 {
    owner: Option<UnpublishedUserPageTablesOwnerV1>,
    bootinfo_seal: Option<UnpublishedBootInfoSealOwnerV1>,
    terminal: bool,
}

impl AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1 {
    fn new_infallible(
        owner: UnpublishedUserPageTablesOwnerV1,
        bootinfo_seal: UnpublishedBootInfoSealOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Self {
        let candidate = Self {
            owner: Some(owner),
            bootinfo_seal: Some(bootinfo_seal),
            terminal: false,
        };
        if !candidate.matches_identity_exact(identity) {
            core::mem::forget(candidate);
            paging_post_effect_ack_fail_stop();
        }
        candidate
    }

    fn matches_identity_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let Some(owner) = self.owner.as_ref() else {
            return false;
        };
        let Some(source) = self.bootinfo_seal.as_ref() else {
            return false;
        };
        let seal = source.seal_identity;
        owner.bootinfo_detached
            && owner.bootinfo_identity.is_none()
            && owner.bootinfo_full_pid == 0
            && owner.bootinfo_page_count == 0
            && owner.bootinfo_content_len == 0
            && owner.bootinfo_content_digest.is_zero()
            && owner.bootinfo_mapping_receipt_digest.is_zero()
            && owner.bootinfo_shootdown_sequence == 0
            && owner.bootinfo_seal.is_none()
            && owner.tables.l0_phys == identity.root()
            && owner.allocation_identities[0].generation() == identity.root_generation()
            && owner.detached_translation_hierarchy_is_current_exact_v1()
            && source.active
            && seal.full_pid == identity.full_pid()
            && seal.root == identity.root()
            && seal.root_generation == identity.root_generation()
            && exact_bootinfo_page_count_v1(source.content_len) == Some(seal.page_count)
            && observe_user_block_allocation(source.allocation_identity.physical_start())
                .is_some_and(|witness| witness.identity() == source.allocation_identity)
            && source.seal.matches_exact(
                seal.full_pid,
                seal.root,
                seal.root_generation,
                BOOTINFO_UVA,
                seal.page_count,
                seal.content_digest,
                seal.mapping_receipt_digest,
                seal.shootdown_sequence,
            )
    }

    fn into_parts_infallible(
        mut self,
    ) -> (
        UnpublishedUserPageTablesOwnerV1,
        UnpublishedBootInfoSealOwnerV1,
    ) {
        let owner = self
            .owner
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let bootinfo_seal = self
            .bootinfo_seal
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        self.terminal = true;
        (owner, bootinfo_seal)
    }
}

impl Drop for AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1 {
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(owner) = self.owner.take() {
                core::mem::forget(owner);
            }
            if let Some(bootinfo_seal) = self.bootinfo_seal.take() {
                core::mem::forget(bootinfo_seal);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[must_use = "one sealed AArch64 root transfer must remain inside its exact pair"]
struct AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    planned_address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    bootinfo_seal_digest: [u8; 32],
    transfer: Option<PreparedUnpublishedUserPageTablesTransferV1>,
    terminal: bool,
}

impl AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1 {
    fn prepare_exact(
        sealed_root: AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        planned_address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) -> Result<Self, AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1> {
        if !sealed_root.matches_identity_exact(identity) {
            return Err(sealed_root);
        }
        let bootinfo_seal_digest =
            crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1::
                bootinfo_seal_digest_exact(
                    sealed_root
                        .bootinfo_seal
                        .as_ref()
                        .unwrap_or_else(|| paging_post_effect_ack_fail_stop()),
                    identity,
                )
                .unwrap_or([0; 32]);
        if bootinfo_seal_digest == [0; 32] {
            return Err(sealed_root);
        }
        let (mut owner, bootinfo_seal) = sealed_root.into_parts_infallible();
        if let Err((_error, bootinfo_seal)) = owner.reattach_bootinfo_seal_owner(bootinfo_seal) {
            return Err(
                AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
                    owner,
                    bootinfo_seal,
                    identity,
                ),
            );
        }
        let transfer = match owner.prepare_proc_transfer(planned_address) {
            Ok(transfer) => transfer,
            Err(mut owner) => {
                let bootinfo_seal = owner
                    .detach_bootinfo_seal_owner()
                    .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
                return Err(
                    AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
                        owner,
                        bootinfo_seal,
                        identity,
                    ),
                );
            }
        };
        let prepared = Self {
            identity,
            planned_address,
            bootinfo_seal_digest,
            transfer: Some(transfer),
            terminal: false,
        };
        if !prepared.matches_identity_exact() {
            core::mem::forget(prepared);
            paging_post_effect_ack_fail_stop();
        }
        Ok(prepared)
    }

    fn matches_identity_exact(&self) -> bool {
        !self.terminal
            && self.bootinfo_seal_digest != [0; 32]
            && self.transfer.as_ref().is_some_and(|transfer| {
                transfer.identity() == self.planned_address
                    && transfer
                        .owner_ref()
                        .matches_proc_transfer_identity(self.planned_address)
                    && self.planned_address.pid == self.identity.full_pid()
                    && self.planned_address.root == self.identity.root()
                    && transfer.owner_ref().root_generation()
                        == Some(self.identity.root_generation())
            })
    }

    fn owner_ref(&self) -> &UnpublishedUserPageTablesOwnerV1 {
        if !self.matches_identity_exact() {
            paging_post_effect_ack_fail_stop();
        }
        self.transfer
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .owner_ref()
    }

    fn rollback_to_sealed_infallible(
        mut self,
    ) -> AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1 {
        if !self.matches_identity_exact() {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let mut owner = self
            .transfer
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_before_publication_infallible();
        let bootinfo_seal = owner
            .detach_bootinfo_seal_owner()
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        self.terminal = true;
        AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
            owner,
            bootinfo_seal,
            self.identity,
        )
    }

    fn into_attached_owner_infallible(mut self) -> UnpublishedUserPageTablesOwnerV1 {
        if !self.matches_identity_exact() {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let owner = self
            .transfer
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_before_publication_infallible();
        self.terminal = true;
        owner
    }

    fn commit_after_proc_identity_publication_infallible(mut self) {
        if !self.matches_identity_exact() {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        self.transfer
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .commit_after_proc_identity_publication_infallible(self.planned_address);
        self.terminal = true;
    }
}

impl Drop for AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1 {
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(transfer) = self.transfer.take() {
                core::mem::forget(transfer);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Non-decomposable exact-two transfer adapter for the C3.4a sealed roots.
///
/// It does not mint a second seal or page-table authority. The adapter merely
/// reattaches each already-retained seal to prepare the existing Proc transfer
/// owner, and can restore the original whole-pair C3.4a shape before a known
/// selector-loss rollback.
#[must_use = "the exact sealed-root pair must publish or return to C3.4a rollback together"]
pub(crate) struct AarchPreparedBootInfoSealedUserPageTablesTransferPairV1 {
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    members: [Option<AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1>;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    terminal: bool,
}

/// Prepare both existing sealed-root owners for their infallible post-CAS Proc
/// transfer. Rejection reconstructs the original C3.4a pair in canonical
/// ordinal order.
pub(crate) fn prepare_aarch_bootinfo_sealed_user_page_tables_transfer_pair_exact_v1(
    sealed_roots: [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    planned_addresses: [crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<
    AarchPreparedBootInfoSealedUserPageTablesTransferPairV1,
    [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
> {
    if !aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(identities) {
        return Err(sealed_roots);
    }
    let [first_root, second_root] = sealed_roots;
    let first = match AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1::prepare_exact(
        first_root,
        identities[0],
        planned_addresses[0],
    ) {
        Ok(first) => first,
        Err(first_root) => return Err([first_root, second_root]),
    };
    let second = match AarchPreparedBootInfoSealedUserPageTablesTransferMemberV1::prepare_exact(
        second_root,
        identities[1],
        planned_addresses[1],
    ) {
        Ok(second) => second,
        Err(second_root) => {
            return Err([first.rollback_to_sealed_infallible(), second_root]);
        }
    };
    let prepared = AarchPreparedBootInfoSealedUserPageTablesTransferPairV1 {
        identities,
        members: [Some(first), Some(second)],
        terminal: false,
    };
    if !prepared.matches_pair_exact() {
        core::mem::forget(prepared);
        paging_post_effect_ack_fail_stop();
    }
    Ok(prepared)
}

impl AarchPreparedBootInfoSealedUserPageTablesTransferPairV1 {
    fn matches_pair_exact(&self) -> bool {
        !self.terminal
            && aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(self.identities)
            && self
                .members
                .iter()
                .zip(self.identities)
                .all(|(member, identity)| {
                    member.as_ref().is_some_and(|member| {
                        member.identity == identity && member.matches_identity_exact()
                    })
                })
    }

    pub(crate) fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if !self.matches_pair_exact() {
            return None;
        }
        self.identities
            .iter()
            .position(|candidate| *candidate == identity)
            .and_then(|ordinal| self.members[ordinal].as_ref())
            .map(|member| member.bootinfo_seal_digest)
            .filter(|digest| *digest != [0; 32])
    }

    pub(crate) fn with_owner_refs_exact<R>(
        &self,
        apply: impl FnOnce(
            [&UnpublishedUserPageTablesOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        ) -> R,
    ) -> R {
        if !self.matches_pair_exact() {
            paging_post_effect_ack_fail_stop();
        }
        let first = self.members[0]
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .owner_ref();
        let second = self.members[1]
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .owner_ref();
        apply([first, second])
    }

    pub(crate) fn rollback_with_attached_owners_infallible(
        mut self,
        rollback: impl FnOnce(
            [&mut UnpublishedUserPageTablesOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        ),
    ) -> [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1] {
        if !self.matches_pair_exact() {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let first = self.members[0]
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let second = self.members[1]
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let mut first = first.into_attached_owner_infallible();
        let mut second = second.into_attached_owner_infallible();
        rollback([&mut first, &mut second]);
        let first_seal = first
            .detach_bootinfo_seal_owner()
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        let second_seal = second
            .detach_bootinfo_seal_owner()
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        self.terminal = true;
        [
            AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
                first,
                first_seal,
                self.identities[0],
            ),
            AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
                second,
                second_seal,
                self.identities[1],
            ),
        ]
    }

    pub(crate) fn commit_after_proc_identity_publication_infallible(mut self) {
        if !self.matches_pair_exact() {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let first = self.members[0]
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let second = self.members[1]
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        first.commit_after_proc_identity_publication_infallible();
        second.commit_after_proc_identity_publication_infallible();
        self.terminal = true;
    }
}

impl Drop for AarchPreparedBootInfoSealedUserPageTablesTransferPairV1 {
    fn drop(&mut self) {
        if !self.terminal {
            for member in &mut self.members {
                if let Some(member) = member.take() {
                    core::mem::forget(member);
                }
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Armed AArch64 reverse journal spanning the future common selector CAS.
#[must_use = "pre-common-CAS rollback must be discarded after a win or applied after a loss"]
pub(crate) struct AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    endpoint_receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    rollback_writes: Option<
        [AarchPreparedProtectedEndpointBootInfoWriteV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    descriptor_journals: Option<
        [AarchProtectedEndpointBootInfoDescriptorJournalV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    terminal: bool,
}

/// Move-only evidence that both AArch64 descriptor prefixes, the shared TLBI,
/// both BootInfo postimages, and both detached storage owners were restored.
#[must_use = "architecture rollback completion must precede common auxiliary rollback"]
pub(crate) struct AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
    endpoint_receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    identities: AarchProtectedEndpointBootInfoPairIdentitiesV1,
    armed: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>
    crate::protected_endpoint::ProtectedEndpointArchitecturePairRollbackCompleteV1<
        ArchitectureOwner,
        ExtentOwner,
    > for AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1
{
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

impl Drop for AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
    fn drop(&mut self) {
        if self.armed {
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Non-decomposable by-value bridge from the private AArch64 suffix to the
/// generation-cohort compositor.
#[must_use = "the complete AArch64 pair must enter one generation cohort"]
pub(crate) struct AarchProtectedEndpointBootInfoPairPreCommonCasHandoffV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
    >,
    sealed_roots: Option<
        [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    >,
    rollback: Option<AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1>,
    terminal: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> AarchProtectedEndpointBootInfoPairPreCommonCasHandoffV1<ArchitectureOwner, ExtentOwner>
{
    /// One-shot whole-pair transfer. No per-participant projection exists.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "C3.4a leaves the whole-pair cohort transfer caller-zero until the AArch64 compositor slice"
        )
    )]
    pub(crate) fn into_pre_common_cas_parts_infallible(
        mut self,
    ) -> (
        crate::protected_endpoint::ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
        [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    ) {
        let endpoint = self
            .endpoint
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let sealed_roots = self
            .sealed_roots
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let rollback = self
            .rollback
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let receipt = endpoint.receipt();
        let identities = receipt.participants();
        if !endpoint.resident_exact()
            || !sealed_roots[0].matches_identity_exact(identities[0])
            || !sealed_roots[1].matches_identity_exact(identities[1])
            || !rollback.matches_receipt_exact(receipt)
        {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let endpoint = self
            .endpoint
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let sealed_roots = self
            .sealed_roots
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let rollback = self
            .rollback
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        self.terminal = true;
        (endpoint, sealed_roots, rollback)
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for AarchProtectedEndpointBootInfoPairPreCommonCasHandoffV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(endpoint) = self.endpoint.take() {
                core::mem::forget(endpoint);
            }
            if let Some(sealed_roots) = self.sealed_roots.take() {
                core::mem::forget(sealed_roots);
            }
            if let Some(rollback) = self.rollback.take() {
                core::mem::forget(rollback);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

impl AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    fn matches_receipt_exact(
        &self,
        receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    ) -> bool {
        let identities = receipt.participants();
        let Some(rollback_writes) = self.rollback_writes.as_ref() else {
            return false;
        };
        let Some(descriptor_journals) = self.descriptor_journals.as_ref() else {
            return false;
        };
        self.endpoint_receipt == receipt
            && aarch_protected_endpoint_bootinfo_pair_identities_are_exact_v1(identities)
            && (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                rollback_writes[ordinal].generation_identity == identities[ordinal]
                    && descriptor_journals[ordinal].generation_identity == identities[ordinal]
                    && rollback_writes[ordinal].allocation_identity
                        == descriptor_journals[ordinal].storage_identity
            })
    }

    /// Known common-selector CAS-loss terminal.
    ///
    /// Every identity, detached root, exact leaf postimage, retained seal, and
    /// BootInfo byte postimage is revalidated under one exact batch guard
    /// before ordinal 1 receives the first reverse descriptor mutation.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "C3.4a leaves known-CAS-loss rollback caller-zero until the AArch64 compositor slice"
        )
    )]
    pub(crate) fn rollback_after_common_cas_loss_infallible(
        mut self,
        sealed_roots: [AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
            AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ) -> (
        [UnpublishedUserPageTablesOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1,
    ) {
        let identities = self.endpoint_receipt.participants();
        if !self.matches_receipt_exact(self.endpoint_receipt)
            || !sealed_roots[0].matches_identity_exact(identities[0])
            || !sealed_roots[1].matches_identity_exact(identities[1])
        {
            core::mem::forget(sealed_roots);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let rollback_writes = self
            .rollback_writes
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let descriptor_journals = self
            .descriptor_journals
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let [first_sealed_root, second_sealed_root] = sealed_roots;
        let (first_owner, first_source) = first_sealed_root.into_parts_infallible();
        let (second_owner, second_source) = second_sealed_root.into_parts_infallible();
        let mut owners = [first_owner, second_owner];
        let sources = [first_source, second_source];
        let [first_owner_ref, second_owner_ref] = &mut owners;
        let authority =
            match prepare_aarch_protected_endpoint_bootinfo_pair_rollback_authority_exact_v1(
                identities,
                [first_owner_ref, second_owner_ref],
            ) {
                Ok(authority) => authority,
                Err(_) => {
                    core::mem::forget(owners);
                    core::mem::forget(sources);
                    core::mem::forget(rollback_writes);
                    core::mem::forget(descriptor_journals);
                    core::mem::forget(self);
                    paging_post_effect_ack_fail_stop()
                }
            };
        let preimages_are_exact =
            (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).all(|ordinal| {
                let source = &sources[ordinal];
                let write = &rollback_writes[ordinal];
                let journal = &descriptor_journals[ordinal];
                let seal = source.seal_identity;
                let identity = identities[ordinal];
                let Ok(journal_page_count) = u32::try_from(journal.leaves.len()) else {
                    return false;
                };
                let write_receipt = write.rendered.receipt();
                let expected_mapping_receipt_digest = exact_bootinfo_mapping_receipt_digest_v1(
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                    journal.storage_identity,
                    journal_page_count,
                    seal.content_digest,
                    seal.shootdown_sequence,
                );
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        phys_to_virt(source.allocation_identity.physical_start()) as *const u8,
                        source.content_len,
                    )
                };
                source.active
                    && source.allocation_identity == write.allocation_identity
                    && source.allocation_identity == journal.storage_identity
                    && source.content_len == write.rendered.content_len()
                    && source.content_len == write_receipt.content_len()
                    && seal.full_pid == identity.full_pid()
                    && seal.root == identity.root()
                    && seal.root_generation == identity.root_generation()
                    && seal.page_count == journal_page_count
                    && exact_bootinfo_page_count_v1(source.content_len) == Some(seal.page_count)
                    && seal.content_digest == write_receipt.post_content_digest()
                    && seal.mapping_receipt_digest == expected_mapping_receipt_digest
                    && source.seal.matches_exact(
                        seal.full_pid,
                        seal.root,
                        seal.root_generation,
                        BOOTINFO_UVA,
                        seal.page_count,
                        seal.content_digest,
                        seal.mapping_receipt_digest,
                        seal.shootdown_sequence,
                    )
                    && journal.revalidate_rollback_state_exact(
                        &authority,
                        ordinal,
                        source.allocation_identity,
                        true,
                    )
                    && write.rendered.verify_readback_exact(bytes) == Some(write_receipt)
            });
        if !preimages_are_exact {
            core::mem::forget(authority);
            core::mem::forget(owners);
            core::mem::forget(sources);
            core::mem::forget(rollback_writes);
            core::mem::forget(descriptor_journals);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }

        for ordinal in (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).rev() {
            let journal = &descriptor_journals[ordinal];
            for entry in journal.leaves.iter().copied().rev() {
                let descriptor =
                    AarchProtectedEndpointBootInfoPairJournalCoreV1::descriptor_atomic_exact(
                        journal, entry,
                    );
                if !compare_exchange_descriptor(descriptor, entry.after, entry.before) {
                    core::mem::forget(authority);
                    core::mem::forget(owners);
                    core::mem::forget(sources);
                    core::mem::forget(rollback_writes);
                    core::mem::forget(descriptor_journals);
                    core::mem::forget(self);
                    paging_post_effect_ack_fail_stop();
                }
            }
        }
        let rollback_shootdown = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if !rollback_shootdown.is_complete()
            || (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).any(|ordinal| {
                !descriptor_journals[ordinal].revalidate_rollback_state_exact(
                    &authority,
                    ordinal,
                    sources[ordinal].allocation_identity,
                    false,
                )
            })
        {
            core::mem::forget(authority);
            core::mem::forget(owners);
            core::mem::forget(sources);
            core::mem::forget(rollback_writes);
            core::mem::forget(descriptor_journals);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }

        for ordinal in (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1).rev() {
            sources[ordinal]
                .rollback_protected_endpoint_write_borrowed_infallible(&rollback_writes[ordinal]);
        }
        let restored_preimages_are_exact = (0..AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1)
            .all(|ordinal| {
                let source = &sources[ordinal];
                let write = &rollback_writes[ordinal];
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        phys_to_virt(source.allocation_identity.physical_start()) as *const u8,
                        source.content_len,
                    )
                };
                write.rendered.preimage_matches_exact(bytes)
            });
        if !restored_preimages_are_exact || !authority.revalidate_detached_custody_exact() {
            core::mem::forget(authority);
            core::mem::forget(owners);
            core::mem::forget(sources);
            core::mem::forget(rollback_writes);
            core::mem::forget(descriptor_journals);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let [first_source, second_source] = sources;
        let storages = [
            first_source.into_unpublished_bootinfo_storage_infallible(),
            second_source.into_unpublished_bootinfo_storage_infallible(),
        ];
        authority.owners[0].bootinfo_detached = false;
        authority.owners[1].bootinfo_detached = false;
        drop(authority);
        if !owners[0].exact_hierarchy_is_current()
            || !owners[1].exact_hierarchy_is_current()
            || storages[0].identity() != Some(descriptor_journals[0].storage_identity)
            || storages[1].identity() != Some(descriptor_journals[1].storage_identity)
        {
            core::mem::forget(owners);
            core::mem::forget(storages);
            core::mem::forget(rollback_writes);
            core::mem::forget(descriptor_journals);
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        drop(descriptor_journals);
        drop(rollback_writes);
        let architecture_rollback_complete =
            AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1 {
                endpoint_receipt: self.endpoint_receipt,
                identities,
                armed: true,
            };
        self.terminal = true;
        (owners, storages, architecture_rollback_complete)
    }

    /// Known common-selector CAS-win terminal. No architecture effect changes;
    /// this only disarms the retained reverse journals.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "C3.4a leaves known-CAS-win discard caller-zero until the AArch64 compositor slice"
        )
    )]
    pub(crate) fn discard_after_common_cas_infallible(mut self) {
        drop(
            self.descriptor_journals
                .take()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop()),
        );
        drop(
            self.rollback_writes
                .take()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop()),
        );
        self.terminal = true;
    }
}

impl Drop for AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
    fn drop(&mut self) {
        if !self.terminal {
            if let Some(rollback_writes) = self.rollback_writes.take() {
                core::mem::forget(rollback_writes);
            }
            if let Some(descriptor_journals) = self.descriptor_journals.take() {
                core::mem::forget(descriptor_journals);
            }
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 keeps the endpoint-bound AArch64 JournalReady origin caller-zero until the pair apply suffix exists"
    )
)]
fn prepare_aarch_protected_endpoint_bootinfo_pair_journal_ready_exact_v1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    storages: [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    content_lens: [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<
    AarchProtectedEndpointBootInfoPairJournalReadyV1<'owners, ArchitectureOwner, ExtentOwner>,
    (
        AarchProtectedEndpointBootInfoPairPreflightRejectV1,
        [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ),
> {
    let Some(preapply) = endpoint.preapply_pair_exact() else {
        endpoint.rollback_endpoint_first_infallible();
        return Err((
            AarchProtectedEndpointBootInfoPairPreflightRejectV1::InvalidIdentity,
            storages,
        ));
    };
    let journal = match prepare_aarch_protected_endpoint_bootinfo_pair_journal_core_exact_v1(
        preapply,
        owners,
        storages,
        content_lens,
    ) {
        Ok(journal) => journal,
        Err((reason, storages)) => {
            endpoint.rollback_endpoint_first_infallible();
            return Err((reason, storages));
        }
    };
    Ok(AarchProtectedEndpointBootInfoPairJournalReadyV1 {
        endpoint: Some(endpoint),
        journal: Some(journal),
        terminal: false,
    })
}

fn prepare_aarch_protected_endpoint_bootinfo_pair_borrow_closed_exact_v1<
    'owners,
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
    owners: [&'owners mut UnpublishedUserPageTablesOwnerV1;
        AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    storages: [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    content_lens: [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<
    AarchProtectedEndpointBootInfoPairBorrowClosedV1<ArchitectureOwner, ExtentOwner>,
    (
        AarchProtectedEndpointBootInfoPairHandoffRejectV1,
        [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ),
>
where
    AarchProtectedEndpointBootInfoPairMutationAuthorityV1<'owners>:
        AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
{
    let ready = match prepare_aarch_protected_endpoint_bootinfo_pair_journal_ready_exact_v1(
        endpoint,
        owners,
        storages,
        content_lens,
    ) {
        Ok(ready) => ready,
        Err((_reason, storages)) => {
            return Err((
                AarchProtectedEndpointBootInfoPairHandoffRejectV1::Preflight,
                storages,
            ));
        }
    };
    let applied = match ready.apply_pair_exact() {
        Ok(applied) => applied,
        Err((_reason, storages)) => {
            return Err((
                AarchProtectedEndpointBootInfoPairHandoffRejectV1::Terminal,
                storages,
            ));
        }
    };
    let sealed = match applied.seal_pair_exact() {
        Ok(sealed) => sealed,
        Err((_reason, storages)) => {
            return Err((
                AarchProtectedEndpointBootInfoPairHandoffRejectV1::Terminal,
                storages,
            ));
        }
    };
    let bound = match sealed.bind_pair_exact() {
        Ok(bound) => bound,
        Err((_reason, storages)) => {
            return Err((
                AarchProtectedEndpointBootInfoPairHandoffRejectV1::Terminal,
                storages,
            ));
        }
    };
    Ok(bound.close_owner_borrows_infallible())
}

/// Complete the private exact-N=2 AArch64 journal/apply/seal/bind suffix from
/// by-value unpublished owners and return one move-only cohort bridge.
///
/// Rejection restores both roots and both BootInfo allocations before return.
/// Once endpoint binding succeeds, the remaining conversion is infallible and
/// retains every architecture reverse effect for the common-CAS frontier.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "C3.4a exposes the caller-zero outer AArch64 origin before cohort integration"
    )
)]
pub(crate) fn prepare_aarch_protected_endpoint_bootinfo_pair_pre_common_cas_handoff_exact_v1<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    endpoint: crate::protected_endpoint::ProtectedEndpointBootGrantPreparedV1<
        CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
    owners: [UnpublishedUserPageTablesOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    storages: [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    content_lens: [usize; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
) -> Result<
    AarchProtectedEndpointBootInfoPairPreCommonCasHandoffV1<
        CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
    (
        AarchProtectedEndpointBootInfoPairHandoffRejectV1,
        [UnpublishedUserPageTablesOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
        [UnpublishedBootInfoBlockOwnerV1; AARCH_PROTECTED_ENDPOINT_BOOTINFO_PAIR_COUNT_V1],
    ),
> {
    let [mut first_owner, mut second_owner] = owners;
    let mut borrow_closed =
        match prepare_aarch_protected_endpoint_bootinfo_pair_borrow_closed_exact_v1(
            endpoint,
            [&mut first_owner, &mut second_owner],
            storages,
            content_lens,
        ) {
            Ok(borrow_closed) => borrow_closed,
            Err((reason, storages)) => {
                return Err((reason, [first_owner, second_owner], storages));
            }
        };
    let endpoint = borrow_closed
        .endpoint
        .as_ref()
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
    let identities = endpoint.receipt().participants();
    if !endpoint.resident_exact()
        || borrow_closed.participant_identities != identities
        || borrow_closed.participant_ordinals != [0, 1]
    {
        core::mem::forget(first_owner);
        core::mem::forget(second_owner);
        core::mem::forget(borrow_closed);
        paging_post_effect_ack_fail_stop();
    }
    let endpoint = borrow_closed
        .endpoint
        .take()
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
    let [first_source, second_source] = borrow_closed
        .seal_sources
        .take()
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
    let rollback_writes = borrow_closed
        .rollback_writes
        .take()
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
    let descriptor_journals = borrow_closed
        .descriptor_journals
        .take()
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
    borrow_closed.terminal = true;
    let sealed_roots = [
        AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
            first_owner,
            first_source,
            identities[0],
        ),
        AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1::new_infallible(
            second_owner,
            second_source,
            identities[1],
        ),
    ];
    let rollback = AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1 {
        endpoint_receipt: endpoint.receipt(),
        rollback_writes: Some(rollback_writes),
        descriptor_journals: Some(descriptor_journals),
        terminal: false,
    };
    if !rollback.matches_receipt_exact(endpoint.receipt()) {
        core::mem::forget(endpoint);
        core::mem::forget(sealed_roots);
        core::mem::forget(rollback);
        paging_post_effect_ack_fail_stop();
    }
    Ok(AarchProtectedEndpointBootInfoPairPreCommonCasHandoffV1 {
        endpoint: Some(endpoint),
        sealed_roots: Some(sealed_roots),
        rollback: Some(rollback),
        terminal: false,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct UserHiL3ReclaimEntry {
    parent_l2_phys: u64,
    index: u16,
    pool_index: u16,
    descriptor: u64,
    l3_phys: u64,
    owner_root_generation: u64,
    issue_generation: u64,
}

/// Exact pre-RES snapshot of one 4 KiB user leaf owned by the ProcMem journal.
///
/// The descriptor is retained in full, including access and execute bits. The
/// physical field is redundant by design: construction proves that the
/// journal physical identity and descriptor address bits agree before the
/// snapshot can enter a terminal plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UserPageTableLeafIdentityV1 {
    va: u64,
    descriptor: u64,
    physical: u64,
}

impl UserPageTableLeafIdentityV1 {
    pub(crate) fn new(
        va: u64,
        descriptor: u64,
        physical: u64,
    ) -> Result<Self, MappingLeaseKernelError> {
        if (va & 0xfff) != 0
            || canonical_user_leaf_uva(va) != Some(va)
            || (descriptor & 0b11) != PAGE
            || physical == 0
            || descriptor & TABLE_ADDR_MASK != physical
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        Ok(Self {
            va,
            descriptor,
            physical,
        })
    }
}

/// Exact pre-RES snapshot of one low-user 2MiB block descriptor.
///
/// The full descriptor is retained so execute/access attributes cannot be
/// substituted while keeping the same physical block. The physical field is
/// deliberately redundant and must agree with the descriptor at construction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LowUserBlockDescriptorIdentityV1 {
    va: u64,
    descriptor: u64,
    physical: u64,
    allocator_return_required: bool,
}

impl LowUserBlockDescriptorIdentityV1 {
    pub(crate) fn new(
        va: u64,
        descriptor: u64,
        physical: u64,
        allocator_return_required: bool,
    ) -> Result<Self, MappingLeaseKernelError> {
        if (va & (BLOCK_2M - 1)) != 0
            || va >= 0x4000_0000
            || physical == 0
            || low_user_block_phys_from_desc(descriptor) != Some(physical)
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        Ok(Self {
            va,
            descriptor,
            physical,
            allocator_return_required,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReclaimPhysicalSpanKind {
    TranslationTable,
    UserHiL3Table,
    BootInfoBlock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReclaimPhysicalSpan {
    pub physical_start: u64,
    pub byte_len: u64,
    pub kind: ReclaimPhysicalSpanKind,
}

// One last-root address space always returns the root, two L1 tables, nine L2 tables
// (including BootInfo) and the dedicated BootInfo L3 table.
// Keep terminal token storage fixed to that architectural inventory so arm
// never allocates after the composed RES frontier.
pub(crate) const GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT: usize =
    abi::image_fill_diagnostic::STRUCTURAL_TABLES;
type TranslationTableReturnTokenV1 = AllocatorReturnTokenV1<USER_PAGE_POOL_LEDGER_BRAND>;

struct TranslationTableReturnTokenStorageV1 {
    slots: [Option<TranslationTableReturnTokenV1>; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT],
}

impl TranslationTableReturnTokenStorageV1 {
    fn empty() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
        }
    }

    fn abort_with_pool(&mut self, page_pool: &mut UserPagePool) {
        for token in self.slots.iter_mut().rev().filter_map(Option::take) {
            page_pool.provenance.abort_return_infallible(token);
        }
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct UserPageTableReclaimPlan {
    context: AddressSpaceMutationContext,
    root_allocation_generation: u64,
    l1_low_phys: u64,
    l1_boot_phys: u64,
    l2_bootinfo_phys: u64,
    l3_bootinfo_phys: u64,
    bootinfo_desc: u64,
    bootinfo_page_count: u32,
    translation_table_identities: [crate::memory::allocator_provenance_core::AllocationIdentityV1;
        GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT],
    bootinfo_identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    expected_nonzero_leaf_count: usize,
    initial_image_export_excluded: bool,
    expected_nonzero_low_block_count: usize,
    exact_user_leaves: Option<Vec<UserPageTableLeafIdentityV1>>,
    exact_low_user_blocks: Option<Vec<LowUserBlockDescriptorIdentityV1>>,
    userhi_l3_tables: Vec<UserHiL3ReclaimEntry>,
    physical_spans: Vec<ReclaimPhysicalSpan>,
}

/// Allocation-free terminal input prepared before the RES owner fence.
/// Recoverable arm failures return this exact owner, including the immutable
/// reclaim plan and fixed translation-table token storage.
pub(crate) struct UserPageTableReclaimPreparedTerminalV1 {
    plan: UserPageTableReclaimPlan,
    translation_table_return_tokens: TranslationTableReturnTokenStorageV1,
}

/// Indivisible pre-RES owner of the exact paging inventory and allocator
/// return batch.  The private fields prevent a same-root alternate batch from
/// being substituted at the composed arm boundary.
pub(crate) struct UserPageTableAllocatorPreparedBindingV1 {
    paging: UserPageTableReclaimPreparedTerminalV1,
    required_returns: UserAllocatorReturnBatchV1,
}

/// Borrowed last-root arm for aborting another, execution-closed image.
/// Paging drops before data-return reservations and before mutation custody.
#[must_use]
pub(crate) struct PreparedClosedImageReclaimV1<'a> {
    paging: Option<UserPageTableReclaimArmedStateV1>,
    required_returns: Option<UserAllocatorReturnBatchV1>,
    _mutation: &'a crate::memory::mapping_lease::AddressSpaceTeardownGuard<'a>,
    incarnation: u64,
    res_epoch: u64,
}

/// All descriptors are detached, but physical identities remain reserved until
/// both MappingLease completion and the exact RES terminal have completed.
#[must_use]
pub(crate) struct DetachedClosedImageReclaimV1 {
    detached: Option<UserPageTableReclaimDetachedStateV1>,
    incarnation: u64,
    res_epoch: u64,
    ram_backings: Option<crate::memory::ram_resource::RamGroupExitPhysicalV1>,
}

/// Produced only after the exact detached image's allocator returns complete.
/// The table and epoch bind the sole consumer to its retained RES journal.
pub(crate) struct ClosedImagePhysicalReclaimCompletedV1 {
    table: &'static crate::cap::res_table::ResTable<{ crate::cap::res_table::RES_TABLE_SIZE }>,
    res_epoch: u64,
}

impl ClosedImagePhysicalReclaimCompletedV1 {
    pub(crate) fn matches_exact(
        &self,
        table: &crate::cap::res_table::ResTable<{ crate::cap::res_table::RES_TABLE_SIZE }>,
        res_epoch: u64,
    ) -> bool {
        res_epoch != 0 && core::ptr::eq(self.table, table) && self.res_epoch == res_epoch
    }
}

impl PreparedClosedImageReclaimV1<'_> {
    pub(crate) fn detach_infallible(mut self) -> DetachedClosedImageReclaimV1 {
        let paging = self
            .paging
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let returns = self
            .required_returns
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        DetachedClosedImageReclaimV1 {
            detached: Some(paging.detach_descriptors_infallible(Some(returns))),
            incarnation: self.incarnation,
            res_epoch: self.res_epoch,
            ram_backings: None,
        }
    }
}

impl DetachedClosedImageReclaimV1 {
    pub(crate) fn bind_ram_backings_infallible(
        mut self,
        ram_backings: crate::memory::ram_resource::RamGroupExitPhysicalV1,
    ) -> Self {
        let root = self
            .detached
            .as_ref()
            .and_then(|state| state.plan.as_ref())
            .map(|plan| plan.context.root_phys())
            .unwrap_or(0);
        if self.ram_backings.is_some()
            || !ram_backings.matches_closed_image_terminal(root, self.incarnation, self.res_epoch)
        {
            core::mem::forget(self);
            core::mem::forget(ram_backings);
            paging_post_effect_ack_fail_stop();
        }
        self.ram_backings = Some(ram_backings);
        self
    }

    pub(crate) fn reclaim_after_terminals_infallible(
        mut self,
        completion: crate::memory::mapping_lease::AddressSpaceRetirementCompletedV1,
        resources: crate::cap::res_table::ResGroupExitTerminalCommittedV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) -> crate::cap::res_table::ResGroupExitCommitted {
        let root = self
            .detached
            .as_ref()
            .and_then(|state| state.plan.as_ref())
            .map(|plan| plan.context.root_phys())
            .unwrap_or(0);
        if !completion.matches_exact(root, self.incarnation)
            || !resources.matches_reclaim_context(&crate::RES_TABLE, self.res_epoch)
            || self.ram_backings.is_none()
        {
            core::mem::forget(self);
            core::mem::forget(resources);
            paging_post_effect_ack_fail_stop();
        }
        let resources = resources.free_rows_before_page_return(&crate::RES_TABLE, self.res_epoch);
        self.detached
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .reclaim_physical_infallible();
        let ram_backings = self
            .ram_backings
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        ram_backings.reclaim_after_closed_image_infallible(&completion, &resources);
        let returned = ClosedImagePhysicalReclaimCompletedV1 {
            table: &crate::RES_TABLE,
            res_epoch: self.res_epoch,
        };
        resources.finish_after_closed_image_reclaim(returned)
    }
}

/// The caller retains the exact Proc release writer and execution exclusion.
/// Every failure is before descriptor effects; no physical return is exposed
/// until the caller supplies the matching MappingLease and RES terminals.
pub(crate) unsafe fn arm_closed_image_reclaim<'a>(
    binding: UserPageTableAllocatorPreparedBindingV1,
    mutation: &'a crate::memory::mapping_lease::AddressSpaceTeardownGuard<'a>,
    res_epoch: u64,
) -> Result<PreparedClosedImageReclaimV1<'a>, MappingLeaseKernelError> {
    let (root, incarnation) = binding
        .required_returns
        .exact_address_space_identity()
        .ok_or(MappingLeaseKernelError::Busy)?;
    if res_epoch == 0
        || mutation.root() != root
        || mutation.reclaimable_incarnation() != Some(incarnation)
        || binding.paging.plan.context.root_phys() != root
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let UserPageTableAllocatorPreparedBindingV1 {
        paging,
        required_returns,
    } = binding;
    let paging = unsafe {
        arm_reclaim_user_tables_and_bootinfo_state(
            paging,
            mutation,
            UserPageTableLeafValidationV1::InventoriedExact,
        )
    }
    .map_err(|(error, _paging)| error)?;
    Ok(PreparedClosedImageReclaimV1 {
        paging: Some(paging),
        required_returns: Some(required_returns),
        _mutation: mutation,
        incarnation,
        res_epoch,
    })
}

impl UserPageTableReclaimPreparedTerminalV1 {
    pub(crate) fn matches_exact_root(&self, root: u64) -> bool {
        self.plan.context.root_phys() == root
    }

    pub(crate) const fn expected_nonzero_leaf_count(&self) -> usize {
        self.plan.expected_nonzero_leaf_count
    }
}

/// Lifetime-independent armed paging state. It owns every paging return token
/// and pool guard, but no mutation authority. Wrappers must declare this field
/// before borrowed or owned authority so Drop aborts paging first.
struct UserPageTableReclaimArmedStateV1 {
    plan: Option<UserPageTableReclaimPlan>,
    physical_exec_retirement: Option<crate::memory::physical_access::PreparedRootRetirement>,
    leaf_validation: UserPageTableLeafValidationV1,
    l3_state: Option<MutexGuard<'static, UserHiL3PoolState>>,
    block_pool: Option<MutexGuard<'static, UserBlockPool>>,
    page_pool: Option<MutexGuard<'static, UserPagePool>>,
    page_return_tokens: Option<TranslationTableReturnTokenStorageV1>,
    bootinfo_return_token: Option<AllocatorReturnTokenV1<USER_BLOCK_POOL_LEDGER_BRAND>>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Last-root paging custody after every user descriptor has been detached and
/// the TLB has been flushed, but before any physical page or block may return
/// to an allocator. Exact return tokens and the non-free L3 ownership seal stay
/// live, while allocator guards are released in page -> block -> L3 order
/// before MappingLease may reacquire its registry for effect completion.
struct UserPageTableReclaimDetachedStateV1 {
    plan: Option<UserPageTableReclaimPlan>,
    page_return_tokens: Option<TranslationTableReturnTokenStorageV1>,
    bootinfo_return_token: Option<AllocatorReturnTokenV1<USER_BLOCK_POOL_LEDGER_BRAND>>,
    additional_returns: Option<UserAllocatorReturnBatchV1>,
    final_shootdown_sequence: u64,
    reclaimed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Borrowed descriptor-cleared rollback wrapper. It remains non-acceptance
/// state and may carry no additional user-data batch.
#[must_use = "dropping the paging terminal seal aborts its reserved allocator returns"]
pub(crate) struct UserPageTableReclaimTerminalSealV1<'a> {
    state: UserPageTableReclaimArmedStateV1,
    _mutation: &'a dyn MappingMutationAuthority,
}

/// Move-only, fully armed page-table reclaim suffix for the canonical
/// last-root ProcMem transaction.
///
/// Construction performs every inventory comparison, allocator-token
/// reservation, and lock acquisition while the address space is unchanged.
/// Once descriptor mutation starts, the only exposed transition is the
/// allocation-free/infallible commit below; a generic callback can no longer
/// insert a fallible operation between leaf detach and table return.
#[must_use = "prepared page-table reclaim must commit after descriptor detach or abort mutation-zero"]
pub(crate) struct PreparedPageTableReclaimV1<'a> {
    state: Option<UserPageTableReclaimArmedStateV1>,
    _mutation: &'a dyn MappingMutationAuthority,
}

impl UserPageTableReclaimPlan {
    /// Subtract only the separately retained export journal that the actual
    /// release-writer exclusion revalidates in this plan's exact root context.
    /// Ordinary leaf binding and the final complete-descriptor count check keep
    /// their existing equality; a copied count cannot grant this exception.
    pub(crate) fn exclude_initial_image_export_exact(
        &mut self,
        exclusion: &crate::protected_endpoint::initial_export::InitialImageExportMemoryExclusionV1<
            '_,
        >,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.initial_image_export_excluded || self.exact_user_leaves.is_some() {
            return Err(MappingLeaseKernelError::Busy);
        }
        let excluded = exclusion
            .excluded_leaf_count_exact(&self.context)
            .filter(|count| {
                *count != 0
                    && *count
                        <= abi::initial_image_export::INITIAL_IMAGE_EXPORT_MAX_PAGES_V1 as usize
            })
            .ok_or(MappingLeaseKernelError::Busy)?;
        let remaining = self
            .expected_nonzero_leaf_count
            .checked_sub(excluded)
            .ok_or(MappingLeaseKernelError::Busy)?;
        self.expected_nonzero_leaf_count = remaining;
        self.initial_image_export_excluded = true;
        Ok(())
    }

    pub(crate) const fn expected_nonzero_leaf_count(&self) -> usize {
        self.expected_nonzero_leaf_count
    }

    pub(crate) fn reclaim_physical_spans(&self) -> &[ReclaimPhysicalSpan] {
        &self.physical_spans
    }
}

#[allow(
    dead_code,
    reason = "composed last-root terminal consumes abort and proof-boundary surfaces"
)]
impl UserPageTableReclaimArmedStateV1 {
    fn abort(mut self) {
        self.abort_return_tokens();
        drop(self.plan.take());
        self.terminal = true;
    }

    /// Detach every exact user descriptor and flush translations while
    /// retaining all allocator returns.  The returned owner is the only value
    /// capable of performing the physical zero/return suffix.
    fn detach_descriptors_infallible(
        mut self,
        mut additional_returns: Option<UserAllocatorReturnBatchV1>,
    ) -> UserPageTableReclaimDetachedStateV1 {
        let plan = self
            .plan
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let page_return_tokens = self
            .page_return_tokens
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let bootinfo_return_token = self.bootinfo_return_token.take();
        // Transfer before the first descriptor store. An unknown terminal
        // cannot run Prepared Drop and cancel its root exclusion.
        let physical_exec_retirement = self
            .physical_exec_retirement
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .begin_detach();
        let l3_state = self
            .l3_state
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let block_pool = self
            .block_pool
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let page_pool = self
            .page_pool
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if let Some(batch) = additional_returns.as_mut() {
            batch.terminal = true;
        }

        // Move every exact return token into post-detach custody before the
        // first descriptor store. Pool guards remain local through TLBI, then
        // release in reverse acquisition order. Ledger ReturnReserved state
        // and non-free L3 ownership keep every physical identity unavailable
        // while MappingLease runs without an allocator lock inversion.
        let mut detached = UserPageTableReclaimDetachedStateV1 {
            plan: Some(plan),
            page_return_tokens: Some(page_return_tokens),
            bootinfo_return_token,
            additional_returns,
            final_shootdown_sequence: 0,
            reclaimed: false,
            _not_send_sync: PhantomData,
        };
        let plan = detached
            .plan
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let exact_low_user_blocks = if matches!(
            self.leaf_validation,
            UserPageTableLeafValidationV1::InventoriedExact
        ) {
            Some(
                plan.exact_low_user_blocks
                    .as_ref()
                    .unwrap_or_else(|| paging_post_effect_ack_fail_stop()),
            )
        } else {
            // Descriptor-cleared callers retain no user-data return batch.
            // Check the complete low table before the irreversible stores;
            // only the inventoried L3 links remain and are detached below.
            let low_l2 = plan.context.low_l2_ptr();
            for index in 0..512 {
                let descriptor = unsafe { (*low_l2).0[index] };
                if descriptor != 0 && !retained_low_l3_descriptor_matches(plan, index, descriptor) {
                    paging_post_effect_ack_fail_stop();
                }
            }
            None
        };

        if let Some(exact_low_user_blocks) = exact_low_user_blocks {
            let low_l2 = plan.context.low_l2_ptr();
            for block in exact_low_user_blocks {
                let index = ((block.va >> 21) & 0x1ff) as usize;
                // The exact full-table pass ran while this seal already owned
                // MappingLease exclusion. No fallible check or panic may occur
                // after the first descriptor store.
                unsafe { (*low_l2).0[index] = 0 };
            }
        }
        for entry in &plan.userhi_l3_tables {
            let parent = table_ptr_from_phys(PhysAddr::new(entry.parent_l2_phys));
            unsafe { (*parent).0[entry.index as usize] = 0 };
        }
        let l2_bootinfo = table_ptr_from_phys(PhysAddr::new(plan.l2_bootinfo_phys));
        if plan.bootinfo_desc != 0 {
            let l3_bootinfo = table_ptr_from_phys(PhysAddr::new(plan.l3_bootinfo_phys));
            unsafe {
                let base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
                for page_index in 0..plan.bootinfo_page_count as usize {
                    (*l3_bootinfo).0[base + page_index] = 0;
                }
            }
        }
        unsafe { (*l2_bootinfo).0[((BOOTINFO_UVA >> 21) & 0x1ff) as usize] = 0 };
        let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        detached.final_shootdown_sequence = completion.sequence();
        let physical_cutover = PhysicalExecRootCutoverReceiptV1 {
            root: plan.context.root_phys(),
            generation: plan.root_allocation_generation,
            completion,
        };

        drop(page_pool);
        drop(block_pool);
        drop(l3_state);
        // No allocator/L3 lock is held while updating physical protection.
        // All table identities are still return-reserved and non-free.
        physical_exec_retirement.complete_known(physical_cutover);

        self.terminal = true;
        detached
    }
}

impl UserPageTableReclaimDetachedStateV1 {
    /// Physical reclamation suffix.  Callers must already have consumed the
    /// exact MappingLease post-effect ACK (or be the descriptor-cleared
    /// initialization rollback path, which cannot carry terminal effects).
    fn reclaim_physical_infallible(mut self) {
        let plan = self
            .plan
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        // An exiting caller may still execute EL1 through the last owner's
        // low kernel mapping. Keep the root allocated until the local CPU
        // has a permanent translation for its vectors and kernel stack.
        if ttbr_base(unsafe { read_ttbr0() }) == plan.context.root_phys()
            && !install_permanent_parked_ttbr0()
        {
            paging_post_effect_ack_fail_stop();
        }
        let page_return_tokens = self
            .page_return_tokens
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let bootinfo_return_token = self.bootinfo_return_token.take();
        let mut additional_returns = self.additional_returns.take();

        // MappingLease has already consumed the exact post-effect ACK and
        // released its registry here. Reacquire allocator state only in the
        // canonical L3 -> block -> page order; no reverse pool -> registry
        // edge remains. Revalidate the retained non-free L3 ownership seal
        // before zeroing or publishing any slot back to the free list.
        let mut l3_state = USERHI12_L3_STATE.lock();
        if !revalidate_userhi_l3_reserved_returns_after_ack(
            &l3_state,
            &plan.userhi_l3_tables,
            plan.context.root_phys(),
            plan.root_allocation_generation,
        ) {
            paging_post_effect_ack_fail_stop();
        }
        let mut block_pool = USER_BLOCK_POOL.lock();
        let mut page_pool = USER_PAGE_POOL.lock();

        for entry in &plan.userhi_l3_tables {
            let table = table_ptr_from_phys(PhysAddr::new(entry.l3_phys));
            unsafe {
                ptr::write_bytes(table.cast::<u8>(), 0, core::mem::size_of::<PageTable>());
            }
            l3_state.owner_roots[entry.pool_index as usize] = 0;
            l3_state.owner_root_generations[entry.pool_index as usize] = 0;
            // SAFETY: arm validated the exact fixed-slot return seal,
            // including `free.len() + planned.len() <= pool_size`.
            unsafe { l3_state.free.push_unchecked(entry.pool_index as usize) };
        }
        if let Some(token) = bootinfo_return_token {
            block_pool.provenance.commit_return_infallible(token);
        }
        if let Some(batch) = additional_returns.as_mut() {
            for reservation in batch.block_returns.drain(..) {
                block_pool
                    .provenance
                    .commit_return_infallible(reservation.token);
            }
        }
        for token in page_return_tokens.slots.into_iter().flatten() {
            page_pool.provenance.commit_return_infallible(token);
        }
        if let Some(batch) = additional_returns.as_mut() {
            batch.commit_pages(&mut page_pool);
        }
        drop(additional_returns);
        drop(page_pool);
        drop(block_pool);
        drop(l3_state);
        self.reclaimed = true;
    }
}

impl Drop for UserPageTableReclaimDetachedStateV1 {
    fn drop(&mut self) {
        if !self.reclaimed {
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
include!("paging_image_replacement.rs");

impl UserPageTableReclaimArmedStateV1 {
    fn abort_return_tokens(&mut self) {
        if let Some(mut tokens) = self.page_return_tokens.take() {
            let page_pool = self
                .page_pool
                .as_mut()
                .expect("armed paging reclaim state must own page pool");
            tokens.abort_with_pool(page_pool);
        }
        if let Some(token) = self.bootinfo_return_token.take() {
            self.block_pool
                .as_mut()
                .expect("armed paging reclaim state must own block pool")
                .provenance
                .abort_return_infallible(token);
        }
        drop(self.page_pool.take());
        drop(self.block_pool.take());
        drop(self.l3_state.take());
        drop(self.physical_exec_retirement.take());
    }
}

#[cold]
#[track_caller]
fn paging_post_effect_ack_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PagingStopReason::PostEffectAck,
        &[],
    )
}

impl Drop for UserPageTableReclaimArmedStateV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.abort_return_tokens();
        drop(self.plan.take());
        self.terminal = true;
    }
}

#[allow(
    dead_code,
    reason = "descriptor-cleared paging terminal remains rollback-only"
)]
impl UserPageTableReclaimTerminalSealV1<'_> {
    /// Cross the last-root paging frontier.
    ///
    /// This path performs no allocation, inventory lookup, validation, or
    /// fallible operation. The armed seal owns exact allocator return tokens,
    /// while `_mutation` keeps the validated descriptors and reclaim spans
    /// exclusive until this consuming commit finishes.
    pub(crate) fn commit_infallible(self) {
        let Self {
            state,
            _mutation: _,
        } = self;
        state
            .detach_descriptors_infallible(None)
            .reclaim_physical_infallible();
    }
}

impl PreparedPageTableReclaimV1<'_> {
    /// Consume the exact-inventoried owner to detach all 4K/2M user mappings
    /// and complete its TLBI before returning table/BootInfo storage. The
    /// caller separately returns owned data pages from its exact receipts.
    /// No per-leaf writer, allocation, callback or recoverable branch remains.
    pub(crate) fn detach_all_descriptors_and_reclaim_infallible(mut self) {
        self.state
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .detach_descriptors_infallible(None)
            .reclaim_physical_infallible();
    }
}

impl Drop for PreparedPageTableReclaimV1<'_> {
    fn drop(&mut self) {
        // Armed-state Drop aborts every return token without descriptor
        // mutation.  This is the complete pre-frontier rollback.
        self.state.take();
    }
}

fn capture_translation_table_identity_seal<const TABLES: usize>(
    physicals: [u64; TABLES],
) -> Option<[AllocationIdentityV1; TABLES]> {
    let first_physical = *physicals.first()?;
    if physicals.iter().enumerate().any(|(index, physical)| {
        *physical == 0
            || *physical & 0xfff != 0
            || physicals[..index]
                .iter()
                .any(|previous| previous == physical)
    }) {
        return None;
    }
    let mut pool = USER_PAGE_POOL.lock();
    let first = pool.observe_translation_table(first_physical)?;
    if first.identity().domain() != AllocatorDomainV1::UserPage4K
        || first.identity().class() != AllocationClassV1::TranslationTable
        || first.identity().byte_len() != 4096
    {
        return None;
    }
    let mut identities = [first.identity(); TABLES];
    for (index, physical) in physicals.iter().copied().enumerate().skip(1) {
        let witness = pool.observe_translation_table(physical)?;
        if witness.identity().domain() != AllocatorDomainV1::UserPage4K
            || witness.identity().class() != AllocationClassV1::TranslationTable
            || witness.identity().physical_start() != physical
            || witness.identity().byte_len() != 4096
        {
            return None;
        }
        identities[index] = witness.identity();
    }
    Some(identities)
}

fn translation_table_identity_seal_is_current<const TABLES: usize>(
    expected: &[AllocationIdentityV1; TABLES],
) -> bool {
    let pool = USER_PAGE_POOL.lock();
    expected
        .iter()
        .all(|identity| pool.provenance.observe_live_exact(*identity).is_some())
}

// Created, checked and duplicated only for the single never-replaced USER_PAGE_POOL.
// The retirement count speeds up repeat observations; the pin/lifecycle owner
// and the per-operation mutation and physical checks still govern every effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TableIncarnation {
    allocation_id: u64,
    generation: u64,
}

impl TableIncarnation {
    fn is_live_at(self, pool: &UserPagePool, physical: u64) -> bool {
        pool.provenance
            .contains_translation_table_at(physical, self.allocation_id, self.generation)
    }
}

#[derive(Clone, Copy, Debug)]
struct ObservedRootTables {
    identities: [TableIncarnation; 2 + abi::aarch64_private_memory::L2_CONTEXT_PAGES],
    table_retirements: u64,
}

// The observation time does not change the root's structural identity.
impl PartialEq for ObservedRootTables {
    fn eq(&self, other: &Self) -> bool {
        self.identities == other.identities
    }
}
impl Eq for ObservedRootTables {}

impl ObservedRootTables {
    fn capture(
        identities: [AllocationIdentityV1; 2 + abi::aarch64_private_memory::L2_CONTEXT_PAGES],
    ) -> Option<Self> {
        let pool = USER_PAGE_POOL.lock();
        identities
            .iter()
            .all(|identity| {
                identity.class() == AllocationClassV1::TranslationTable
                    && identity.domain() == AllocatorDomainV1::UserPage4K
                    && identity.byte_len() == 4096
                    && pool.provenance.observe_live_exact(*identity).is_some()
            })
            .then(|| Self {
                identities: identities.map(|identity| TableIncarnation {
                    allocation_id: identity.allocation_id(),
                    generation: identity.generation(),
                }),
                table_retirements: pool.provenance.table_retirements(),
            })
    }

    fn is_current(&self, tables: &UserPageTables, l1_low: u64) -> bool {
        let physicals = [
            tables.l0_phys,
            l1_low,
            tables.l2_low_phys,
            tables.l2_userhi_phys,
            tables.l2_userhi13_phys,
        ]
        .into_iter()
        .chain(tables.l2_private_phys.iter().copied());
        let pool = USER_PAGE_POOL.lock();
        let current = pool.provenance.table_retirements();
        (current != u64::MAX && self.table_retirements == current)
            || self
                .identities
                .iter()
                .zip(physicals)
                .all(|(identity, physical)| identity.is_live_at(&pool, physical))
    }

    /// No translation table was retired since the capture and the root is
    /// the same live allocation: every table sealed then is still the table
    /// it named. A retirement, or a count that can no longer tell, is `false`.
    fn sealed_since_capture(&self, root: u64) -> bool {
        let pool = USER_PAGE_POOL.lock();
        let current = pool.provenance.table_retirements();
        current != u64::MAX
            && self.table_retirements == current
            && self.identities[0].is_live_at(&pool, root)
    }
}

/// What the last complete validation of one root found: the L1 under the
/// root and the sealed identity of every table of the context.
#[derive(Clone, Copy)]
struct ValidatedRootTablesV1 {
    tables: UserPageTables,
    l1_low_phys: u64,
    observed: ObservedRootTables,
}

const VALIDATED_ROOT_MEMO_ENTRIES_V1: usize = 4;
const VALIDATED_ROOT_MEMO_CPUS_V1: usize = 8;

/// The roots one CPU validated last. `busy` admits one user at a time: an
/// interrupt over a validation on the same CPU, or another thread of a host
/// test, validates in full and remembers nothing.
struct ValidatedRootMemoV1 {
    busy: AtomicBool,
    entries:
        core::cell::UnsafeCell<[Option<ValidatedRootTablesV1>; VALIDATED_ROOT_MEMO_ENTRIES_V1]>,
}

// SAFETY: `entries` is accessed only between winning `busy` and clearing it.
unsafe impl Sync for ValidatedRootMemoV1 {}

impl ValidatedRootMemoV1 {
    const fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            entries: core::cell::UnsafeCell::new([None; VALIDATED_ROOT_MEMO_ENTRIES_V1]),
        }
    }

    fn with_entry<T>(
        &self,
        root: u64,
        access: impl FnOnce(&mut Option<ValidatedRootTablesV1>) -> T,
    ) -> Option<T> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        // SAFETY: `busy` was won above and is cleared after this access.
        let entry = unsafe {
            &mut (*self.entries.get())[(root >> 12) as usize % VALIDATED_ROOT_MEMO_ENTRIES_V1]
        };
        let result = access(entry);
        self.busy.store(false, Ordering::Release);
        Some(result)
    }

    fn remembered(&self, tables: UserPageTables) -> Option<ValidatedRootTablesV1> {
        self.with_entry(tables.l0_phys, |entry| {
            entry.filter(|entry| entry.tables == tables)
        })
        .flatten()
    }

    fn remember(&self, validated: ValidatedRootTablesV1) {
        let _ = self.with_entry(validated.tables.l0_phys, |entry| *entry = Some(validated));
    }
}

static VALIDATED_ROOT_MEMOS_V1: [ValidatedRootMemoV1; VALIDATED_ROOT_MEMO_CPUS_V1] =
    [const { ValidatedRootMemoV1::new() }; VALIDATED_ROOT_MEMO_CPUS_V1];

fn validated_root_memo() -> &'static ValidatedRootMemoV1 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let cpu = crate::arch::aarch64::cpu::current_core_id();
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let cpu = 0;
    &VALIDATED_ROOT_MEMOS_V1[cpu % VALIDATED_ROOT_MEMO_CPUS_V1]
}

/// The root still links the L1, and the L1 the user L2 tables, of `tables`.
///
/// # Safety
///
/// `tables.l0_phys` and `l1_low_phys` must name live translation tables.
unsafe fn root_links_user_tables(tables: UserPageTables, l1_low_phys: u64) -> bool {
    unsafe {
        let l0 = table_const_ptr_from_phys(PhysAddr::new(tables.l0_phys));
        let l1_low = table_const_ptr_from_phys(PhysAddr::new(l1_low_phys));
        table_phys_from_desc((*l0).0[0]).map(PhysAddr::as_u64) == Some(l1_low_phys)
            && table_phys_from_desc((*l1_low).0[0]).map(PhysAddr::as_u64)
                == Some(tables.l2_low_phys)
            && table_phys_from_desc((*l1_low).0[12]).map(PhysAddr::as_u64)
                == Some(tables.l2_userhi_phys)
            && table_phys_from_desc((*l1_low).0[13]).map(PhysAddr::as_u64)
                == Some(tables.l2_userhi13_phys)
            && private_l2_descriptors_match(&*l1_low, &tables.l2_private_phys)
    }
}

fn exact_bootinfo_page_count_v1(content_len: usize) -> Option<u32> {
    let content_len = u64::try_from(content_len).ok()?;
    if content_len == 0
        || content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64
        || content_len > BLOCK_2M
    {
        return None;
    }
    u32::try_from(content_len.checked_add(4095)?.checked_div(4096)?)
        .ok()
        .filter(|page_count| (1..=512).contains(page_count))
}

fn bootinfo_leaf_descriptor_v1(identity: AllocationIdentityV1, page_index: u32) -> Option<u64> {
    if page_index >= 512
        || identity.domain() != AllocatorDomainV1::UserBlock2M
        || identity.class() != AllocationClassV1::BootInfoBlock
        || identity.byte_len() != BLOCK_2M
    {
        return None;
    }
    let physical = identity
        .physical_start()
        .checked_add(u64::from(page_index) * 4096)?;
    (physical < identity.physical_start().checked_add(identity.byte_len())?)
        .then(|| page_4k_desc(physical, ATTR_NORMAL_WB, SH_INNER, 0))
}

fn bootinfo_content_digest_for_identity_v1(
    identity: AllocationIdentityV1,
    content_len: usize,
) -> Result<abi::proof::Digest256, crate::proc::bootinfo_seal::BootInfoSealRejectV1> {
    let _page_count = exact_bootinfo_page_count_v1(content_len)
        .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidRange)?;
    if identity.domain() != AllocatorDomainV1::UserBlock2M
        || identity.class() != AllocationClassV1::BootInfoBlock
        || identity.byte_len() != BLOCK_2M
        || observe_user_block_allocation(identity.physical_start())
            .is_none_or(|witness| witness.identity() != identity)
    {
        return Err(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity);
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(
            phys_to_virt(identity.physical_start()) as *const u8,
            content_len,
        )
    };
    Ok(abi::bootinfo::bootinfo_content_digest_v1(bytes))
}

pub(crate) fn unpublished_bootinfo_content_digest_v1(
    storage: &UnpublishedBootInfoBlockOwnerV1,
    content_len: usize,
) -> Result<abi::proof::Digest256, crate::proc::bootinfo_seal::BootInfoSealRejectV1> {
    let identity = storage
        .identity()
        .ok_or(crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity)?;
    bootinfo_content_digest_for_identity_v1(identity, content_len)
}

fn exact_bootinfo_mapping_receipt_digest_v1(
    full_pid: u32,
    root: u64,
    root_generation: u64,
    identity: AllocationIdentityV1,
    page_count: u32,
    content_digest: abi::proof::Digest256,
    shootdown_sequence: u64,
) -> abi::proof::Digest256 {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.bootinfo-seal.mapping-receipt.v1\0");
    hasher.update(full_pid.to_le_bytes());
    hasher.update(root.to_le_bytes());
    hasher.update(root_generation.to_le_bytes());
    hasher.update(BOOTINFO_UVA.to_le_bytes());
    hasher.update(page_count.to_le_bytes());
    hasher.update(content_digest.as_bytes());
    hasher.update(shootdown_sequence.to_le_bytes());
    hasher.update(identity.allocation_id().to_le_bytes());
    hasher.update(identity.generation().to_le_bytes());
    for page_index in 0..page_count {
        let physical = identity.physical_start() + u64::from(page_index) * 4096;
        hasher.update(physical.to_le_bytes());
    }
    abi::proof::Digest256::from_bytes(hasher.finalize().into())
}

impl UnpublishedUserPageTablesOwnerV1 {
    /// Diagnostic comparison only: the caller retains this actual owner.
    #[cfg(feature = "image-fill-diagnostic")]
    pub(crate) fn diagnostic_table_identities(
        &self,
    ) -> Option<[AllocationIdentityV1; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT]> {
        self.exact_hierarchy_is_current()
            .then_some(*self.allocation_identities)
    }

    /// Observation only. The returned scalar snapshot cannot transfer or
    /// reclaim allocator custody.
    pub(crate) const fn tables(&self) -> UserPageTables {
        self.tables
    }

    /// Exact allocator generation of the retained root allocation. A copied
    /// scalar never grants mutation, publication, transfer, or reclaim
    /// authority.
    pub(crate) fn root_generation(&self) -> Option<u64> {
        self.exact_hierarchy_is_current()
            .then_some(self.allocation_identities[0].generation())
            .filter(|generation| *generation != 0)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Read-only comparison for the composed generation's split BootInfo
    /// custody. Ordinary root_generation deliberately still rejects detached
    /// owners. Both real owners, their allocator generations, physical content
    /// and every RO/NX leaf must remain exact; copied identity is not authority.
    pub(crate) fn root_generation_with_detached_bootinfo_exact(
        &self,
        owner: &UnpublishedBootInfoSealOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<u64> {
        if !owner.active
            || self.state != UnpublishedUserPageTablesStateV1::Allocated
            || !self.bootinfo_detached
            || self.bootinfo_identity.is_some()
            || self.bootinfo_seal.is_some()
            || self.bootinfo_full_pid != 0
            || self.bootinfo_page_count != 0
            || self.bootinfo_content_len != 0
            || !self.bootinfo_content_digest.is_zero()
            || !self.bootinfo_mapping_receipt_digest.is_zero()
            || self.bootinfo_shootdown_sequence != 0
            || self.tables.l0_phys != identity.root()
            || self.allocation_identities[0].generation() != identity.root_generation()
            || !self.detached_translation_hierarchy_is_current_exact_v1()
        {
            return None;
        }
        let retained = crate::proc::bootinfo_seal::BootInfoSealBindingSourceV1::
            retained_bootinfo_seal_parts_exact(
                owner,
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
            )?;
        if bootinfo_content_digest_for_identity_v1(owner.allocation_identity, owner.content_len)
            .ok()?
            != owner.seal_identity.content_digest
            || exact_bootinfo_mapping_receipt_digest_v1(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                owner.allocation_identity,
                owner.seal_identity.page_count,
                owner.seal_identity.content_digest,
                owner.seal_identity.shootdown_sequence,
            ) != owner.seal_identity.mapping_receipt_digest
        {
            return None;
        }
        let l3 = table_const_ptr_from_phys(PhysAddr::new(
            self.allocation_identities[7].physical_start(),
        ));
        let first = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        if !crate::proc::bootinfo_seal::bootinfo_leaf_table_512_is_exact_v1(
            first,
            owner.seal_identity.page_count,
            |ordinal| bootinfo_leaf_descriptor_v1(owner.allocation_identity, ordinal),
            |index| Some(unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*l3).0[index])) }),
        ) || !self.detached_translation_hierarchy_is_current_exact_v1()
            || crate::proc::bootinfo_seal::BootInfoSealBindingSourceV1::
                retained_bootinfo_seal_parts_exact(
                    owner,
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                ) != Some(retained)
        {
            return None;
        }
        Some(identity.root_generation())
    }

    fn protected_endpoint_bootinfo_draft_observation_v1(
        &self,
    ) -> AarchProtectedEndpointBootInfoDraftObservationV1 {
        let bootinfo_draft_unsealed = self.state == UnpublishedUserPageTablesStateV1::Allocated
            && self.bootinfo_identity.is_none()
            && self.bootinfo_full_pid == 0
            && self.bootinfo_page_count == 0
            && self.bootinfo_content_len == 0
            && self.bootinfo_content_digest.is_zero()
            && self.bootinfo_mapping_receipt_digest.is_zero()
            && self.bootinfo_shootdown_sequence == 0
            && self.bootinfo_seal.is_none()
            && !self.bootinfo_detached;
        let hierarchy_current = bootinfo_draft_unsealed && self.exact_hierarchy_is_current();
        AarchProtectedEndpointBootInfoDraftObservationV1 {
            tables: self.tables,
            root_generation: if hierarchy_current {
                self.allocation_identities[0].generation()
            } else {
                0
            },
            hierarchy_current,
            bootinfo_draft_unsealed,
        }
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1b exact BootInfo writer is connected by the Phase 6 N=2 compositor, not the current N=1 initial generation"
        )
    )]
    fn prepare_protected_endpoint_bootinfo_write_exact_v1(
        &self,
        generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        storage: &UnpublishedBootInfoBlockOwnerV1,
        content_len: usize,
        request: crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRequestV1,
    ) -> Result<
        AarchPreparedProtectedEndpointBootInfoWriteV1,
        crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1,
    > {
        use crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1;

        if !self.exact_hierarchy_is_current()
            || generation_identity.full_pid() != request.full_pid()
            || generation_identity.root() != self.tables.l0_phys
            || self.root_generation() != Some(generation_identity.root_generation())
            || self.bootinfo_identity.is_some()
            || self.bootinfo_detached
            || self.bootinfo_seal.is_some()
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
        }
        storage.prepare_protected_endpoint_write_exact_v1(generation_identity, content_len, request)
    }

    /// Revalidate one prepared draft without granting mutation authority.
    ///
    /// The exact N=2 compositor calls this for both participants before it
    /// applies the first byte to either unpublished BootInfo allocation.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains the AArch64 N=2 compositor while the Phase 6 production origin remains caller-zero"
        )
    )]
    fn revalidate_protected_endpoint_bootinfo_preimage_exact_v1(
        &self,
        generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        storage: &UnpublishedBootInfoBlockOwnerV1,
        prepared: &AarchPreparedProtectedEndpointBootInfoWriteV1,
    ) -> Result<(), crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1> {
        use crate::proc::bootinfo_seal::BootInfoProtectedEndpointWriteRejectV1;

        let storage_identity = storage
            .identity()
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity)?;
        if !self.exact_hierarchy_is_current()
            || generation_identity != prepared.generation_identity
            || generation_identity.full_pid() != prepared.rendered.full_pid()
            || generation_identity.root() != self.tables.l0_phys
            || self.root_generation() != Some(generation_identity.root_generation())
            || storage_identity != prepared.allocation_identity
            || self.bootinfo_identity.is_some()
            || self.bootinfo_detached
            || self.bootinfo_seal.is_some()
            || observe_user_block_allocation(storage_identity.physical_start())
                .is_none_or(|witness| witness.identity() != storage_identity)
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
        }
        let content_len = prepared.rendered.content_len();
        let bytes = unsafe {
            core::slice::from_raw_parts(
                phys_to_virt(storage_identity.physical_start()) as *const u8,
                content_len,
            )
        };
        let content_digest = bootinfo_content_digest_for_identity_v1(storage_identity, content_len)
            .map_err(|_| BootInfoProtectedEndpointWriteRejectV1::ContentChanged)?;
        if content_digest != prepared.rendered.pre_content_digest()
            || !prepared.rendered.preimage_matches_exact(bytes)
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::ContentChanged);
        }
        Ok(())
    }

    /// Read-only exact BootInfo seal binding retained by this move-only owner.
    /// The returned value is evidence identity only; all backing allocation
    /// custody remains in `self`.
    pub(crate) fn bootinfo_seal_identity(&self) -> Option<UnpublishedBootInfoSealIdentityV1> {
        let root_generation = self.root_generation()?;
        let receipt = self.bootinfo_seal?;
        receipt
            .matches_exact(
                self.bootinfo_full_pid,
                self.tables.l0_phys,
                root_generation,
                BOOTINFO_UVA,
                self.bootinfo_page_count,
                self.bootinfo_content_digest,
                self.bootinfo_mapping_receipt_digest,
                self.bootinfo_shootdown_sequence,
            )
            .then_some(UnpublishedBootInfoSealIdentityV1 {
                full_pid: self.bootinfo_full_pid,
                root: self.tables.l0_phys,
                root_generation,
                page_count: self.bootinfo_page_count,
                content_digest: self.bootinfo_content_digest,
                mapping_receipt_digest: self.bootinfo_mapping_receipt_digest,
                shootdown_sequence: self.bootinfo_shootdown_sequence,
            })
    }

    /// Capture only from this still-owned real seal, before Proc publication
    /// consumes the allocator owner. Re-read physical bytes and every exact
    /// RO/NX leaf; no caller's digest or token list is accepted as a seal.
    pub(crate) fn capture_readonly_cap_commitment(
        &self,
        input_digest: abi::proof::Digest256,
    ) -> Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1> {
        if self.state != UnpublishedUserPageTablesStateV1::Allocated
            || !self.exact_hierarchy_is_current()
        {
            return None;
        }
        let seal = self.bootinfo_seal_identity()?;
        let allocation = self.bootinfo_identity?;
        if observe_user_block_allocation(allocation.physical_start())
            .is_none_or(|w| w.identity() != allocation)
            || bootinfo_content_digest_for_identity_v1(allocation, self.bootinfo_content_len)
                .ok()?
                != seal.content_digest
        {
            return None;
        }
        let l3 = table_ptr_from_phys(PhysAddr::new(
            self.allocation_identities[7].physical_start(),
        ));
        let base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        for index in 0..512usize {
            let expected = if index >= base && index < base + seal.page_count as usize {
                bootinfo_leaf_descriptor_v1(allocation, (index - base) as u32)?
            } else {
                0
            };
            if unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*l3).0[index])) } != expected
            {
                return None;
            }
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                phys_to_virt(allocation.physical_start()) as *const u8,
                self.bootinfo_content_len,
            )
        };
        crate::cap::initial_image_readonly::SealedReadOnlyCapsV1::capture_sealed(
            seal.full_pid,
            seal.root,
            seal.root_generation,
            BOOTINFO_UVA,
            seal.page_count,
            input_digest,
            seal.mapping_receipt_digest,
            seal.shootdown_sequence,
            self.bootinfo_seal?,
            bytes,
        )
    }

    pub(crate) fn detach_bootinfo_seal_owner(
        &mut self,
    ) -> Result<UnpublishedBootInfoSealOwnerV1, MappingLeaseKernelError> {
        let seal_identity = self
            .bootinfo_seal_identity()
            .ok_or(MappingLeaseKernelError::Busy)?;
        if self.bootinfo_detached {
            return Err(MappingLeaseKernelError::Busy);
        }
        let allocation_identity = self
            .bootinfo_identity
            .ok_or(MappingLeaseKernelError::Busy)?;
        let seal = self.bootinfo_seal.ok_or(MappingLeaseKernelError::Busy)?;
        let content_len = self.bootinfo_content_len;
        self.bootinfo_identity = None;
        self.bootinfo_seal = None;
        self.bootinfo_full_pid = 0;
        self.bootinfo_page_count = 0;
        self.bootinfo_content_len = 0;
        self.bootinfo_content_digest = abi::proof::Digest256::zero();
        self.bootinfo_mapping_receipt_digest = abi::proof::Digest256::zero();
        self.bootinfo_shootdown_sequence = 0;
        self.bootinfo_detached = true;
        Ok(UnpublishedBootInfoSealOwnerV1 {
            seal_identity,
            allocation_identity,
            content_len,
            seal,
            active: true,
        })
    }

    pub(crate) fn reattach_bootinfo_seal_owner(
        &mut self,
        mut owner: UnpublishedBootInfoSealOwnerV1,
    ) -> Result<(), (MappingLeaseKernelError, UnpublishedBootInfoSealOwnerV1)> {
        let identity = owner.seal_identity;
        if !self.bootinfo_detached
            || self.state != UnpublishedUserPageTablesStateV1::Allocated
            || self.bootinfo_identity.is_some()
            || self.bootinfo_seal.is_some()
            || self.bootinfo_full_pid != 0
            || self.bootinfo_page_count != 0
            || self.bootinfo_content_len != 0
            || !self.bootinfo_content_digest.is_zero()
            || !self.bootinfo_mapping_receipt_digest.is_zero()
            || self.bootinfo_shootdown_sequence != 0
            || identity.root != self.tables.l0_phys
            || identity.root_generation != self.allocation_identities[0].generation()
            || identity.page_count == 0
            || identity.content_digest.is_zero()
            || identity.mapping_receipt_digest.is_zero()
            || identity.shootdown_sequence == 0
            || owner.allocation_identity.domain() != AllocatorDomainV1::UserBlock2M
            || owner.allocation_identity.class() != AllocationClassV1::BootInfoBlock
            || owner.allocation_identity.byte_len() != BLOCK_2M
            || observe_user_block_allocation(owner.allocation_identity.physical_start())
                .is_none_or(|witness| witness.identity() != owner.allocation_identity)
            || exact_bootinfo_page_count_v1(owner.content_len) != Some(identity.page_count)
            || !owner.seal.matches_exact(
                identity.full_pid,
                identity.root,
                identity.root_generation,
                BOOTINFO_UVA,
                identity.page_count,
                identity.content_digest,
                identity.mapping_receipt_digest,
                identity.shootdown_sequence,
            )
        {
            return Err((MappingLeaseKernelError::Busy, owner));
        }
        let observed_content = match bootinfo_content_digest_for_identity_v1(
            owner.allocation_identity,
            owner.content_len,
        ) {
            Ok(digest) => digest,
            Err(_) => return Err((MappingLeaseKernelError::Busy, owner)),
        };
        if observed_content != identity.content_digest {
            return Err((MappingLeaseKernelError::Busy, owner));
        }
        self.bootinfo_identity = Some(owner.allocation_identity);
        self.bootinfo_full_pid = identity.full_pid;
        self.bootinfo_page_count = identity.page_count;
        self.bootinfo_content_len = owner.content_len;
        self.bootinfo_content_digest = identity.content_digest;
        self.bootinfo_mapping_receipt_digest = identity.mapping_receipt_digest;
        self.bootinfo_shootdown_sequence = identity.shootdown_sequence;
        self.bootinfo_seal = Some(owner.seal);
        self.bootinfo_detached = false;
        if !self.exact_hierarchy_is_current() {
            core::mem::forget(owner);
            paging_post_effect_ack_fail_stop();
        }
        owner.active = false;
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Reserve all dynamic storage and MappingLease authority before the first
    /// unpublished descriptor effect. The lifetime prevents page-table owner
    /// transfer or reclamation until this transaction reaches a terminal.
    pub(crate) fn begin_unpublished_mapping_transaction<'owner>(
        &'owner mut self,
        ranges: &[(u64, u64)],
        mapping_capacity: usize,
    ) -> Result<UnpublishedUserMappingTransactionV1<'owner>, MappingLeaseKernelError> {
        let full_pid = self
            .bootinfo_seal_identity()
            .map(UnpublishedBootInfoSealIdentityV1::full_pid)
            .ok_or(MappingLeaseKernelError::Busy)?;
        self.begin_unpublished_mapping_transaction_for_full_pid_exact(
            full_pid,
            ranges,
            mapping_capacity,
        )
    }

    /// Begin the protected-endpoint journal while the exact generation and
    /// its BootInfo draft are both still unpublished.
    ///
    /// This is the only pre-seal mapping entrypoint. It accepts the move-only
    /// page-table owner plus the full generation identity, rejects every range
    /// overlapping the fixed BootInfo reservation, and does not weaken the
    /// ordinary post-seal transaction path above.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 exposes the pre-seal endpoint journal to the pending N=2 production compositor"
        )
    )]
    pub(crate) fn begin_unpublished_protected_endpoint_mapping_transaction<'owner>(
        &'owner mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        ranges: &[(u64, u64)],
        mapping_capacity: usize,
    ) -> Result<UnpublishedUserMappingTransactionV1<'owner>, MappingLeaseKernelError> {
        self.begin_unpublished_initial_image_mapping_transaction(identity, ranges, mapping_capacity)
    }

    /// Begin the fresh initial-image journal before the exact BootInfo pair is
    /// rendered and sealed.
    ///
    /// ELF and stack mappings are part of the same unpublished generation as
    /// the later BootInfo/endpoint composition.  This constructor retains the
    /// page-table owner and rejects BootInfo overlap; it does not publish a
    /// scalar image or manufacture mapping custody from an already-mutated
    /// hierarchy.
    pub(crate) fn begin_unpublished_initial_image_mapping_transaction<'owner>(
        &'owner mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        ranges: &[(u64, u64)],
        mapping_capacity: usize,
    ) -> Result<UnpublishedUserMappingTransactionV1<'owner>, MappingLeaseKernelError> {
        if identity.root() != self.tables.l0_phys
            || self.root_generation() != Some(identity.root_generation())
            || identity.cap_table_owner_generation() != u64::from(identity.full_pid())
            || self.bootinfo_identity.is_some()
            || self.bootinfo_detached
            || self.bootinfo_full_pid != 0
            || self.bootinfo_page_count != 0
            || self.bootinfo_content_len != 0
            || !self.bootinfo_content_digest.is_zero()
            || !self.bootinfo_mapping_receipt_digest.is_zero()
            || self.bootinfo_shootdown_sequence != 0
            || self.bootinfo_seal.is_some()
            || ranges.iter().any(|(start, len)| {
                !virtual_ranges_are_disjoint_exact_v1(
                    *start,
                    *len,
                    BOOTINFO_UVA,
                    BOOTINFO_RESERVED_PAGE_BYTES_V1,
                )
            })
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        self.begin_unpublished_mapping_transaction_for_full_pid_exact(
            identity.full_pid(),
            ranges,
            mapping_capacity,
        )
    }

    fn begin_unpublished_mapping_transaction_for_full_pid_exact<'owner>(
        &'owner mut self,
        full_pid: u32,
        ranges: &[(u64, u64)],
        mapping_capacity: usize,
    ) -> Result<UnpublishedUserMappingTransactionV1<'owner>, MappingLeaseKernelError> {
        if mapping_capacity == 0
            || ranges.is_empty()
            || mapping_capacity != ranges.len()
            || !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || !self.exact_hierarchy_is_current()
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let context = unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }
        .ok_or(MappingLeaseKernelError::Busy)?;
        if context.root_phys() != self.tables.l0_phys
            || context.root_allocation_generation() != self.allocation_identities[0].generation()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let mutation = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.tables.l0_phys,
            ranges,
        )?;
        let mut rollback_ranges = Vec::new();
        rollback_ranges
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        let mut journal = Vec::new();
        let mut exec_publications = Vec::new();
        let mut prepared_l3 = Vec::new();
        let mut published_l3 = Vec::new();
        journal
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        exec_publications
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        prepared_l3
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        published_l3
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| MappingLeaseKernelError::NoMemory)?;
        Ok(UnpublishedUserMappingTransactionV1 {
            full_pid,
            context,
            mutation,
            staged_addresses: Default::default(),
            journal,
            rollback_ranges,
            exec_publications,
            prepared_l3,
            published_l3,
            applied: 0,
            last_shootdown_sequence: 0,
            terminal: false,
            _owner: PhantomData,
        })
    }

    /// Install one bootstrap low-user block through this exact unpublished
    /// hierarchy. Allocator custody, hierarchy identity, and MappingLease
    /// exclusion remain bound to the move-only owner; no ambient TTBR0/current
    /// table state participates in authorization.
    pub(crate) fn map_bootstrap_user_block_2m_exact(
        &mut self,
        va: u64,
        phys: u64,
        executable: bool,
    ) -> Result<(), MappingLeaseKernelError> {
        if !self.exact_hierarchy_is_current() {
            return Err(MappingLeaseKernelError::Busy);
        }
        let mutation = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.tables.l0_phys,
            &[(va, BLOCK_2M)],
        )?;
        let context = unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }
        .ok_or(MappingLeaseKernelError::Busy)?;
        if unsafe { read_low_user_block_desc_in_context(&context, va, &mutation)? } != 0 {
            return Err(MappingLeaseKernelError::Busy);
        }
        let previous = unsafe {
            map_user_block_2m_guarded_in_context(&context, va, phys, executable, &mutation)?
        };
        if previous != 0 || !self.exact_hierarchy_is_current() {
            paging_post_effect_ack_fail_stop();
        }
        Ok(())
    }

    /// Publish exactly the content-bearing pages of one completed physical
    /// BootInfo blob as read-only, non-executable 4 KiB leaves.
    ///
    /// All identity, content, range, descriptor, and allocator checks complete
    /// before the first store. If any CAS fails, every installed prefix is
    /// rolled back and globally invalidated before an error is returned.
    pub(crate) fn seal_bootinfo_exact(
        &mut self,
        full_pid: u32,
        storage: UnpublishedBootInfoBlockOwnerV1,
        content_len: usize,
        expected_content_digest: abi::proof::Digest256,
    ) -> Result<
        (),
        (
            crate::proc::bootinfo_seal::BootInfoSealRejectV1,
            UnpublishedBootInfoBlockOwnerV1,
        ),
    > {
        let Some(identity) = storage.identity() else {
            return Err((
                crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity,
                storage,
            ));
        };
        if let Err(error) = self.seal_bootinfo_identity_exact(
            full_pid,
            identity,
            content_len,
            expected_content_digest,
        ) {
            return Err((error, storage));
        }
        let consumed = storage.consume_into_sealed_generation();
        if consumed != identity || self.bootinfo_identity != Some(identity) {
            paging_post_effect_ack_fail_stop();
        }
        Ok(())
    }

    fn seal_bootinfo_identity_exact(
        &mut self,
        full_pid: u32,
        identity: AllocationIdentityV1,
        content_len: usize,
        expected_content_digest: abi::proof::Digest256,
    ) -> Result<(), crate::proc::bootinfo_seal::BootInfoSealRejectV1> {
        use crate::proc::bootinfo_seal::{
            BootInfoSealReceiptV1, BootInfoSealRejectV1, ExactLeafPrefixApplyErrorV1,
            apply_exact_leaf_prefix_v1, rollback_exact_leaf_prefix_v1,
        };

        if content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
            return Err(BootInfoSealRejectV1::StructuralInvalid);
        }
        let page_count =
            exact_bootinfo_page_count_v1(content_len).ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let byte_len = u64::from(page_count)
            .checked_mul(4096)
            .ok_or(BootInfoSealRejectV1::InvalidRange)?;
        let bootinfo_l3_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        if bootinfo_l3_base
            .checked_add(page_count as usize)
            .is_none_or(|end| end > 512)
        {
            return Err(BootInfoSealRejectV1::InvalidRange);
        }
        if self.bootinfo_identity.is_some()
            || self.bootinfo_detached
            || self.bootinfo_full_pid != 0
            || self.bootinfo_page_count != 0
            || self.bootinfo_content_len != 0
            || !self.bootinfo_content_digest.is_zero()
            || !self.bootinfo_mapping_receipt_digest.is_zero()
            || self.bootinfo_shootdown_sequence != 0
            || self.bootinfo_seal.is_some()
            || !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || identity.domain() != AllocatorDomainV1::UserBlock2M
            || identity.class() != AllocationClassV1::BootInfoBlock
            || identity.byte_len() != BLOCK_2M
            || (identity.physical_start() & (BLOCK_2M - 1)) != 0
            || byte_len > identity.byte_len()
            || observe_user_block_allocation(identity.physical_start())
                .is_none_or(|witness| witness.identity() != identity)
            || !self.exact_hierarchy_is_current()
        {
            return Err(BootInfoSealRejectV1::InvalidIdentity);
        }
        let bootinfo_bytes = unsafe {
            core::slice::from_raw_parts(
                phys_to_virt(identity.physical_start()) as *const u8,
                content_len,
            )
        };
        abi::bootinfo::validate_bootinfo_blob_structure_v1(bootinfo_bytes)
            .map_err(|_| BootInfoSealRejectV1::StructuralInvalid)?;
        let observed_content = bootinfo_content_digest_for_identity_v1(identity, content_len)?;
        if expected_content_digest.is_zero() || observed_content != expected_content_digest {
            return Err(BootInfoSealRejectV1::DigestMismatch);
        }
        let mutation = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.tables.l0_phys,
            &[(BOOTINFO_UVA, byte_len)],
        )
        .map_err(|_| BootInfoSealRejectV1::MutationFailed)?;
        let context = unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }
        .ok_or(BootInfoSealRejectV1::MappingMismatch)?;
        if !context.permits_virtual_mutation(&mutation, BOOTINFO_UVA, byte_len)
            || !mutation.permits_physical_reclaim(identity.physical_start(), BLOCK_2M)
            || !self.exact_hierarchy_is_current()
        {
            return Err(BootInfoSealRejectV1::MutationFailed);
        }
        let l3_bootinfo_phys = self.allocation_identities[7].physical_start();
        let l3 = table_ptr_from_phys(PhysAddr::new(l3_bootinfo_phys));
        for index in 0..512usize {
            if unsafe { (*l3).0[index] } != 0 {
                return Err(BootInfoSealRejectV1::MappingMismatch);
            }
        }

        let install_result = apply_exact_leaf_prefix_v1(
            page_count,
            |page_index| {
                let index = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize + page_index as usize;
                let descriptor =
                    unsafe { &*core::ptr::addr_of!((*l3).0[index]).cast::<AtomicU64>() };
                let replacement = bootinfo_leaf_descriptor_v1(identity, page_index)
                    .ok_or(BootInfoSealRejectV1::InvalidRange)?;
                if compare_exchange_descriptor(descriptor, 0, replacement) {
                    Ok(())
                } else {
                    Err(BootInfoSealRejectV1::MutationFailed)
                }
            },
            |page_index| {
                let index = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize + page_index as usize;
                let descriptor =
                    unsafe { &*core::ptr::addr_of!((*l3).0[index]).cast::<AtomicU64>() };
                bootinfo_leaf_descriptor_v1(identity, page_index)
                    .is_some_and(|expected| compare_exchange_descriptor(descriptor, expected, 0))
            },
        );
        match install_result {
            Ok(()) => {}
            Err(ExactLeafPrefixApplyErrorV1::InstallRejected {
                error,
                rolled_back_count,
            }) => {
                if rolled_back_count != 0 {
                    let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
                    if !completion.is_complete() {
                        paging_post_effect_ack_fail_stop();
                    }
                }
                for index in 0..512usize {
                    if unsafe { (*l3).0[index] } != 0 {
                        paging_post_effect_ack_fail_stop();
                    }
                }
                return Err(error);
            }
            Err(ExactLeafPrefixApplyErrorV1::RollbackInvariant) => {
                paging_post_effect_ack_fail_stop();
            }
        }

        let installed = page_count;
        let rollback_prefix = |installed: u32| {
            if !rollback_exact_leaf_prefix_v1(installed, |page_index| {
                let index = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize + page_index as usize;
                let descriptor =
                    unsafe { &*core::ptr::addr_of!((*l3).0[index]).cast::<AtomicU64>() };
                bootinfo_leaf_descriptor_v1(identity, page_index)
                    .is_some_and(|expected| compare_exchange_descriptor(descriptor, expected, 0))
            }) {
                paging_post_effect_ack_fail_stop();
            }
            if installed != 0 {
                let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
                if !completion.is_complete() {
                    paging_post_effect_ack_fail_stop();
                }
            }
            for index in 0..512usize {
                if unsafe { (*l3).0[index] } != 0 {
                    paging_post_effect_ack_fail_stop();
                }
            }
        };
        let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if !completion.is_complete() {
            rollback_prefix(installed);
            return Err(BootInfoSealRejectV1::MutationFailed);
        }
        for index in 0..512usize {
            let expected =
                if index >= bootinfo_l3_base && index < bootinfo_l3_base + page_count as usize {
                    bootinfo_leaf_descriptor_v1(identity, (index - bootinfo_l3_base) as u32)
                        .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
                } else {
                    0
                };
            if unsafe { (*l3).0[index] } != expected {
                rollback_prefix(installed);
                return Err(BootInfoSealRejectV1::MappingMismatch);
            }
        }
        let sealed_content = match bootinfo_content_digest_for_identity_v1(identity, content_len) {
            Ok(digest) => digest,
            Err(error) => {
                rollback_prefix(installed);
                return Err(error);
            }
        };
        if sealed_content != expected_content_digest {
            rollback_prefix(installed);
            return Err(BootInfoSealRejectV1::DigestMismatch);
        }
        let root_generation = self.allocation_identities[0].generation();
        let mapping_receipt_digest = exact_bootinfo_mapping_receipt_digest_v1(
            full_pid,
            self.tables.l0_phys,
            root_generation,
            identity,
            page_count,
            sealed_content,
            completion.sequence(),
        );
        let receipt = match BootInfoSealReceiptV1::try_new(
            full_pid,
            self.tables.l0_phys,
            root_generation,
            BOOTINFO_UVA,
            page_count,
            sealed_content,
            mapping_receipt_digest,
            completion.sequence(),
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                rollback_prefix(installed);
                return Err(error);
            }
        };
        self.bootinfo_identity = Some(identity);
        self.bootinfo_full_pid = full_pid;
        self.bootinfo_page_count = page_count;
        self.bootinfo_content_len = content_len;
        self.bootinfo_content_digest = sealed_content;
        self.bootinfo_mapping_receipt_digest = mapping_receipt_digest;
        self.bootinfo_shootdown_sequence = completion.sequence();
        self.bootinfo_seal = Some(receipt);
        if !self.exact_hierarchy_is_current() {
            self.bootinfo_seal = None;
            self.bootinfo_shootdown_sequence = 0;
            self.bootinfo_mapping_receipt_digest = abi::proof::Digest256::zero();
            self.bootinfo_content_digest = abi::proof::Digest256::zero();
            self.bootinfo_content_len = 0;
            self.bootinfo_page_count = 0;
            self.bootinfo_full_pid = 0;
            self.bootinfo_identity = None;
            rollback_prefix(installed);
            return Err(BootInfoSealRejectV1::ReceiptInvalid);
        }
        Ok(())
    }

    fn exact_hierarchy_is_current(&self) -> bool {
        if self.state != UnpublishedUserPageTablesStateV1::Allocated || self.bootinfo_detached {
            return false;
        }
        let identities = &self.allocation_identities;
        let physicals: [u64; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT] =
            core::array::from_fn(|index| identities[index].physical_start());
        if !reclaim_table_phys_are_well_formed_and_unique(&physicals)
            || self.tables.l0_phys != physicals[0]
            || self.tables.l2_low_phys != physicals[3]
            || self.tables.l2_userhi_phys != physicals[4]
            || self.tables.l2_userhi13_phys != physicals[5]
            || self.tables.l2_private_phys != physicals[8..]
            || !translation_table_identity_seal_is_current(identities)
        {
            return false;
        }
        let (hierarchy_matches, l3_bootinfo) = unsafe {
            let l0 = table_const_ptr_from_phys(PhysAddr::new(physicals[0]));
            let l1_low = table_const_ptr_from_phys(PhysAddr::new(physicals[1]));
            let l1_boot = table_const_ptr_from_phys(PhysAddr::new(physicals[2]));
            let hierarchy_matches = table_phys_from_desc((*l0).0[0]).map(PhysAddr::as_u64)
                == Some(physicals[1])
                && table_phys_from_desc((*l0).0[((BOOTINFO_UVA >> 39) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[2])
                && table_phys_from_desc((*l1_low).0[0]).map(PhysAddr::as_u64) == Some(physicals[3])
                && table_phys_from_desc((*l1_low).0[12]).map(PhysAddr::as_u64)
                    == Some(physicals[4])
                && table_phys_from_desc((*l1_low).0[13]).map(PhysAddr::as_u64)
                    == Some(physicals[5])
                && private_l2_descriptors_match(&*l1_low, &self.tables.l2_private_phys)
                && table_phys_from_desc((*l1_boot).0[((BOOTINFO_UVA >> 30) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[6]);
            let l2_bootinfo = table_const_ptr_from_phys(PhysAddr::new(physicals[6]));
            let hierarchy_matches = hierarchy_matches
                && table_phys_from_desc((*l2_bootinfo).0[((BOOTINFO_UVA >> 21) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[7]);
            let l3_bootinfo = table_const_ptr_from_phys(PhysAddr::new(physicals[7]));
            (hierarchy_matches, l3_bootinfo)
        };
        let bootinfo_l3_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
        let bootinfo_matches = match (
            self.bootinfo_identity,
            self.bootinfo_page_count,
            self.bootinfo_seal,
        ) {
            (None, 0, None) => {
                self.bootinfo_full_pid == 0
                    && self.bootinfo_content_len == 0
                    && self.bootinfo_content_digest.is_zero()
                    && self.bootinfo_mapping_receipt_digest.is_zero()
                    && self.bootinfo_shootdown_sequence == 0
                    && (0..512usize).all(|index| unsafe { (*l3_bootinfo).0[index] == 0 })
            }
            (Some(identity), page_count, Some(receipt))
                if (1..=512).contains(&page_count)
                    && bootinfo_l3_base + page_count as usize <= 512 =>
            {
                identity.domain() == AllocatorDomainV1::UserBlock2M
                    && identity.class() == AllocationClassV1::BootInfoBlock
                    && identity.byte_len() == BLOCK_2M
                    && observe_user_block_allocation(identity.physical_start())
                        .is_some_and(|witness| witness.identity() == identity)
                    && exact_bootinfo_page_count_v1(self.bootinfo_content_len) == Some(page_count)
                    && !self.bootinfo_content_digest.is_zero()
                    && !self.bootinfo_mapping_receipt_digest.is_zero()
                    && self.bootinfo_shootdown_sequence != 0
                    && exact_bootinfo_mapping_receipt_digest_v1(
                        self.bootinfo_full_pid,
                        self.tables.l0_phys,
                        identities[0].generation(),
                        identity,
                        page_count,
                        self.bootinfo_content_digest,
                        self.bootinfo_shootdown_sequence,
                    ) == self.bootinfo_mapping_receipt_digest
                    && receipt.matches_exact(
                        self.bootinfo_full_pid,
                        self.tables.l0_phys,
                        identities[0].generation(),
                        BOOTINFO_UVA,
                        page_count,
                        self.bootinfo_content_digest,
                        self.bootinfo_mapping_receipt_digest,
                        self.bootinfo_shootdown_sequence,
                    )
                    && (0..512usize).all(|index| {
                        let expected = if index >= bootinfo_l3_base
                            && index < bootinfo_l3_base + page_count as usize
                        {
                            bootinfo_leaf_descriptor_v1(identity, (index - bootinfo_l3_base) as u32)
                                .unwrap_or(0)
                        } else {
                            0
                        };
                        unsafe { (*l3_bootinfo).0[index] == expected }
                    })
            }
            _ => false,
        };
        hierarchy_matches
            && bootinfo_matches
            && translation_table_identity_seal_is_current(identities)
    }

    /// Translation-table identity check for the narrow sealed/detached
    /// protected-endpoint rollback state.
    ///
    /// BootInfo leaf contents are intentionally not interpreted here: the
    /// retained descriptor journals validate those exact installed leaves
    /// before rollback and their exact zero preimages afterwards.
    fn detached_translation_hierarchy_is_current_exact_v1(&self) -> bool {
        if self.state != UnpublishedUserPageTablesStateV1::Allocated || !self.bootinfo_detached {
            return false;
        }
        let identities = &self.allocation_identities;
        let physicals: [u64; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT] =
            core::array::from_fn(|index| identities[index].physical_start());
        if !reclaim_table_phys_are_well_formed_and_unique(&physicals)
            || self.tables.l0_phys != physicals[0]
            || self.tables.l2_low_phys != physicals[3]
            || self.tables.l2_userhi_phys != physicals[4]
            || self.tables.l2_userhi13_phys != physicals[5]
            || self.tables.l2_private_phys != physicals[8..]
            || !translation_table_identity_seal_is_current(identities)
        {
            return false;
        }
        unsafe {
            let l0 = table_const_ptr_from_phys(PhysAddr::new(physicals[0]));
            let l1_low = table_const_ptr_from_phys(PhysAddr::new(physicals[1]));
            let l1_boot = table_const_ptr_from_phys(PhysAddr::new(physicals[2]));
            let l2_bootinfo = table_const_ptr_from_phys(PhysAddr::new(physicals[6]));
            table_phys_from_desc((*l0).0[0]).map(PhysAddr::as_u64) == Some(physicals[1])
                && table_phys_from_desc((*l0).0[((BOOTINFO_UVA >> 39) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[2])
                && table_phys_from_desc((*l1_low).0[0]).map(PhysAddr::as_u64) == Some(physicals[3])
                && table_phys_from_desc((*l1_low).0[12]).map(PhysAddr::as_u64) == Some(physicals[4])
                && table_phys_from_desc((*l1_low).0[13]).map(PhysAddr::as_u64) == Some(physicals[5])
                && private_l2_descriptors_match(&*l1_low, &self.tables.l2_private_phys)
                && table_phys_from_desc((*l1_boot).0[((BOOTINFO_UVA >> 30) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[6])
                && table_phys_from_desc((*l2_bootinfo).0[((BOOTINFO_UVA >> 21) & 0x1ff) as usize])
                    .map(PhysAddr::as_u64)
                    == Some(physicals[7])
        }
    }

    pub(crate) fn matches_proc_transfer_identity(
        &self,
        identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) -> bool {
        abi::proc::exact_pid_identity_is_valid_v1(identity.pid)
            && identity.root == self.tables.l0_phys
            && identity.address_revision != 0
            && self.bootinfo_full_pid == identity.pid
            && self.bootinfo_identity.is_some_and(|bootinfo_identity| {
                bootinfo_content_digest_for_identity_v1(
                    bootinfo_identity,
                    self.bootinfo_content_len,
                )
                .is_ok_and(|digest| digest == self.bootinfo_content_digest)
            })
            && self.bootinfo_seal.is_some_and(|receipt| {
                receipt.matches_exact(
                    identity.pid,
                    self.tables.l0_phys,
                    self.allocation_identities[0].generation(),
                    BOOTINFO_UVA,
                    self.bootinfo_page_count,
                    self.bootinfo_content_digest,
                    self.bootinfo_mapping_receipt_digest,
                    self.bootinfo_shootdown_sequence,
                )
            })
            && self.exact_hierarchy_is_current()
    }

    pub(crate) fn prepare_proc_transfer(
        self,
        identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) -> Result<PreparedUnpublishedUserPageTablesTransferV1, Self> {
        if !self.matches_proc_transfer_identity(identity) {
            return Err(self);
        }
        Ok(PreparedUnpublishedUserPageTablesTransferV1 {
            owner: Some(self),
            identity,
        })
    }

    /// Reclaim only this exact unpublished allocation generation.
    ///
    /// Every sealed identity is validated before the first table dereference;
    /// the full reclaim plan is then checked against the same nine table
    /// identities and exact optional BootInfo identity before mutation.
    pub(crate) fn reclaim_unpublished(mut self) -> Result<(), Self> {
        let root = self.tables.l0_phys;
        let Ok(mutation) =
            crate::memory::mapping_lease::acquire_deferred_mutation_guard_for_root(root)
        else {
            return Err(self);
        };
        if !self.exact_hierarchy_is_current() {
            return Err(self);
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }) else {
            return Err(self);
        };
        let Ok(plan) =
            (unsafe { preflight_reclaim_user_tables_and_bootinfo_in_context(&context, &mutation) })
        else {
            return Err(self);
        };
        if plan.translation_table_identities != self.allocation_identities[..]
            || plan.bootinfo_identity != self.bootinfo_identity
            || plan.bootinfo_page_count != self.bootinfo_page_count
        {
            return Err(self);
        }
        if unsafe { commit_reclaim_user_tables_and_bootinfo_plan(plan, &mutation) }.is_err() {
            return Err(self);
        }
        self.state = UnpublishedUserPageTablesStateV1::Consumed;
        Ok(())
    }
}

impl Drop for UnpublishedUserPageTablesOwnerV1 {
    fn drop(&mut self) {
        if self.state != UnpublishedUserPageTablesStateV1::Consumed {
            paging_post_effect_ack_fail_stop();
        }
    }
}

impl UnpublishedUserMappingTransactionV1<'_> {
    pub(crate) fn stage_userhi_page_exact(
        &mut self,
        va: u64,
        physical: u64,
        perm: u32,
        allocator_identity: Option<AllocationIdentityV1>,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.terminal
            || self.journal.len() == self.journal.capacity()
            || self.rollback_ranges.len() == self.rollback_ranges.capacity()
            || self
                .staged_addresses
                .contains(va, &self.journal, |entry| entry.va())
            || !self
                .context
                .permits_virtual_mutation(&self.mutation, va, 4096)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        if let Some(identity) = allocator_identity
            && (identity.domain() != AllocatorDomainV1::UserPage4K
                || identity.class() != AllocationClassV1::UserData
                || identity.byte_len() != 4096
                || identity.physical_start() != physical
                || observe_user_page_allocation_exact(identity)
                    .is_none_or(|witness| witness.identity() != identity))
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        let before =
            unsafe { inventory_user_page_desc_4k_in_context(&self.context, va)? }.unwrap_or(0);
        if before != 0 {
            return Err(MappingLeaseKernelError::Busy);
        }
        let after = userhi12_page_desc_4k(physical, perm, false)?;
        if let Some(permit) = crate::memory::physical_access::ExecPublicationPermit::for_descriptor(
            crate::memory::physical_access_core::PublicationKey {
                root: self.context.root_phys(),
                root_generation: self.context.root_allocation_generation(),
                va,
                len: 4096,
            },
            after,
            TABLE_ADDR_MASK,
        )
        .map_err(|error| match error {
            crate::memory::physical_access_core::ExecReserveError::StagingLimit
            | crate::memory::physical_access_core::ExecReserveError::PublicationLimit
            | crate::memory::physical_access_core::ExecReserveError::NonceExhausted => {
                MappingLeaseKernelError::RangeExhausted
            }
            crate::memory::physical_access_core::ExecReserveError::StagingStorage
            | crate::memory::physical_access_core::ExecReserveError::PublicationStorage => {
                MappingLeaseKernelError::NoMemory
            }
            _ => MappingLeaseKernelError::Busy,
        })? {
            self.exec_publications.push(permit);
        }

        self.rollback_ranges.push((va, 4096));
        self.journal
            .push(UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after });
        self.staged_addresses.appended(va, self.journal.len() - 1);
        Ok(())
    }

    pub(crate) fn stage_low_user_block_exact(
        &mut self,
        va: u64,
        identity: AllocationIdentityV1,
        executable: bool,
        writable: bool,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.terminal
            || self.journal.len() == self.journal.capacity()
            || self.rollback_ranges.len() == self.rollback_ranges.capacity()
            || self
                .staged_addresses
                .contains(va, &self.journal, |entry| entry.va())
            || identity.domain() != AllocatorDomainV1::UserBlock2M
            || identity.class() != AllocationClassV1::LowUserBlock
            || identity.byte_len() != BLOCK_2M
            || observe_user_block_allocation(identity.physical_start())
                .is_none_or(|witness| witness.identity() != identity)
            || !self
                .context
                .permits_virtual_mutation(&self.mutation, va, BLOCK_2M)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let before = unsafe { inventory_low_user_block_desc_in_context(&self.context, va)? };
        if before != 0 {
            return Err(MappingLeaseKernelError::Busy);
        }
        let after =
            settled_low_user_block_desc_2m(identity.physical_start(), executable, writable)?;
        if let Some(permit) = crate::memory::physical_access::ExecPublicationPermit::for_descriptor(
            crate::memory::physical_access_core::PublicationKey {
                root: self.context.root_phys(),
                root_generation: self.context.root_allocation_generation(),
                va,
                len: BLOCK_2M,
            },
            after,
            L2_BLOCK_ADDR_MASK,
        )
        .map_err(|_| MappingLeaseKernelError::Busy)?
        {
            self.exec_publications.push(permit);
        }

        self.rollback_ranges.push((va, BLOCK_2M));
        self.journal
            .push(UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, before, after });
        self.staged_addresses.appended(va, self.journal.len() - 1);
        Ok(())
    }

    fn record_shootdown_or_fail_stop(&mut self, receipt: ExactDescriptorMutationReceiptV1) {
        let sequence = receipt
            .final_shootdown_sequence()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if !receipt.has_completed_inner_shareable_shootdown()
            || sequence <= self.last_shootdown_sequence
        {
            paging_post_effect_ack_fail_stop();
        }
        self.last_shootdown_sequence = sequence;
    }

    fn rollback_applied_or_fail_stop(&mut self) {
        while self.applied != 0 {
            let index = self.applied - 1;
            let entry = self.journal[index];
            let receipt = match entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after } => unsafe {
                    replace_user_page_desc_4k_exact_guarded_in_context(
                        &self.context,
                        va,
                        Some(after),
                        Some(before),
                        &self.mutation,
                    )
                },
                UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, before, after } => unsafe {
                    replace_low_user_block_desc_2m_exact_guarded_in_context(
                        &self.context,
                        va,
                        after,
                        before,
                        &self.mutation,
                    )
                },
            };
            let receipt = receipt.unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
            self.record_shootdown_or_fail_stop(receipt);
            self.applied = index;
        }
        while let Some(owner) = self.published_l3.pop() {
            let completion = unsafe { owner.rollback_or_fail_stop(&self.context, &self.mutation) };
            if !completion.is_complete() || completion.sequence() <= self.last_shootdown_sequence {
                paging_post_effect_ack_fail_stop();
            }
            self.last_shootdown_sequence = completion.sequence();
        }
    }

    pub(crate) fn apply(&mut self) -> Result<(), MappingLeaseKernelError> {
        if self.terminal
            || self.applied != 0
            || self.journal.is_empty()
            || self.journal.len() != self.journal.capacity()
            || !self.context.allocation_seal_is_current()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        // Staged leaves mostly arrive in address order: the region of the
        // previous leaf answers for the next without a search of the list.
        let mut previous_region = None;
        for entry in self.journal.iter().copied() {
            let UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, .. } = entry else {
                continue;
            };
            let l2_region_base = va & !(BLOCK_2M - 1);
            if previous_region == Some(l2_region_base) {
                continue;
            }
            previous_region = Some(l2_region_base);
            if self
                .prepared_l3
                .iter()
                .any(|owner| owner.l2_region_base() == l2_region_base)
            {
                continue;
            }
            if let Some(owner) =
                unsafe { prepare_user_l3_table_for_leaf(&self.context, va, &self.mutation) }?
            {
                self.prepared_l3.push(owner);
            }
        }
        while let Some(owner) = self.prepared_l3.pop() {
            let published = unsafe { owner.publish(&self.context, &self.mutation) }.map_err(
                |(error, owner)| {
                    drop(owner);
                    error
                },
            )?;
            self.published_l3.push(published);
        }
        // This root is unpublished: no CPU has had it installed, so a missing
        // leaf has no cached translation. Its install leaves the broadcast to
        // one shootdown after the last store instead of one per page, which
        // would also empty every other CPU's TLB once per page.
        let mut installs_await_broadcast = false;
        for index in 0..self.journal.len() {
            let entry = self.journal[index];
            let effect = match entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K {
                    va,
                    before: 0,
                    after,
                } => unsafe {
                    install_unpublished_leaf_in_context(&self.context, va, after, &self.mutation)
                },
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after } => unsafe {
                    replace_user_page_desc_4k_exact_guarded_in_context(
                        &self.context,
                        va,
                        Some(before),
                        Some(after),
                        &self.mutation,
                    )
                },
                UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, before, after } => unsafe {
                    replace_low_user_block_desc_2m_exact_guarded_in_context(
                        &self.context,
                        va,
                        before,
                        after,
                        &self.mutation,
                    )
                },
            };
            match effect {
                Ok(receipt) if receipt.is_unpublished_install() => {
                    if !receipt.has_completed_inner_shareable_shootdown() {
                        paging_post_effect_ack_fail_stop();
                    }
                    installs_await_broadcast = true;
                    self.applied = index + 1;
                }
                Ok(receipt) => {
                    self.record_shootdown_or_fail_stop(receipt);
                    self.applied = index + 1;
                }
                Err(ExactDescriptorMutationErrorV1::MutationZero(error)) => {
                    self.rollback_applied_or_fail_stop();
                    return Err(error);
                }
                Err(ExactDescriptorMutationErrorV1::UnknownOutcome) => {
                    paging_post_effect_ack_fail_stop()
                }
            }
        }
        if installs_await_broadcast {
            let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
            if !completion.is_complete() || completion.sequence() <= self.last_shootdown_sequence {
                paging_post_effect_ack_fail_stop();
            }
            self.last_shootdown_sequence = completion.sequence();
        }
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Validate and hand off under the original mutation guard. A failed
    /// readback rolls back through this transaction's allocation-complete
    /// journal; it never asks the heap to reconstruct recovery ranges.
    pub(crate) fn commit_to_closed_proc_exact(
        self,
    ) -> Result<PrevalidatedClosedProcUnpublishedMappingsV1, MappingLeaseKernelError> {
        if self.terminal
            || self.applied == 0
            || self.applied != self.journal.len()
            || self.rollback_ranges.len() != self.journal.len()
            || self.last_shootdown_sequence == 0
            || !self.context.allocation_seal_is_current()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        for (entry, range) in self.journal.iter().zip(&self.rollback_ranges) {
            if *range != (entry.va(), entry.byte_len()) {
                return Err(MappingLeaseKernelError::Invalid);
            }
            let (observed, expected) = match *entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, after, .. } => (
                    unsafe {
                        read_user_page_desc_4k_in_context(&self.context, va, &self.mutation)
                    }?
                    .unwrap_or(0),
                    after,
                ),
                UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, after, .. } => (
                    unsafe {
                        read_low_user_block_desc_in_context(&self.context, va, &self.mutation)
                    }?,
                    after,
                ),
            };
            if observed != expected {
                return Err(MappingLeaseKernelError::Busy);
            }
        }
        let mapping_count =
            u32::try_from(self.journal.len()).map_err(|_| MappingLeaseKernelError::Invalid)?;
        let receipt = UnpublishedMappingsTerminalReceiptV1 {
            root: self.context.root_phys(),
            root_generation: self.context.root_allocation_generation(),
            mapping_count,
            final_shootdown_sequence: self.last_shootdown_sequence,
        };
        let mappings = self.commit()?;
        Ok(PrevalidatedClosedProcUnpublishedMappingsV1 {
            mappings: Some(mappings),
            receipt,
        })
    }

    pub(crate) fn commit(
        mut self,
    ) -> Result<CommittedUnpublishedForkMappingsV1, MappingLeaseKernelError> {
        if self.terminal
            || self.applied != self.journal.len()
            || self.applied == 0
            || self.last_shootdown_sequence == 0
            || !self.context.allocation_seal_is_current()
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        while let Some(owner) = self.published_l3.pop() {
            owner.commit();
        }
        self.applied = 0;
        self.terminal = true;
        Ok(CommittedUnpublishedForkMappingsV1 {
            root: self.context.root_phys(),
            root_generation: self.context.root_allocation_generation(),
            journal: core::mem::take(&mut self.journal),
            rollback_ranges: core::mem::take(&mut self.rollback_ranges),
            final_shootdown_sequence: self.last_shootdown_sequence,
            active: true,
        })
    }

    /// Commit one exact protected-endpoint effect without discarding upper
    /// table rollback custody.
    ///
    /// Every validation and descriptor read uses the transaction's existing
    /// mutation guard. Failure returns the unchanged transaction, whose Drop
    /// reverses both leaves and any newly published L3 table descriptors.
    #[allow(
        dead_code,
        reason = "Phase 5 retains the architecture effect owner before the Phase 6 lifecycle caller"
    )]
    pub(crate) fn commit_protected_endpoint(
        mut self,
        spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    ) -> Result<CommittedUnpublishedUserMappingsV1, (MappingLeaseKernelError, Self)> {
        if self.terminal
            || self.applied != self.journal.len()
            || self.applied == 0
            || !self.prepared_l3.is_empty()
            || self.last_shootdown_sequence == 0
            || !self.context.allocation_seal_is_current()
            || !protected_endpoint_journal_matches_exact(
                self.full_pid,
                self.context.root_phys(),
                self.context.root_allocation_generation(),
                &self.journal,
                self.last_shootdown_sequence,
                spec,
                &self.context,
                &self.mutation,
            )
            || !self
                .published_l3
                .iter()
                .all(|owner| owner.resident_exact(&self.context))
        {
            return Err((MappingLeaseKernelError::Invalid, self));
        }
        let owner = CommittedUnpublishedUserMappingsV1 {
            spec,
            full_pid: self.full_pid,
            tables: self.context.tables(),
            root: self.context.root_phys(),
            root_generation: self.context.root_allocation_generation(),
            journal: core::mem::take(&mut self.journal),
            published_l3: core::mem::take(&mut self.published_l3),
            final_shootdown_sequence: self.last_shootdown_sequence,
            active: true,
        };
        self.applied = 0;
        self.terminal = true;
        Ok(owner)
    }
}

impl Drop for UnpublishedUserMappingTransactionV1<'_> {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.rollback_applied_or_fail_stop();
        self.terminal = true;
    }
}

impl CommittedUnpublishedForkMappingsV1 {
    fn matches_owner_exact(&self, owner: &UnpublishedUserPageTablesOwnerV1) -> bool {
        self.active
            && !self.journal.is_empty()
            && self.root != 0
            && self.root_generation != 0
            && owner.tables.l0_phys == self.root
            && owner.root_generation() == Some(self.root_generation)
    }

    fn ranges(&self) -> Result<&[(u64, u64)], MappingLeaseKernelError> {
        if self.rollback_ranges.len() != self.journal.len()
            || self
                .journal
                .iter()
                .zip(&self.rollback_ranges)
                .any(|(entry, range)| *range != (entry.va(), entry.byte_len()))
        {
            return Err(MappingLeaseKernelError::Invalid);
        }
        Ok(&self.rollback_ranges)
    }

    pub(crate) fn rollback_or_fail_stop(
        mut self,
        owner: &mut UnpublishedUserPageTablesOwnerV1,
    ) -> UnpublishedMappingsTerminalReceiptV1 {
        if !self.matches_owner_exact(owner) {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        let ranges = self
            .ranges()
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        let context = unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                owner.tables,
            )
        }
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let mutation =
            crate::memory::mapping_lease::acquire_mutation_guard_for_root(self.root, &ranges)
                .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        let mut final_sequence = self.final_shootdown_sequence;
        for entry in self.journal.iter().copied().rev() {
            let effect = match entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after } => unsafe {
                    replace_user_page_desc_4k_exact_guarded_in_context(
                        &context,
                        va,
                        Some(after),
                        Some(before),
                        &mutation,
                    )
                },
                UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, before, after } => unsafe {
                    replace_low_user_block_desc_2m_exact_guarded_in_context(
                        &context, va, after, before, &mutation,
                    )
                },
            };
            let receipt = effect.unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
            let sequence = receipt
                .final_shootdown_sequence()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            if !receipt.has_completed_inner_shareable_shootdown() || sequence <= final_sequence {
                paging_post_effect_ack_fail_stop();
            }
            final_sequence = sequence;
        }
        let receipt = UnpublishedMappingsTerminalReceiptV1 {
            root: self.root,
            root_generation: self.root_generation,
            mapping_count: u32::try_from(self.journal.len())
                .unwrap_or_else(|_| paging_post_effect_ack_fail_stop()),
            final_shootdown_sequence: final_sequence,
        };
        self.active = false;
        receipt
    }

    pub(crate) fn handoff_to_closed_proc_exact(
        self,
        owner: &UnpublishedUserPageTablesOwnerV1,
    ) -> Result<PrevalidatedClosedProcUnpublishedMappingsV1, (MappingLeaseKernelError, Self)> {
        if !self.matches_owner_exact(owner) {
            return Err((MappingLeaseKernelError::Busy, self));
        }
        let ranges = match self.ranges() {
            Ok(ranges) => ranges,
            Err(error) => return Err((error, self)),
        };
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                owner.tables,
            )
        }) else {
            return Err((MappingLeaseKernelError::Busy, self));
        };
        let mutation =
            match crate::memory::mapping_lease::acquire_mutation_guard_for_root(self.root, &ranges)
            {
                Ok(mutation) => mutation,
                Err(error) => return Err((error, self)),
            };
        for entry in self.journal.iter().copied() {
            let current = match entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, .. } => {
                    unsafe { read_user_page_desc_4k_in_context(&context, va, &mutation) }
                        .map(|descriptor| descriptor.unwrap_or(0))
                }
                UnpublishedMappingJournalEntryV1::LowUserBlock2M { va, .. } => unsafe {
                    read_low_user_block_desc_in_context(&context, va, &mutation)
                },
            };
            let expected = match entry {
                UnpublishedMappingJournalEntryV1::UserHiLeaf4K { after, .. }
                | UnpublishedMappingJournalEntryV1::LowUserBlock2M { after, .. } => after,
            };
            if current != Ok(expected) {
                return Err((MappingLeaseKernelError::Busy, self));
            }
        }
        let mapping_count = match u32::try_from(self.journal.len()) {
            Ok(count) => count,
            Err(_) => return Err((MappingLeaseKernelError::Busy, self)),
        };
        let receipt = UnpublishedMappingsTerminalReceiptV1 {
            root: self.root,
            root_generation: self.root_generation,
            mapping_count,
            final_shootdown_sequence: self.final_shootdown_sequence,
        };
        Ok(PrevalidatedClosedProcUnpublishedMappingsV1 {
            mappings: Some(self),
            receipt,
        })
    }
}

impl Drop for CommittedUnpublishedForkMappingsV1 {
    fn drop(&mut self) {
        if self.active {
            paging_post_effect_ack_fail_stop();
        }
    }
}

fn initial_image_export_journal_matches_exact_with_readers_v1(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: &[AllocationIdentityV1],
    journal: &[UnpublishedMappingJournalEntryV1],
    final_shootdown_sequence: u64,
    context: &AddressSpaceMutationContext,
    observe: impl FnMut(u64) -> Option<AllocationIdentityV1>,
    mut descriptor_at: impl FnMut(u64) -> Result<Option<u64>, MappingLeaseKernelError>,
) -> bool {
    // Read the actual context on every call. These observations only constrain
    // readback; they cannot replace the caller's root or mutation authority.
    if context.root_phys() != identity.root()
        || context.root_allocation_generation() != identity.root_generation()
    {
        return false;
    }
    let observation = InitialImageExportJournalObservationV1 {
        root: context.root_phys(),
        root_generation: context.root_allocation_generation(),
        allocation_seal_is_current: context.allocation_seal_is_current(),
        final_shootdown_sequence,
        journal_len: journal.len(),
    };
    initial_image_export_journal_observations_match_exact_v1(
        identity,
        regions,
        allocations,
        observation,
        observe,
        |index| match journal.get(index).copied() {
            Some(UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after }) => {
                Some((va, before, after))
            }
            _ => None,
        },
        |physical, perms| userhi12_page_desc_4k(physical, perms, false).ok(),
        |va| descriptor_at(va).ok().flatten(),
    )
}

fn initial_image_export_journal_matches_exact_v1(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    regions: &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    allocations: &[AllocationIdentityV1],
    journal: &[UnpublishedMappingJournalEntryV1],
    final_shootdown_sequence: u64,
    context: &AddressSpaceMutationContext,
    mutation: &dyn MappingMutationAuthority,
) -> bool {
    initial_image_export_journal_matches_exact_with_readers_v1(
        identity,
        regions,
        allocations,
        journal,
        final_shootdown_sequence,
        context,
        |physical| observe_user_page_allocation(physical).map(|witness| witness.identity()),
        |va| unsafe { read_user_page_desc_4k_in_context(context, va, mutation) },
    )
}

impl InitialImageExportMappingsOwnerV1 {
    pub(crate) fn resident_with_pinned_context_and_pair_exact(
        &self,
        pinned: &crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
        pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    ) -> bool {
        let Some(InitialImageExportMappingsPhaseV1::VisibleRetained { address_revision }) =
            self.phase
        else {
            return false;
        };
        let context = pinned.context();
        if !pinned.revalidate()
            || !context.allocation_seal_is_current()
            || pinned.pid() != self.identity.full_pid()
            || pinned.address_revision() != address_revision
            || context.tables() != self.tables
            || context.root_phys() != self.identity.root()
            || context.root_allocation_generation() != self.identity.root_generation()
            || !pair.roots_exact().contains(&context.root_phys())
            || !pair.revalidate_exact(pair.roots_exact())
        {
            return false;
        }
        initial_image_export_journal_matches_exact_with_readers_v1(
            self.identity,
            &self.regions,
            &self.allocations,
            &self.journal,
            self.final_shootdown_sequence,
            context,
            |physical| observe_user_page_allocation(physical).map(|w| w.identity()),
            |va| unsafe { inventory_user_page_desc_4k_in_context(context, va) },
        )
    }
    /// Read-only inventory under the actual release writer. Unlike a mutation
    /// permit this cannot remove mappings or waive the main lease exclusion.
    pub(crate) fn resident_with_release_writer_exact(
        &self,
        writer: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
        expected_context: &AddressSpaceMutationContext,
    ) -> bool {
        let Some(InitialImageExportMappingsPhaseV1::VisibleRetained { address_revision }) =
            self.phase
        else {
            return false;
        };
        if !writer.is_release_writer_bound_identity_exact(
            crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1 {
                pid: self.identity.full_pid(),
                root: self.identity.root(),
                address_revision,
            },
        ) {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_proc_release_writer_unchecked(
                self.tables,
                self.identity.full_pid(),
                writer,
            )
        }) else {
            return false;
        };
        if context.tables() != expected_context.tables()
            || context.root_allocation_generation() != expected_context.root_allocation_generation()
        {
            return false;
        }
        initial_image_export_journal_matches_exact_with_readers_v1(
            self.identity,
            &self.regions,
            &self.allocations,
            &self.journal,
            self.final_shootdown_sequence,
            &context,
            |physical| observe_user_page_allocation(physical).map(|witness| witness.identity()),
            |va| unsafe { inventory_user_page_desc_4k_in_context(&context, va) },
        )
    }

    /// Observation for exact registry binding, never a publication capability.
    pub(crate) const fn generation_identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) const fn regions(
        &self,
    ) -> &[abi::initial_image_export::InitialImageExportRegionProjectionV1;
         abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1] {
        &self.regions
    }

    pub(crate) fn leaf_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.journal
            .iter()
            .map(|entry| (entry.va(), entry.byte_len()))
    }

    /// A copied receipt can only close the lease when this actual owner has
    /// completed its own exact rollback; another journal cannot stand in for it.
    pub(crate) fn terminal_receipt_is_exact(
        &self,
        receipt: UnpublishedMappingsTerminalReceiptV1,
    ) -> bool {
        self.phase.is_none()
            && self.published_l3.is_empty()
            && receipt.root() == self.identity.root()
            && receipt.root_generation() == self.identity.root_generation()
            && usize::try_from(receipt.mapping_count()).ok() == Some(self.journal.len())
            && receipt.final_shootdown_sequence() != 0
            && receipt.final_shootdown_sequence() == self.final_shootdown_sequence
    }

    fn ranges(
        &self,
    ) -> [(u64, u64); abi::initial_image_export::INITIAL_IMAGE_EXPORT_REGION_COUNT_V1] {
        self.regions
            .map(|region| (region.start_va, region.byte_len))
    }

    fn matches_unpublished_root_exact(&self, owner: &UnpublishedUserPageTablesOwnerV1) -> bool {
        self.phase == Some(InitialImageExportMappingsPhaseV1::Hidden)
            && owner.tables() == self.tables
            && owner.root_generation() == Some(self.identity.root_generation())
            && owner.tables().l0_phys == self.identity.root()
    }

    fn resident_in_context_exact(
        &self,
        context: &AddressSpaceMutationContext,
        mutation: &dyn MappingMutationAuthority,
    ) -> bool {
        matches!(
            self.phase,
            Some(InitialImageExportMappingsPhaseV1::Hidden)
                | Some(InitialImageExportMappingsPhaseV1::VisibleRetained { .. })
        ) && context.tables() == self.tables
            && initial_image_export_journal_matches_exact_v1(
                self.identity,
                &self.regions,
                &self.allocations,
                &self.journal,
                self.final_shootdown_sequence,
                context,
                mutation,
            )
            && self
                .published_l3
                .iter()
                .all(|l3| l3.resident_exact(context))
    }

    /// Readback before registry enrollment, borrowed from the actual root owner.
    pub(crate) fn resident_with_unpublished_root_exact(
        &self,
        owner: &UnpublishedUserPageTablesOwnerV1,
    ) -> bool {
        if !self.matches_unpublished_root_exact(owner) {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                owner.tables(),
            )
        }) else {
            return false;
        };
        let Ok(mutation) = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.identity.root(),
            &self.ranges(),
        ) else {
            return false;
        };
        self.resident_in_context_exact(&context, &mutation)
    }

    /// Readback after registry enrollment uses the exact retained lease permit.
    pub(crate) fn resident_with_unpublished_root_and_permit_exact(
        &self,
        owner: &UnpublishedUserPageTablesOwnerV1,
        mutation: &crate::memory::mapping_lease::InitialImageExportMappingMutationPermitV1<'_>,
    ) -> bool {
        if !self.matches_unpublished_root_exact(owner) {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                owner.tables(),
            )
        }) else {
            return false;
        };
        self.resident_in_context_exact(&context, mutation)
    }

    /// The real publish_creating pin binds the one-way retention transition.
    /// A copied pid/root, prospective publication, or host verdict cannot do so.
    pub(crate) fn mark_visible_retained(
        &mut self,
        pin: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        mutation: &crate::memory::mapping_lease::InitialImageExportMappingMutationPermitV1<'_>,
    ) -> Result<(), MappingLeaseKernelError> {
        if self.phase != Some(InitialImageExportMappingsPhaseV1::Hidden) {
            return Err(MappingLeaseKernelError::Busy);
        }
        let validation = (|| {
            if pin.pid() != self.identity.full_pid()
                || pin.root() != self.identity.root()
                || pin.address_revision() == 0
                || !pin.revalidate()
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            // The real Proc pin retains the transferred root; the context also
            // checks its allocator generation before dereferencing the tables.
            let context = unsafe {
                AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                    self.tables,
                )
            }
            .ok_or(MappingLeaseKernelError::Busy)?;
            if !self.resident_in_context_exact(&context, mutation) || !pin.revalidate() {
                return Err(MappingLeaseKernelError::Busy);
            }
            Ok(())
        })();
        if let Err(error) = validation {
            // Publication already occurred. An unsuccessful handoff must never
            // leave this owner armed for unpublished-root Drop rollback.
            self.phase = Some(InitialImageExportMappingsPhaseV1::PoisonRetained);
            return Err(error);
        }
        // The actual Proc root now owns the installed upper hierarchy, just as
        // for a normal committed mapping. Only hidden rollback removes new L3
        // tables. Visible retirement removes this journal's leaves; later root
        // reclamation owns L3 cleanup, including any subsequently added leaves.
        while let Some(l3) = self.published_l3.pop() {
            l3.commit();
        }
        self.phase = Some(InitialImageExportMappingsPhaseV1::VisibleRetained {
            address_revision: pin.address_revision(),
        });
        Ok(())
    }

    /// The caller retains the matching ProcTable release reservation and this
    /// actual release writer until the exact leaves and L3 owners are retired.
    pub(crate) fn retire_with_release_writer(
        &mut self,
        writer: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
        mutation: &crate::memory::mapping_lease::InitialImageExportMappingMutationPermitV1<'_>,
    ) -> UnpublishedMappingsTerminalReceiptV1 {
        let Some(InitialImageExportMappingsPhaseV1::VisibleRetained { address_revision }) =
            self.phase
        else {
            paging_post_effect_ack_fail_stop();
        };
        if !writer.is_release_writer_bound_identity_exact(
            crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1 {
                pid: self.identity.full_pid(),
                root: self.identity.root(),
                address_revision,
            },
        ) {
            paging_post_effect_ack_fail_stop();
        }
        let context = unsafe {
            AddressSpaceMutationContext::from_proc_release_writer_unchecked(
                self.tables,
                self.identity.full_pid(),
                writer,
            )
        }
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        self.rollback_in_context_or_fail_stop(&context, mutation)
    }

    fn rollback_in_context_or_fail_stop(
        &mut self,
        context: &AddressSpaceMutationContext,
        mutation: &dyn MappingMutationAuthority,
    ) -> UnpublishedMappingsTerminalReceiptV1 {
        if !self.resident_in_context_exact(context, mutation) {
            paging_post_effect_ack_fail_stop();
        }
        let mut final_sequence = self.final_shootdown_sequence;
        for entry in self.journal.iter().copied().rev() {
            let UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after } = entry else {
                paging_post_effect_ack_fail_stop();
            };
            let receipt = unsafe {
                replace_user_page_desc_4k_exact_guarded_in_context(
                    context,
                    va,
                    Some(after),
                    Some(before),
                    mutation,
                )
            }
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
            let sequence = receipt
                .final_shootdown_sequence()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            if !receipt.has_completed_inner_shareable_shootdown() || sequence <= final_sequence {
                paging_post_effect_ack_fail_stop();
            }
            final_sequence = sequence;
        }
        while let Some(l3) = self.published_l3.pop() {
            let completion = unsafe { l3.rollback_or_fail_stop(context, mutation) };
            if !completion.is_complete() || completion.sequence() <= final_sequence {
                paging_post_effect_ack_fail_stop();
            }
            final_sequence = completion.sequence();
        }
        self.final_shootdown_sequence = final_sequence;
        self.phase = None;
        UnpublishedMappingsTerminalReceiptV1 {
            root: self.identity.root(),
            root_generation: self.identity.root_generation(),
            mapping_count: u32::try_from(self.journal.len())
                .unwrap_or_else(|_| paging_post_effect_ack_fail_stop()),
            final_shootdown_sequence: final_sequence,
        }
    }
}

impl Drop for InitialImageExportMappingsOwnerV1 {
    fn drop(&mut self) {
        match self.phase {
            None => {}
            Some(InitialImageExportMappingsPhaseV1::Hidden) => {
                let mutation = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
                    self.identity.root(),
                    &self.ranges(),
                )
                .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
                // The compositor drops this journal before the actual root or
                // data owners. Once a main lease exists it must use the typed
                // explicit hidden rollback above before releasing that row.
                let context = unsafe {
                    AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                        self.tables,
                    )
                }
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
                self.rollback_in_context_or_fail_stop(&context, &mutation);
            }
            Some(InitialImageExportMappingsPhaseV1::VisibleRetained { .. }) => {
                paging_post_effect_ack_fail_stop();
            }
            Some(InitialImageExportMappingsPhaseV1::PoisonRetained) => {
                // L3 Drop would otherwise fail-stop or lose retained custody.
                // The root compositor must also retain its actual root/pages.
                core::mem::forget(core::mem::take(&mut self.published_l3));
                core::mem::forget(core::mem::take(&mut self.journal));
                core::mem::forget(core::mem::take(&mut self.allocations));
            }
        }
    }
}

fn protected_endpoint_journal_matches_exact_with_reader(
    full_pid: u32,
    root: u64,
    root_generation: u64,
    journal: &[UnpublishedMappingJournalEntryV1],
    final_shootdown_sequence: u64,
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    context: &AddressSpaceMutationContext,
    mut descriptor_at: impl FnMut(u64) -> Result<Option<u64>, MappingLeaseKernelError>,
) -> bool {
    let target = spec.target();
    if full_pid != target.full_pid()
        || root != target.root()
        || root_generation != target.root_generation()
        || final_shootdown_sequence == 0
        || usize::try_from(spec.page_count()).ok() != Some(journal.len())
        || context.root_phys() != root
        || context.root_allocation_generation() != root_generation
        || !context.allocation_seal_is_current()
    {
        return false;
    }
    let ranges = spec.ranges();
    let spans = spec.spans();
    let mut journal_index = 0usize;
    for range_index in 0..ranges.len() {
        let range = ranges[range_index];
        let span = spans[range_index];
        if range.required_perms & abi::mapping_lease::MAPPING_LEASE_PERM_READ == 0
            || span.range_index != range_index as u32
            || span.first_page_index != 0
            || span.actual_perms != range.required_perms
            || u64::from(span.page_count)
                .checked_mul(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)
                != Some(range.byte_len)
        {
            return false;
        }
        for page_index in 0..span.page_count {
            let Some(expected_va) = range.start_va.checked_add(
                u64::from(page_index) * abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1,
            ) else {
                return false;
            };
            let Some(expected_physical) = span.physical_base.checked_add(
                u64::from(page_index) * abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1,
            ) else {
                return false;
            };
            let Ok(expected_descriptor) =
                userhi12_page_desc_4k(expected_physical, range.required_perms, false)
            else {
                return false;
            };
            let Some(UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after }) =
                journal.get(journal_index).copied()
            else {
                return false;
            };
            if va != expected_va || before != 0 || after != expected_descriptor {
                return false;
            }
            let current = descriptor_at(va);
            if current != Ok(Some(expected_descriptor)) {
                return false;
            }
            journal_index += 1;
        }
    }
    journal_index == journal.len()
}

fn protected_endpoint_journal_matches_exact(
    full_pid: u32,
    root: u64,
    root_generation: u64,
    journal: &[UnpublishedMappingJournalEntryV1],
    final_shootdown_sequence: u64,
    spec: crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1,
    context: &AddressSpaceMutationContext,
    mutation: &dyn MappingMutationAuthority,
) -> bool {
    protected_endpoint_journal_matches_exact_with_reader(
        full_pid,
        root,
        root_generation,
        journal,
        final_shootdown_sequence,
        spec,
        context,
        |va| unsafe { read_user_page_desc_4k_in_context(context, va, mutation) },
    )
}

impl CommittedUnpublishedUserMappingsV1 {
    /// Reads this actual retained journal using already-held exact custody.
    pub(crate) fn resident_in_pinned_pair_exact(
        &self,
        pinned: &crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
        pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    ) -> bool {
        let context = pinned.context();
        self.active
            && pinned.revalidate()
            && context.allocation_seal_is_current()
            && pinned.pid() == self.full_pid
            && context.tables() == self.tables
            && context.root_phys() == self.root
            && context.root_allocation_generation() == self.root_generation
            && pair.roots_exact().contains(&self.root)
            && pair.revalidate_exact(pair.roots_exact())
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.full_pid)
                .is_some_and(|(root, incarnation)| root == self.root && incarnation != 0)
            && protected_endpoint_journal_matches_exact(
                self.full_pid,
                self.root,
                self.root_generation,
                &self.journal,
                self.final_shootdown_sequence,
                self.spec,
                context,
                pair,
            )
            && self
                .published_l3
                .iter()
                .all(|owner| owner.resident_exact(context))
            && pinned.revalidate()
            && pair.revalidate_exact(pair.roots_exact())
    }

    fn protected_endpoint_spec_is_exact(&self) -> bool {
        let ranges = self.spec.ranges();
        let mutation_ranges = ranges.map(|range| (range.start_va, range.byte_len));
        let Ok(mutation) = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.root,
            &mutation_ranges,
        ) else {
            return false;
        };
        self.protected_endpoint_spec_is_exact_with_mutation(&mutation)
    }

    fn protected_endpoint_spec_is_exact_with_mutation(
        &self,
        mutation: &dyn MappingMutationAuthority,
    ) -> bool {
        if !self.active {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }) else {
            return false;
        };
        protected_endpoint_journal_matches_exact(
            self.full_pid,
            self.root,
            self.root_generation,
            &self.journal,
            self.final_shootdown_sequence,
            self.spec,
            &context,
            mutation,
        ) && self
            .published_l3
            .iter()
            .all(|owner| owner.resident_exact(&context))
    }

    fn protected_endpoint_spec_is_exact_with_hidden_pair_read_witness(
        &self,
        witness: &crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'_>,
    ) -> bool {
        let target = self.spec.target();
        if !self.active || !witness.target_hidden_resident_exact(target) {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }) else {
            return false;
        };
        protected_endpoint_journal_matches_exact_with_reader(
            self.full_pid,
            self.root,
            self.root_generation,
            &self.journal,
            self.final_shootdown_sequence,
            self.spec,
            &context,
            |va| unsafe { inventory_user_page_desc_4k_in_context(&context, va) },
        ) && self
            .published_l3
            .iter()
            .all(|owner| owner.resident_exact(&context))
            && witness.target_hidden_resident_exact(target)
    }

    fn protected_endpoint_spec_is_exact_with_prepared_pair_read_witness(
        &self,
        witness: &crate::memory::mapping_lease::PreparedUnpublishedPidAttachPairReadWitnessV1<'_>,
    ) -> bool {
        let target = self.spec.target();
        if !self.active || !witness.target_prepared_exact(target) {
            return false;
        }
        let Some(context) = (unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }) else {
            return false;
        };
        protected_endpoint_journal_matches_exact_with_reader(
            self.full_pid,
            self.root,
            self.root_generation,
            &self.journal,
            self.final_shootdown_sequence,
            self.spec,
            &context,
            |va| unsafe { inventory_user_page_desc_4k_in_context(&context, va) },
        ) && self
            .published_l3
            .iter()
            .all(|owner| owner.resident_exact(&context))
            && witness.target_prepared_exact(target)
    }

    fn rollback_protected_endpoint_in_place(&mut self) {
        if !self.active {
            paging_post_effect_ack_fail_stop();
        }
        let ranges = self.spec.ranges();
        let mutation_ranges = ranges.map(|range| (range.start_va, range.byte_len));
        let mutation = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            self.root,
            &mutation_ranges,
        )
        .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
        self.rollback_protected_endpoint_with_mutation_in_place(&mutation);
    }

    fn rollback_protected_endpoint_with_mutation_in_place(
        &mut self,
        mutation: &dyn MappingMutationAuthority,
    ) {
        if !self.active {
            paging_post_effect_ack_fail_stop();
        }
        let context = unsafe {
            AddressSpaceMutationContext::from_terminal_or_bootstrap_user_tables_unchecked(
                self.tables,
            )
        }
        .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if !protected_endpoint_journal_matches_exact(
            self.full_pid,
            self.root,
            self.root_generation,
            &self.journal,
            self.final_shootdown_sequence,
            self.spec,
            &context,
            mutation,
        ) || !self
            .published_l3
            .iter()
            .all(|owner| owner.resident_exact(&context))
        {
            paging_post_effect_ack_fail_stop();
        }

        let mut final_sequence = self.final_shootdown_sequence;
        for entry in self.journal.iter().copied().rev() {
            let UnpublishedMappingJournalEntryV1::UserHiLeaf4K { va, before, after } = entry else {
                paging_post_effect_ack_fail_stop();
            };
            let receipt = unsafe {
                replace_user_page_desc_4k_exact_guarded_in_context(
                    &context,
                    va,
                    Some(after),
                    Some(before),
                    mutation,
                )
            }
            .unwrap_or_else(|_| paging_post_effect_ack_fail_stop());
            let sequence = receipt
                .final_shootdown_sequence()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            if !receipt.has_completed_inner_shareable_shootdown() || sequence <= final_sequence {
                paging_post_effect_ack_fail_stop();
            }
            final_sequence = sequence;
        }
        while let Some(owner) = self.published_l3.pop() {
            let completion = unsafe { owner.rollback_or_fail_stop(&context, mutation) };
            if !completion.is_complete() || completion.sequence() <= final_sequence {
                paging_post_effect_ack_fail_stop();
            }
            final_sequence = completion.sequence();
        }
        self.final_shootdown_sequence = final_sequence;
        self.active = false;
    }
}

impl crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1
    for CommittedUnpublishedUserMappingsV1
{
    fn protected_endpoint_mapping_spec(
        &self,
    ) -> crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1 {
        self.spec
    }

    fn protected_endpoint_mapping_resident_exact(&self) -> bool {
        self.protected_endpoint_spec_is_exact()
    }
}

impl Drop for CommittedUnpublishedUserMappingsV1 {
    fn drop(&mut self) {
        if self.active {
            self.rollback_protected_endpoint_in_place();
        }
    }
}

impl PrevalidatedClosedProcUnpublishedMappingsV1 {
    pub(crate) const fn root(&self) -> u64 {
        self.receipt.root()
    }

    pub(crate) const fn root_generation(&self) -> u64 {
        self.receipt.root_generation()
    }

    pub(crate) const fn mapping_count(&self) -> u32 {
        self.receipt.mapping_count()
    }

    pub(crate) const fn final_shootdown_sequence(&self) -> u64 {
        self.receipt.final_shootdown_sequence()
    }

    pub(crate) fn rollback_or_fail_stop(
        mut self,
        owner: &mut UnpublishedUserPageTablesOwnerV1,
    ) -> UnpublishedMappingsTerminalReceiptV1 {
        self.mappings
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .rollback_or_fail_stop(owner)
    }

    /// Post-selector-CAS local ownership transition.
    ///
    /// All descriptor and MappingLease validation was completed by
    /// `handoff_to_closed_proc_exact`; this method only checks the retained
    /// owner identity and consumes its local active phase.
    pub(crate) fn enter_visible_retained_ownership_infallible(
        mut self,
        owner: &UnpublishedUserPageTablesOwnerV1,
    ) -> UnpublishedMappingsTerminalReceiptV1 {
        let mut mappings = self
            .mappings
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if !mappings.matches_owner_exact(owner)
            || mappings.root != self.receipt.root()
            || mappings.root_generation != self.receipt.root_generation()
        {
            core::mem::forget(mappings);
            paging_post_effect_ack_fail_stop();
        }
        mappings.active = false;
        self.receipt
    }
}

impl Drop for PrevalidatedClosedProcUnpublishedMappingsV1 {
    fn drop(&mut self) {
        if self.mappings.is_some() {
            paging_post_effect_ack_fail_stop();
        }
    }
}

impl PreparedUnpublishedUserPageTablesTransferV1 {
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact page-table transfer identity access before the atomic Phase 6 cohort publication origin"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1 {
        self.identity
    }

    pub(crate) fn owner_ref(&self) -> &UnpublishedUserPageTablesOwnerV1 {
        self.owner
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
    }

    pub(crate) fn rollback_before_publication_infallible(
        mut self,
    ) -> UnpublishedUserPageTablesOwnerV1 {
        self.owner
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
    }

    pub(crate) fn commit_after_proc_identity_publication_infallible(
        mut self,
        published: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) {
        let mut owner = self
            .owner
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if published != self.identity
            || published.root != owner.tables.l0_phys
            || !owner.matches_proc_transfer_identity(published)
        {
            core::mem::forget(owner);
            paging_post_effect_ack_fail_stop();
        }
        owner.state = UnpublishedUserPageTablesStateV1::Consumed;
        drop(owner);
    }
}

impl Drop for PreparedUnpublishedUserPageTablesTransferV1 {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            core::mem::forget(owner);
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Observe the physical allocator generation without dereferencing a descriptor.
pub(crate) fn translation_root_generation_for_pin(
    pin: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
) -> Option<u64> {
    if !pin.revalidate() {
        return None;
    }
    let [identity] = capture_translation_table_identity_seal([pin.root()])?;
    pin.revalidate().then_some(identity.generation())
}

impl AddressSpaceMutationContext {
    /// Validate a table snapshot while a `PinnedUserPageTablesV1` owner is
    /// already retained by the caller.
    ///
    /// # Safety
    ///
    /// Every non-zero physical address in `tables` must name a live, directly
    /// mapped page-table page. The caller must move this value immediately into
    /// the pin-owning wrapper and retain that wrapper through every dereference.
    pub(in crate::arch::aarch64) unsafe fn from_pinned_user_tables_snapshot_unchecked(
        tables: UserPageTables,
    ) -> Option<Self> {
        unsafe { Self::validate_user_tables_snapshot_unchecked(tables) }
    }

    /// Validate a release-side table snapshot under the exact exclusive Proc
    /// address writer. Unlike a raw scalar constructor, this entry cannot be
    /// called without the non-forgeable writer that excludes every reader pin
    /// for the same `(pid, root, address_revision)` generation.
    ///
    /// # Safety
    ///
    /// The caller must also retain the matching ProcTable release reservation
    /// and keep `writer` alive across every use of the returned context.
    pub(crate) unsafe fn from_proc_release_writer_unchecked(
        tables: UserPageTables,
        pid: u32,
        writer: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
    ) -> Option<Self> {
        if !writer.is_release_writer_bound_exact(pid, tables.l0_phys) {
            return None;
        }
        unsafe { Self::validate_user_tables_snapshot_unchecked(tables) }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The image replacement writer is an actual non-Copy old custody, not a
    /// copied PID/root grant. The caller retains it through detach and TLBI.
    pub(crate) unsafe fn from_image_replacement_writer_unchecked(
        tables: UserPageTables,
        pid: u32,
        writer: &crate::proc::execution_address_identity::PreparedProcImageAddressReplacementV1,
    ) -> Option<Self> {
        if !writer.retains_prepared_old_writer_exact(pid, tables.l0_phys) {
            return None;
        }
        unsafe { Self::validate_user_tables_snapshot_unchecked(tables) }
    }

    /// Explicit non-Proc construction for bootstrap or terminal rollback.
    ///
    /// # Safety
    ///
    /// The caller must own a stronger, non-revocable lifecycle boundary that
    /// keeps every table allocation live and excludes descriptor mutation for
    /// the complete use of the returned context. This is not a compatibility
    /// substitute for a Proc execution-address pin.
    unsafe fn from_terminal_or_bootstrap_user_tables_unchecked(
        tables: UserPageTables,
    ) -> Option<Self> {
        unsafe { Self::validate_user_tables_snapshot_unchecked(tables) }
    }

    unsafe fn validate_user_tables_snapshot_unchecked(mut tables: UserPageTables) -> Option<Self> {
        tables.l0_phys = ttbr_base(tables.l0_phys);
        if !user_page_tables_are_well_formed(tables) {
            return None;
        }
        // A root this CPU validated before, with no table retired since, has
        // the same live tables: only the links between them are read again.
        if let Some(validated) = validated_root_memo().remembered(tables)
            && validated.observed.sealed_since_capture(tables.l0_phys)
            && unsafe { root_links_user_tables(tables, validated.l1_low_phys) }
        {
            return Some(Self {
                tables,
                l1_low_phys: validated.l1_low_phys,
                table_identities: Some(validated.observed),
                root_allocation_generation: validated.observed.identities[0].generation,
                #[cfg(test)]
                test_allocation_seal_current: false,
            });
        }
        // Validate every caller-supplied table identity before the first root
        // dereference. The L1 identity is derived from that sealed root, then
        // itself allocator-validated before it can be dereferenced.
        let l2 = abi::aarch64_private_memory::l2_context(
            tables.l2_low_phys,
            tables.l2_userhi_phys,
            tables.l2_userhi13_phys,
            tables.l2_private_phys,
        );
        let mut initial = [0; 1 + abi::aarch64_private_memory::L2_CONTEXT_PAGES];
        initial[0] = tables.l0_phys;
        initial[1..].copy_from_slice(&l2);
        let initial_identities = capture_translation_table_identity_seal(initial)?;
        let l1_low_phys = unsafe {
            let l0 = table_const_ptr_from_phys(PhysAddr::new(tables.l0_phys));
            table_phys_from_desc((*l0).0[0])?.as_u64()
        };
        let mut physicals = [0; 2 + abi::aarch64_private_memory::L2_CONTEXT_PAGES];
        physicals[0] = tables.l0_phys;
        physicals[1] = l1_low_phys;
        physicals[2..].copy_from_slice(&l2);
        let table_identities = capture_translation_table_identity_seal(physicals)?;
        if table_identities[0] != initial_identities[0]
            || table_identities[2..] != initial_identities[1..]
        {
            return None;
        }
        unsafe {
            let l1_low = table_const_ptr_from_phys(PhysAddr::new(l1_low_phys));
            if table_phys_from_desc((*l1_low).0[0]).map(PhysAddr::as_u64)
                != Some(tables.l2_low_phys)
                || table_phys_from_desc((*l1_low).0[12]).map(PhysAddr::as_u64)
                    != Some(tables.l2_userhi_phys)
                || table_phys_from_desc((*l1_low).0[13]).map(PhysAddr::as_u64)
                    != Some(tables.l2_userhi13_phys)
                || !private_l2_descriptors_match(&*l1_low, &tables.l2_private_phys)
            {
                return None;
            }
        }
        let observed_tables = ObservedRootTables::capture(table_identities)?;
        if unsafe {
            let l0 = table_const_ptr_from_phys(PhysAddr::new(tables.l0_phys));
            table_phys_from_desc((*l0).0[0]).map(PhysAddr::as_u64) != Some(l1_low_phys)
        } {
            return None;
        }
        validated_root_memo().remember(ValidatedRootTablesV1 {
            tables,
            l1_low_phys,
            observed: observed_tables,
        });
        Some(Self {
            tables,
            l1_low_phys,
            table_identities: Some(observed_tables),
            root_allocation_generation: table_identities[0].generation(),
            #[cfg(test)]
            test_allocation_seal_current: false,
        })
    }

    #[inline(always)]
    pub(crate) const fn root_phys(&self) -> u64 {
        self.tables.l0_phys
    }

    #[inline(always)]
    const fn tables(&self) -> UserPageTables {
        self.tables
    }

    #[inline(always)]
    const fn l1_low_phys(&self) -> u64 {
        self.l1_low_phys
    }

    #[inline(always)]
    pub(crate) const fn root_allocation_generation(&self) -> u64 {
        self.root_allocation_generation
    }

    pub(crate) fn allocation_seal_is_current(&self) -> bool {
        #[cfg(test)]
        if self.test_allocation_seal_current {
            return self.root_allocation_generation != 0;
        }
        let Some(table_identities) = self.table_identities.as_ref() else {
            return false;
        };
        table_identities.is_current(&self.tables, self.l1_low_phys)
    }

    #[inline(always)]
    fn permits_virtual_mutation(
        &self,
        mutation: &dyn MappingMutationAuthority,
        start: u64,
        len: u64,
    ) -> bool {
        self.allocation_seal_is_current()
            && mutation.permits_virtual_mutation(self.root_phys(), start, len)
    }

    #[inline(always)]
    fn low_l2_ptr(&self) -> *mut PageTable {
        table_ptr_from_phys(PhysAddr::new(self.tables.l2_low_phys))
    }

    #[inline(always)]
    fn user_leaf_l2_ptr_for(&self, va: u64) -> Option<*mut PageTable> {
        let physical = self.user_leaf_l2_phys(UserPageRegionV1::for_canonical_address(va)?);
        Some(table_ptr_from_phys(PhysAddr::new(physical)))
    }

    fn user_leaf_l2_phys(&self, region: UserPageRegionV1) -> u64 {
        match region {
            UserPageRegionV1::Low => self.tables.l2_low_phys,
            UserPageRegionV1::High12 => self.tables.l2_userhi_phys,
            UserPageRegionV1::High13 => self.tables.l2_userhi13_phys,
            UserPageRegionV1::Private(index) => self.tables.l2_private_phys[index],
        }
    }

    /// Duplicate only the immutable scalar snapshot while a separate retained
    /// pin or stronger terminal/bootstrap owner remains live. This is private
    /// to page-table reclaim plans; ordinary callers cannot regain Copy-like
    /// context semantics.
    unsafe fn duplicate_for_retained_terminal_custody_unchecked(&self) -> Self {
        Self {
            tables: self.tables,
            l1_low_phys: self.l1_low_phys,
            table_identities: self.table_identities,
            root_allocation_generation: self.root_allocation_generation,
            #[cfg(test)]
            test_allocation_seal_current: self.test_allocation_seal_current,
        }
    }
}

#[inline(always)]
fn user_page_tables_are_well_formed(tables: UserPageTables) -> bool {
    core::iter::once(tables.l0_phys)
        .chain(abi::aarch64_private_memory::l2_context(
            tables.l2_low_phys,
            tables.l2_userhi_phys,
            tables.l2_userhi13_phys,
            tables.l2_private_phys,
        ))
        .all(|phys| phys != 0 && (phys & 0xfff) == 0)
}

fn private_l2_descriptors_match(
    l1: &PageTable,
    private: &abi::aarch64_private_memory::PrivateL2,
) -> bool {
    private.iter().enumerate().all(|(index, physical)| {
        table_phys_from_desc(l1.0[abi::aarch64_private_memory::FIRST_PRIVATE_SLOT + index])
            .map(PhysAddr::as_u64)
            == Some(*physical)
    })
}

fn reclaim_table_phys_are_well_formed_and_unique<const TABLES: usize>(
    table_phys: &[u64; TABLES],
) -> bool {
    table_phys.iter().enumerate().all(|(index, phys)| {
        *phys != 0
            && (*phys & 0xfff) == 0
            && table_phys[..index].iter().all(|previous| previous != phys)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PhysAddr(u64);

impl PhysAddr {
    #[inline(always)]
    const fn new(addr: u64) -> Self {
        Self(addr)
    }

    #[inline(always)]
    const fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct KernelVirtAddr(u64);

impl KernelVirtAddr {
    #[inline(always)]
    fn from_ptr<T>(ptr: *const T) -> Self {
        Self(ptr as u64)
    }

    #[inline(always)]
    fn as_mut_ptr<T>(self) -> *mut T {
        self.0 as *mut T
    }

    #[inline(always)]
    fn as_const_ptr<T>(self) -> *const T {
        self.0 as *const T
    }
}

#[inline(always)]
fn phys_addr_to_kva(phys: PhysAddr) -> KernelVirtAddr {
    KernelVirtAddr(KERNEL_PHYS_OFFSET.wrapping_add(phys.as_u64()))
}

#[inline(always)]
fn kernel_virt_to_phys_addr(kva: KernelVirtAddr) -> PhysAddr {
    let addr = kva.0;
    if addr >= KERNEL_PHYS_OFFSET {
        PhysAddr::new(addr - KERNEL_PHYS_OFFSET)
    } else {
        PhysAddr::new(addr)
    }
}

/// The initial-export observer can address just these four existing cells.
/// Callers must already hold the exact Proc pin and the closed creation
/// reservation. This exposes neither arbitrary translation nor write access.
pub(crate) fn initial_image_export_observation_addresses_v1(
    pin: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    admission: &crate::sched::execution_retirement::ProductionExecutionCreationAdmissionReservationV1,
) -> Option<abi::initial_image_export::InitialImageExportScalarCellsV1> {
    let (pid, root, revision) = pin.observation_cells_exact()?;
    let admission = admission.observation_cell_exact(pin.pid())?;
    Some(abi::initial_image_export::InitialImageExportScalarCellsV1 {
        creation_admission_pa: kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(admission))
            .as_u64(),
        proc_pid_pa: kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(pid)).as_u64(),
        proc_root_pa: kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(root)).as_u64(),
        proc_address_revision_pa: kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(revision))
            .as_u64(),
    })
}

/// Returns the permanent user-free TTBR0 root when its linked physical
/// identity is valid. This exposes only the root address; the table itself
/// remains private and has no user-mapping mutation path.
pub(crate) fn parked_ttbr0_root_phys() -> Option<u64> {
    let root =
        kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(addr_of!(PARKED_TTBR0_TABLE))).as_u64();
    (root != 0 && root & 0xFFF == 0).then_some(root)
}

/// Move-only custody for the permanent user-free TTBR0 root while a scoped user
/// access temporarily replaces it. This is available only when no reversible
/// retirement transition owns the core; it binds the complete raw TTBR0
/// value (including ASID), core, and permanent-root generation.
#[must_use = "permanent parked TTBR0 custody must be released after exact restore"]
pub(crate) struct PermanentParkedTtbr0CustodyV1 {
    core: usize,
    raw_ttbr0: u64,
    root_generation: u64,
    active: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl PermanentParkedTtbr0CustodyV1 {
    pub(crate) const fn core(&self) -> usize {
        self.core
    }

    pub(crate) const fn raw_ttbr0(&self) -> u64 {
        self.raw_ttbr0
    }

    pub(crate) const fn root_generation(&self) -> u64 {
        self.root_generation
    }

    /// Revalidate retained authority without requiring the parked root to be
    /// installed at this instant. The scoped owner may currently have its
    /// target TTBR0 installed, but no competing park transition may start.
    pub(crate) fn revalidate_custody(&self) -> bool {
        self.active
            && self.core < crate::arch::aarch64::cpu::MAX_CORE
            && crate::arch::aarch64::cpu::current_core_id() == self.core
            && self.root_generation == PARKED_TTBR0_ROOT_GENERATION
            && parked_ttbr0_root_phys() == Some(ttbr_base(self.raw_ttbr0))
            && PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[self.core].load(Ordering::Acquire)
            && !PARKED_TTBR0_TRANSITION_ACTIVE[self.core].load(Ordering::Acquire)
            && !PARKED_TTBR0_TRANSITION_FAILED[self.core].load(Ordering::Acquire)
    }

    /// Release only after the exact predecessor, including its ASID, has been
    /// restored and read back on the originating core.
    pub(crate) fn release_restored_exact(mut self) -> Result<(), Self> {
        if !self.revalidate_custody() || unsafe { read_ttbr0() } != self.raw_ttbr0 {
            return Err(self);
        }
        PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[self.core].store(false, Ordering::Release);
        self.active = false;
        Ok(())
    }
}

impl Drop for PermanentParkedTtbr0CustodyV1 {
    fn drop(&mut self) {
        if self.active {
            // Losing this owner while another TTBR0 is installed would erase
            // the only typed authority to restore the permanent predecessor.
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            paging_post_effect_ack_fail_stop();
        }
    }
}

pub(crate) fn capture_permanent_parked_ttbr0_custody() -> Option<PermanentParkedTtbr0CustodyV1> {
    let core = crate::arch::aarch64::cpu::current_core_id();
    if core >= crate::arch::aarch64::cpu::MAX_CORE
        || PARKED_TTBR0_TRANSITION_ACTIVE[core].load(Ordering::Acquire)
        || PARKED_TTBR0_TRANSITION_FAILED[core].load(Ordering::Acquire)
        || PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core]
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return None;
    }
    let raw_ttbr0 = unsafe { read_ttbr0() };
    let mut custody = PermanentParkedTtbr0CustodyV1 {
        core,
        raw_ttbr0,
        root_generation: PARKED_TTBR0_ROOT_GENERATION,
        active: true,
        _not_send_sync: PhantomData,
    };
    if PARKED_TTBR0_TRANSITION_ACTIVE[core].load(Ordering::Acquire)
        || PARKED_TTBR0_TRANSITION_FAILED[core].load(Ordering::Acquire)
        || parked_ttbr0_root_phys() != Some(ttbr_base(raw_ttbr0))
    {
        PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core].store(false, Ordering::Release);
        custody.active = false;
        return None;
    }
    Some(custody)
}

/// Installs the permanent user-free root on a core that no longer has a current
/// execution identity (retirement park, retired-current wait). This is not a
/// reversible transition: the next dispatch installs its own tables. Refused
/// while a parked transition or scoped custody owns the core.
pub(crate) fn install_parked_ttbr0_for_idle_core() -> bool {
    install_permanent_parked_ttbr0()
}

// Called once the old address space cannot resume on this CPU, either after
// it became idle or at the exact last-root physical return.
fn install_permanent_parked_ttbr0() -> bool {
    let core = crate::arch::aarch64::cpu::current_core_id();
    if core >= crate::arch::aarch64::cpu::MAX_CORE
        || PARKED_TTBR0_TRANSITION_ACTIVE[core].load(Ordering::Acquire)
        || PARKED_TTBR0_TRANSITION_FAILED[core].load(Ordering::Acquire)
        || PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core].load(Ordering::Acquire)
    {
        return false;
    }
    let Some(parked_root_phys) = parked_ttbr0_root_phys() else {
        return false;
    };
    if unsafe { read_ttbr0() } == parked_root_phys {
        return true;
    }
    let (readback_raw, completion) = unsafe { install_ttbr0_with_full_barriers(parked_root_phys) };
    if readback_raw != parked_root_phys || !completion.is_complete() {
        PARKED_TTBR0_TRANSITION_FAILED[core].store(true, Ordering::Release);
        paging_post_effect_ack_fail_stop();
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReversibleParkedTtbr0ErrorV1 {
    InvalidCore,
    WrongCore,
    Busy,
    StickyFailure,
    InvalidExpectedRoot,
    InvalidCpuDrainAuthority,
    ParkedRootUnavailable,
    ParkedRootMatchesOld,
    TlbiSequenceExhausted,
    CommittedReadbackMismatch {
        expected_raw: u64,
        observed_raw: u64,
    },
}

/// Exact hardware receipt produced only after the prior raw TTBR0 value has
/// been restored and read back successfully.
#[allow(dead_code)]
pub(crate) struct ReversibleParkedTtbr0RollbackV1 {
    restored_raw: u64,
    readback_raw: u64,
    restored_root_phys: u64,
    tlbi_sequence_after: u64,
    inner_shareable_completion: InnerShareableTlbShootdownReceiptV1,
}

/// Terminal token that deliberately keeps per-core transition authority
/// closed. Only the higher-level retirement FSM may release it after recording
/// its terminal state; dropping this token never reopens the transition.
#[allow(dead_code)]
pub(crate) struct CommittedParkedTtbr0V1 {
    core: usize,
    parked_root_phys: u64,
    released: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[allow(dead_code)]
impl CommittedParkedTtbr0V1 {
    /// Release the primitive's transition reservation after the caller has
    /// durably moved its higher-level FSM to the terminal state.
    pub(crate) fn release_transition_authority(
        mut self,
    ) -> Result<(), ReversibleParkedTtbr0ErrorV1> {
        if crate::arch::aarch64::cpu::current_core_id() != self.core {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleParkedTtbr0ErrorV1::WrongCore);
        }
        let observed_raw = unsafe { read_ttbr0() };
        if observed_raw != self.parked_root_phys {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleParkedTtbr0ErrorV1::CommittedReadbackMismatch {
                expected_raw: self.parked_root_phys,
                observed_raw,
            });
        }
        PARKED_TTBR0_TRANSITION_ACTIVE[self.core].store(false, Ordering::Release);
        self.released = true;
        Ok(())
    }
}

impl Drop for CommittedParkedTtbr0V1 {
    fn drop(&mut self) {
        // A committed token intentionally retains transition authority unless
        // the higher-level FSM explicitly releases it.
        let _ = self.released;
    }
}

/// Reversible owner of one exact TTBR0 transition. The raw prior TTBR value,
/// including its ASID field, remains private and is restored on Drop.
#[allow(dead_code)]
pub(crate) struct ReversibleParkedTtbr0GuardV1 {
    core: usize,
    old_ttbr0_raw: u64,
    old_root_phys: u64,
    parked_root_phys: u64,
    parked_root_generation: u64,
    install_readback_root_phys: u64,
    tlbi_sequence_before: u64,
    tlbi_sequence_after: u64,
    rollback_sequence_after: u64,
    inner_shareable_completion: InnerShareableTlbShootdownReceiptV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[allow(dead_code)]
impl ReversibleParkedTtbr0GuardV1 {
    /// Prove the complete raw parked predecessor immediately before a restore.
    /// Root-only comparison is insufficient because it would permit an ASID
    /// substitution to be overwritten by stale rollback authority.  Once any
    /// drift is observed the transition is permanently quarantined and the
    /// machine fail-stops without issuing another TTBR write.
    fn require_exact_parked_predecessor_or_fail_stop(&self) {
        let exact_core = crate::arch::aarch64::cpu::current_core_id() == self.core;
        let transition_live = PARKED_TTBR0_TRANSITION_ACTIVE[self.core].load(Ordering::Acquire)
            && !PARKED_TTBR0_TRANSITION_FAILED[self.core].load(Ordering::Acquire);
        let observed_raw = if exact_core {
            unsafe { read_ttbr0() }
        } else {
            0
        };
        if !exact_core
            || !transition_live
            || !self.inner_shareable_completion.is_complete()
            || observed_raw != self.parked_root_phys
        {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            paging_post_effect_ack_fail_stop();
        }
    }

    /// Transfer rollback authority into a terminal token without reopening
    /// this core's transition reservation.
    pub(crate) fn commit(mut self) -> Result<CommittedParkedTtbr0V1, ReversibleParkedTtbr0ErrorV1> {
        if crate::arch::aarch64::cpu::current_core_id() != self.core {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleParkedTtbr0ErrorV1::WrongCore);
        }
        let observed_raw = unsafe { read_ttbr0() };
        if observed_raw != self.parked_root_phys || !self.inner_shareable_completion.is_complete() {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleParkedTtbr0ErrorV1::CommittedReadbackMismatch {
                expected_raw: self.parked_root_phys,
                observed_raw,
            });
        }
        self.terminal = true;
        Ok(CommittedParkedTtbr0V1 {
            core: self.core,
            parked_root_phys: self.parked_root_phys,
            released: false,
            _not_send_sync: PhantomData,
        })
    }

    pub(crate) fn rollback(
        mut self,
    ) -> Result<ReversibleParkedTtbr0RollbackV1, ReversibleParkedTtbr0ErrorV1> {
        self.rollback_inner()
    }

    fn rollback_inner(
        &mut self,
    ) -> Result<ReversibleParkedTtbr0RollbackV1, ReversibleParkedTtbr0ErrorV1> {
        if self.terminal {
            return Err(ReversibleParkedTtbr0ErrorV1::StickyFailure);
        }
        if crate::arch::aarch64::cpu::current_core_id() != self.core {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleParkedTtbr0ErrorV1::WrongCore);
        }
        self.require_exact_parked_predecessor_or_fail_stop();
        self.terminal = true;
        let (readback_raw, inner_shareable_completion) =
            unsafe { install_ttbr0_with_full_barriers(self.old_ttbr0_raw) };
        if !inner_shareable_completion.is_complete() {
            paging_post_effect_ack_fail_stop();
        }
        PARKED_TTBR0_TLBI_SEQUENCE[self.core]
            .store(self.rollback_sequence_after, Ordering::Release);
        if readback_raw != self.old_ttbr0_raw || !inner_shareable_completion.is_complete() {
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            // A TTBR write has already occurred. Returning an ordinary error
            // would allow execution with ambiguous translation identity, so
            // the sticky quarantine is terminal rather than recoverable.
            paging_post_effect_ack_fail_stop();
        }
        if !PARKED_TTBR0_TRANSITION_FAILED[self.core].load(Ordering::Acquire) {
            PARKED_TTBR0_TRANSITION_ACTIVE[self.core].store(false, Ordering::Release);
        }
        Ok(ReversibleParkedTtbr0RollbackV1 {
            restored_raw: self.old_ttbr0_raw,
            readback_raw,
            restored_root_phys: self.old_root_phys,
            tlbi_sequence_after: self.rollback_sequence_after,
            inner_shareable_completion,
        })
    }
}

impl Drop for ReversibleParkedTtbr0GuardV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        if self.rollback_inner().is_err() {
            // Continuing after a failed restore would leave the executing core
            // on an unknown TTBR0 identity.  The sticky transition bit is
            // diagnostic state only; terminal fail-stop is the safety action.
            PARKED_TTBR0_TRANSITION_FAILED[self.core].store(true, Ordering::Release);
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// Install the permanent empty TTBR0 root with exact rollback authority.
///
/// # Safety
///
/// The caller must execute on `core` at EL1 with DAIF fully masked and
/// preemption excluded. `expected_old_root_phys` must name the live retiring
/// root whose raw TTBR0 value this guard is authorized to restore.
#[allow(dead_code)]
pub(crate) unsafe fn reversible_park_ttbr0(
    core: usize,
    epoch: u32,
    transition_nonce: u64,
    masked_daif: u64,
    expected_old_root_phys: u64,
) -> Result<ReversibleParkedTtbr0GuardV1, ReversibleParkedTtbr0ErrorV1> {
    if core >= crate::arch::aarch64::cpu::MAX_CORE {
        return Err(ReversibleParkedTtbr0ErrorV1::InvalidCore);
    }
    if core != crate::arch::aarch64::cpu::current_core_id() {
        return Err(ReversibleParkedTtbr0ErrorV1::WrongCore);
    }
    if expected_old_root_phys == 0 || expected_old_root_phys & 0xFFF != 0 {
        return Err(ReversibleParkedTtbr0ErrorV1::InvalidExpectedRoot);
    }
    let live_daif: u64;
    unsafe {
        asm!(
            "mrs {live_daif}, daif",
            live_daif = out(reg) live_daif,
            options(nostack, preserves_flags)
        );
    }
    if epoch == 0
        || transition_nonce == 0
        || live_daif != masked_daif
        || masked_daif & (0b1111 << 6) != 0b1111 << 6
    {
        return Err(ReversibleParkedTtbr0ErrorV1::InvalidCpuDrainAuthority);
    }
    if PARKED_TTBR0_TRANSITION_FAILED[core].load(Ordering::Acquire) {
        return Err(ReversibleParkedTtbr0ErrorV1::StickyFailure);
    }
    if PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core].load(Ordering::Acquire) {
        return Err(ReversibleParkedTtbr0ErrorV1::Busy);
    }
    if PARKED_TTBR0_TRANSITION_ACTIVE[core]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ReversibleParkedTtbr0ErrorV1::Busy);
    }
    if PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core].load(Ordering::Acquire) {
        PARKED_TTBR0_TRANSITION_ACTIVE[core].store(false, Ordering::Release);
        return Err(ReversibleParkedTtbr0ErrorV1::Busy);
    }

    let result = (|| {
        let parked_root_phys =
            parked_ttbr0_root_phys().ok_or(ReversibleParkedTtbr0ErrorV1::ParkedRootUnavailable)?;
        let old_ttbr0_raw = unsafe { read_ttbr0() };
        let old_root_phys = ttbr_base(old_ttbr0_raw);
        if old_root_phys != expected_old_root_phys {
            return Err(ReversibleParkedTtbr0ErrorV1::InvalidExpectedRoot);
        }
        if parked_root_phys == old_root_phys {
            return Err(ReversibleParkedTtbr0ErrorV1::ParkedRootMatchesOld);
        }
        let tlbi_sequence_before = PARKED_TTBR0_TLBI_SEQUENCE[core].load(Ordering::Acquire);
        let tlbi_sequence_after = tlbi_sequence_before
            .checked_add(1)
            .ok_or(ReversibleParkedTtbr0ErrorV1::TlbiSequenceExhausted)?;
        let rollback_sequence_after = tlbi_sequence_after
            .checked_add(1)
            .ok_or(ReversibleParkedTtbr0ErrorV1::TlbiSequenceExhausted)?;
        let (readback_raw, inner_shareable_completion) =
            unsafe { install_ttbr0_with_full_barriers(parked_root_phys) };
        PARKED_TTBR0_TLBI_SEQUENCE[core].store(tlbi_sequence_after, Ordering::Release);
        let install_readback_root_phys = ttbr_base(readback_raw);
        if readback_raw != parked_root_phys || !inner_shareable_completion.is_complete() {
            PARKED_TTBR0_TRANSITION_FAILED[core].store(true, Ordering::Release);
            // The only legal restore predecessor is the exact full parked raw
            // value accompanied by a completed typed TLBI receipt.  A failed
            // install readback proves that predecessor is absent or unknown;
            // attempting to "repair" it would overwrite foreign TTBR state.
            // Retain sticky quarantine and stop without a second TTBR write.
            paging_post_effect_ack_fail_stop();
        }
        Ok(ReversibleParkedTtbr0GuardV1 {
            core,
            old_ttbr0_raw,
            old_root_phys,
            parked_root_phys,
            parked_root_generation: PARKED_TTBR0_ROOT_GENERATION,
            install_readback_root_phys,
            tlbi_sequence_before,
            tlbi_sequence_after,
            rollback_sequence_after,
            inner_shareable_completion,
            terminal: false,
            _not_send_sync: PhantomData,
        })
    })();
    if result.is_err() && !PARKED_TTBR0_TRANSITION_FAILED[core].load(Ordering::Acquire) {
        PARKED_TTBR0_TRANSITION_ACTIVE[core].store(false, Ordering::Release);
    }
    result
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The core of a caller's own image swap (DESIGN-EXEC-1210) leaves the
/// running image's root for the permanent parked root before the commit
/// can retire it: restored exactly if the swap does not reach the
/// selector, replaced by the new image's root once it has committed.
/// DAIF stays fully masked from the park to either end.
#[must_use = "restore the running root or enter the swapped image's root"]
pub(crate) struct OwnSwapParkedTtbr0V1 {
    daif: Option<crate::arch::aarch64::cpu::ReversibleDaifGuardV1>,
    ttbr0: Option<ReversibleParkedTtbr0GuardV1>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl OwnSwapParkedTtbr0V1 {
    /// From the caller's own syscall on its core's EL1 stack, with
    /// `running_root` installed. `None`: nothing changed.
    pub(crate) fn park(running_root: u64) -> Option<Self> {
        let core = crate::arch::aarch64::cpu::current_core_id();
        let (spsel, sp): (u64, u64);
        unsafe {
            asm!("mrs {spsel}, SPSel", "mov {sp}, sp", spsel = out(reg) spsel, sp = out(reg) sp,
                options(nostack, preserves_flags));
        }
        if spsel & 1 != 1
            || !crate::arch::aarch64::entry::el1_stack_bounds_for_core(core)
                .is_some_and(|bounds| bounds.contains(sp))
        {
            return None;
        }
        let daif = crate::arch::aarch64::cpu::reversible_daif_mask().ok()?;
        // SAFETY: this core, EL1, DAIF masked by `daif`, no preemption.
        let ttbr0 =
            unsafe { reversible_park_ttbr0(core, 1, 1, daif.masked_daif(), running_root) }.ok()?;
        Some(Self {
            daif: Some(daif),
            ttbr0: Some(ttbr0),
        })
    }

    /// The swap did not reach the selector: the running root again.
    pub(crate) fn restore(mut self) {
        let ttbr0 = self.ttbr0.take();
        if ttbr0.is_none_or(|guard| guard.rollback().is_err())
            || self.daif.take().is_none_or(|daif| daif.rollback().is_err())
        {
            paging_post_effect_ack_fail_stop();
        }
    }

    /// The swap committed: install the new image's root.
    pub(crate) fn enter(mut self, new_root: u64) {
        let Some(Ok(committed)) = self.ttbr0.take().map(ReversibleParkedTtbr0GuardV1::commit)
        else {
            paging_post_effect_ack_fail_stop();
        };
        if committed.release_transition_authority().is_err() || new_root & 0xFFF != 0 {
            paging_post_effect_ack_fail_stop();
        }
        // SAFETY: the committed image's published root, on this core.
        let (readback, completion) = unsafe { install_ttbr0_with_full_barriers(new_root) };
        if readback != new_root
            || !completion.is_complete()
            || self.daif.take().is_none_or(|daif| daif.rollback().is_err())
        {
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for OwnSwapParkedTtbr0V1 {
    fn drop(&mut self) {
        if self.ttbr0.is_some() || self.daif.is_some() {
            paging_post_effect_ack_fail_stop();
        }
    }
}

#[inline(always)]
fn table_ptr_from_phys(phys: PhysAddr) -> *mut PageTable {
    phys_addr_to_kva(phys).as_mut_ptr::<PageTable>()
}

#[inline(always)]
fn table_const_ptr_from_phys(phys: PhysAddr) -> *const PageTable {
    phys_addr_to_kva(phys).as_const_ptr::<PageTable>()
}

#[inline(always)]
fn table_desc_from_phys(phys: PhysAddr) -> u64 {
    (phys.as_u64() & TABLE_ADDR_MASK) | TABLE
}

#[inline(always)]
fn table_phys_from_desc(desc: u64) -> Option<PhysAddr> {
    if (desc & 0b11) == TABLE {
        Some(PhysAddr::new(desc & TABLE_ADDR_MASK))
    } else {
        None
    }
}

pub(crate) fn low_user_block_phys_from_desc(desc: u64) -> Option<u64> {
    if (desc & 0b11) != BLOCK || (desc & (AP_USER_RW | AP_USER_RO)) == 0 {
        return None;
    }
    Some(desc & L2_BLOCK_ADDR_MASK)
}

/// Read a low-user block descriptor from one explicitly selected address space.
///
/// # Safety
///
/// The caller must keep every table in `context` live and prevent concurrent
/// mutation of the selected descriptor.
pub(crate) unsafe fn read_low_user_block_desc_in_context(
    context: &AddressSpaceMutationContext,
    addr: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<u64, MappingLeaseKernelError> {
    let block = align_down_u64(addr, BLOCK_2M);
    let descriptor = unsafe { inventory_low_user_block_desc_in_context(context, addr)? };
    if !context.permits_virtual_mutation(mutation, block, BLOCK_2M) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(descriptor)
}

/// Inventory one low-user descriptor without acquiring mutation authority.
///
/// # Safety
///
/// The caller must hold lifecycle authority which keeps `context` live and
/// excludes concurrent descriptor mutation for the duration of the read.
pub(crate) unsafe fn inventory_low_user_block_desc_in_context(
    context: &AddressSpaceMutationContext,
    addr: u64,
) -> Result<u64, MappingLeaseKernelError> {
    const LOW_USER_LIMIT: u64 = 0x4000_0000;
    if addr >= LOW_USER_LIMIT {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let block = align_down_u64(addr, BLOCK_2M);
    let idx = ((block >> 21) & 0x1ff) as usize;
    Ok(unsafe { (*context.low_l2_ptr()).0[idx] })
}

/// Distinguish a retained low L3 table from a data block during ProcMem
/// inventory. The caller retains lifecycle custody; the descriptor must still
/// occupy the exact low L2 slot and belong to this root's current L3 pool.
pub(crate) unsafe fn low_user_l2_descriptor_is_owned_table(
    context: &AddressSpaceMutationContext,
    addr: u64,
    descriptor: u64,
) -> Result<bool, MappingLeaseKernelError> {
    if unsafe { inventory_low_user_block_desc_in_context(context, addr)? } != descriptor {
        return Err(MappingLeaseKernelError::Busy);
    }
    match UserPageRegionV1::Low
        .classify_l2(descriptor)
        .map_err(|_| MappingLeaseKernelError::Invalid)?
    {
        UserL2EntryV1::Empty | UserL2EntryV1::LowBlock => Ok(false),
        UserL2EntryV1::Table => {
            userhi_l3_table_phys_for_context(context, descriptor)
                .ok_or(MappingLeaseKernelError::Busy)?;
            Ok(true)
        }
    }
}

pub(crate) unsafe fn read_low_user_block_phys_in_context(
    context: &AddressSpaceMutationContext,
    addr: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    Ok(low_user_block_phys_from_desc(unsafe {
        read_low_user_block_desc_in_context(context, addr, mutation)?
    }))
}

/// Replace one explicit low-user descriptor and return its previous value.
/// This is the journal/rollback primitive used by higher-level transactions.
#[cfg(test)]
pub(crate) unsafe fn write_low_user_block_desc_guarded_in_context(
    context: &AddressSpaceMutationContext,
    addr: u64,
    replacement: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<u64, MappingLeaseKernelError> {
    let block = align_down_u64(addr, BLOCK_2M);
    if addr != block || addr >= 0x4000_0000 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if replacement != 0 && low_user_block_phys_from_desc(replacement).is_none() {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if !context.permits_virtual_mutation(mutation, block, BLOCK_2M) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let idx = ((block >> 21) & 0x1ff) as usize;
    let l2 = context.low_l2_ptr();
    let previous = unsafe { (*l2).0[idx] };
    for desc in [previous, replacement] {
        if (desc & 0b11) == BLOCK
            && !mutation.permits_physical_reclaim(desc & L2_BLOCK_ADDR_MASK, BLOCK_2M)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
    }
    unsafe { (*l2).0[idx] = replacement };
    Ok(previous)
}

/// Install one low-user block only when the explicit target descriptor still
/// equals `expected`. A mismatch is side-effect free.
#[cfg(test)]
pub(crate) unsafe fn compare_exchange_user_block_2m_guarded_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    expected: u64,
    phys: u64,
    executable: bool,
    mutation: &dyn MappingMutationAuthority,
    flush: bool,
) -> Result<bool, MappingLeaseKernelError> {
    if (va & (BLOCK_2M - 1)) != 0 || (phys & (BLOCK_2M - 1)) != 0 || va >= 0x4000_0000 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if expected != 0 {
        let expected_phys =
            low_user_block_phys_from_desc(expected).ok_or(MappingLeaseKernelError::Invalid)?;
        if expected_phys != phys {
            return Err(MappingLeaseKernelError::Invalid);
        }
    }
    let replacement = block_2m_desc(phys, ATTR_NORMAL_WB, SH_INNER, executable, true);
    if !context.permits_virtual_mutation(mutation, va, BLOCK_2M)
        || !mutation.permits_physical_reclaim(phys, BLOCK_2M)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    if expected != 0 && !mutation.permits_physical_reclaim(expected & L2_BLOCK_ADDR_MASK, BLOCK_2M)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let index = ((va >> 21) & 0x1ff) as usize;
    let l2 = context.low_l2_ptr();
    let descriptor = unsafe { &*core::ptr::addr_of!((*l2).0[index]).cast::<AtomicU64>() };
    let installed = compare_exchange_descriptor(descriptor, expected, replacement);
    if installed && flush {
        unsafe { tlb_flush_all() };
    }
    Ok(installed)
}

pub(crate) fn low_user_block_desc_2m(
    phys: u64,
    executable: bool,
) -> Result<u64, MappingLeaseKernelError> {
    if phys == 0 || (phys & (BLOCK_2M - 1)) != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    Ok(block_2m_desc(
        phys,
        ATTR_NORMAL_WB,
        SH_INNER,
        executable,
        true,
    ))
}

/// A low block with one permission for good.
pub(crate) fn settled_low_user_block_desc_2m(
    phys: u64,
    executable: bool,
    writable: bool,
) -> Result<u64, MappingLeaseKernelError> {
    let descriptor = low_user_block_desc_2m(phys, executable)?;
    Ok(if writable {
        descriptor
    } else {
        (descriptor & !(0b11 << 6)) | AP_USER_RO
    })
}

/// Exact low-user block replacement with the same typed BBM/shootdown
/// contract as user-high leaf replacement.
///
/// # Safety
///
/// `context` must remain backed by either its exact pin-owning wrapper or the
/// typed terminal/bootstrap owner for the whole descriptor read/CAS/BBM/TLBI
/// sequence. `mutation` must authorize this exact root, virtual range and
/// descriptor pair.
pub(crate) unsafe fn replace_low_user_block_desc_2m_exact_guarded_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    expected: u64,
    replacement: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<ExactDescriptorMutationReceiptV1, ExactDescriptorMutationErrorV1> {
    let requested_va = va;
    let mmu_config = active_user_mmu_config_identity_v1().ok_or(
        ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Invalid),
    )?;
    let va = canonicalize_user_virtual_start_v1(requested_va, mmu_config).ok_or(
        ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Invalid),
    )?;
    let valid_block =
        |descriptor: u64| descriptor == 0 || low_user_block_phys_from_desc(descriptor).is_some();
    if (va & (BLOCK_2M - 1)) != 0
        || va >= 0x4000_0000
        || !valid_block(expected)
        || !valid_block(replacement)
        || !context.permits_virtual_mutation(mutation, va, BLOCK_2M)
        || [expected, replacement].into_iter().any(|descriptor| {
            descriptor != 0
                && !mutation.permits_physical_reclaim(descriptor & L2_BLOCK_ADDR_MASK, BLOCK_2M)
        })
    {
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Busy,
        ));
    }
    let index = ((va >> 21) & 0x1ff) as usize;
    let l2 = context.low_l2_ptr();
    let descriptor = unsafe { &*core::ptr::addr_of!((*l2).0[index]).cast::<AtomicU64>() };
    if descriptor.load(Ordering::Acquire) != expected {
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Busy,
        ));
    }
    let plan = unsafe {
        exact_low_user_block_effect_plan_v1(context, requested_va, expected, replacement)
    }
    .ok_or(ExactDescriptorMutationErrorV1::MutationZero(
        MappingLeaseKernelError::Invalid,
    ))?;
    let physical_key = crate::memory::physical_access_core::PublicationKey {
        root: context.root_phys(),
        root_generation: context.root_allocation_generation(),
        va,
        len: BLOCK_2M,
    };
    let executable = (replacement != 0 && replacement & UXN_PXN != UXN_PXN)
        .then(|| {
            crate::memory::physical_access_core::Span::checked(
                replacement & L2_BLOCK_ADDR_MASK,
                BLOCK_2M,
            )
        })
        .flatten();
    let physical_writer = crate::memory::physical_access::ExactWriterGuard::prepare(
        physical_key,
        executable,
        (replacement != 0 && replacement & (1 << 7) == 0)
            .then(|| {
                crate::memory::physical_access_core::Span::checked(
                    replacement & L2_BLOCK_ADDR_MASK,
                    BLOCK_2M,
                )
            })
            .flatten(),
    )
    .map_err(|_| ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Busy))?;
    if expected == replacement {
        physical_writer.complete_known();
        return Ok(
            ExactDescriptorMutationReceiptV1::from_completed_exact_writer(
                plan,
                ExactDescriptorShootdownV1::NoChange,
            ),
        );
    }
    // All tuple, authority, and current-descriptor validation is complete.
    let shootdown = if expected != 0 && replacement != 0 {
        if descriptor
            .compare_exchange(expected, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            physical_writer.reject_mutation_zero();
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        let break_completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if descriptor
            .compare_exchange(0, replacement, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(ExactDescriptorMutationErrorV1::UnknownOutcome);
        }
        let make_completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        ExactDescriptorShootdownV1::BreakBeforeMake {
            break_completion,
            make_completion,
        }
    } else {
        if descriptor
            .compare_exchange(expected, replacement, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            physical_writer.reject_mutation_zero();
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if expected == 0 {
            ExactDescriptorShootdownV1::InvalidToValid(completion)
        } else {
            ExactDescriptorShootdownV1::ValidToInvalid(completion)
        }
    };
    physical_writer.complete_known();
    Ok(ExactDescriptorMutationReceiptV1::from_completed_exact_writer(plan, shootdown))
}

#[inline]
fn compare_exchange_descriptor(descriptor: &AtomicU64, expected: u64, replacement: u64) -> bool {
    descriptor
        .compare_exchange(expected, replacement, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[inline(always)]
fn userhi_l3_pool_phys_bounds() -> (u64, u64) {
    let base = kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(
        addr_of!(L3_USERHI12_POOL).cast::<PageTable>(),
    ))
    .as_u64();
    let len = core::mem::size_of::<[PageTable; USERHI12_L3_POOL_SIZE]>() as u64;
    (base, base.saturating_add(len))
}

#[inline(always)]
fn userhi_l3_table_phys_from_desc(desc: u64) -> Option<PhysAddr> {
    let phys = table_phys_from_desc(desc)?;
    let (base, end) = userhi_l3_pool_phys_bounds();
    let addr = phys.as_u64();
    if addr >= base
        && addr < end
        && (addr - base).is_multiple_of(core::mem::size_of::<PageTable>() as u64)
    {
        Some(phys)
    } else {
        None
    }
}

#[inline(always)]
fn userhi_l3_pool_index(phys: u64) -> Option<usize> {
    let (base, end) = userhi_l3_pool_phys_bounds();
    let stride = core::mem::size_of::<PageTable>() as u64;
    if phys < base || phys >= end || !(phys - base).is_multiple_of(stride) {
        return None;
    }
    Some(((phys - base) / stride) as usize)
}

fn userhi_l3_table_phys_for_context(
    context: &AddressSpaceMutationContext,
    descriptor: u64,
) -> Option<PhysAddr> {
    userhi_l3_table_phys_for_context_observed(context, descriptor, None)
}

fn userhi_l3_table_phys_for_context_observed(
    context: &AddressSpaceMutationContext,
    descriptor: u64,
    work: Option<&mut abi::image_replacement_timing::ForkWork>,
) -> Option<PhysAddr> {
    if UserPageRegionV1::Low.classify_l2(descriptor).ok()? != UserL2EntryV1::Table {
        return None;
    }
    let phys = userhi_l3_table_phys_from_desc(descriptor)?;
    let index = userhi_l3_pool_index(phys.as_u64())?;
    let state = USERHI12_L3_STATE.lock();
    if !context.allocation_seal_is_current() {
        return None;
    }
    let checked = if let Some(work) = work.filter(|_| !state.has_current_audit()) {
        let start = crate::arch::aarch64::timer::read_cntpct();
        let checked = state.checked();
        let end = crate::arch::aarch64::timer::read_cntpct();
        work.observe_parent_l3_validation(state.free.len(), start, end);
        checked?
    } else {
        state.checked()?
    };
    checked.owner_issue_generation(
        index,
        context.root_phys(),
        context.root_allocation_generation(),
    )?;
    Some(phys)
}

fn userhi_l3_free_list_is_valid(state: &UserHiL3PoolState) -> bool {
    state.checked().is_some()
}

fn userhi_l3_table_phys_for_checked_context_v1(
    context: &AddressSpaceMutationContext,
    descriptor: u64,
    state: &crate::memory::allocator_provenance_core::ValidatedFixedSlotStateV1<'_>,
) -> Option<PhysAddr> {
    if UserPageRegionV1::Low.classify_l2(descriptor).ok()? != UserL2EntryV1::Table {
        return None;
    }
    let phys = userhi_l3_table_phys_from_desc(descriptor)?;
    let index = userhi_l3_pool_index(phys.as_u64())?;
    if !context.allocation_seal_is_current() {
        return None;
    }
    // The issue generation is read from the same immutable, fully audited
    // state on every lookup. Neither this result nor the view grants a permit.
    state.owner_issue_generation(
        index,
        context.root_phys(),
        context.root_allocation_generation(),
    )?;
    Some(phys)
}

fn validate_userhi_l3_return_seal(
    state: &UserHiL3PoolState,
    entries: &[UserHiL3ReclaimEntry],
    owner_root: u64,
    owner_root_generation: u64,
) -> Result<(), MappingLeaseKernelError> {
    if owner_root == 0 || owner_root_generation == 0 || !userhi_l3_free_list_is_valid(state) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let pool_base = kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(
        addr_of!(L3_USERHI12_POOL).cast::<PageTable>(),
    ))
    .as_u64();
    if entries
        .iter()
        .any(|entry| entry.owner_root_generation != owner_root_generation)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    // Both inventories borrow the same locked state through every validation
    // pass. No pool-sized arrays are placed on the EL1 stack during teardown.
    let planned = entries.iter().map(|entry| FixedSlotWitnessV1 {
        slot_index: entry.pool_index,
        physical_start: entry.l3_phys,
        owner_identity: owner_root,
        owner_generation: entry.owner_root_generation,
        issue_generation: entry.issue_generation,
    });
    let currently_owned = (0..state.next)
        .filter(|&index| state.owner_roots[index] == owner_root)
        .map(|index| FixedSlotWitnessV1 {
            slot_index: index as u16,
            physical_start: pool_base + (index as u64) * 4096,
            owner_identity: state.owner_roots[index],
            owner_generation: state.owner_root_generations[index],
            issue_generation: state.issue_generations[index],
        });
    crate::memory::allocator_provenance_core::validate_fixed_slot_return_seal(
        planned,
        currently_owned,
        USERHI12_L3_POOL_SIZE,
        pool_base,
        4096,
        state.free.len(),
    )
    .map_err(|error| match error {
        AllocatorProvenanceError::CapacityExhausted => MappingLeaseKernelError::NoMemory,
        _ => MappingLeaseKernelError::Busy,
    })
}

/// Allocation-free revalidation used only after the exact MappingLease effect
/// ACK. The original arm already built the full fixed-slot seal; this pass
/// proves that no slot ownership, generation, free-list membership, or return
/// capacity changed while allocator guards were deliberately released.
fn revalidate_userhi_l3_reserved_returns_after_ack(
    state: &UserHiL3PoolState,
    entries: &[UserHiL3ReclaimEntry],
    owner_root: u64,
    owner_root_generation: u64,
) -> bool {
    if owner_root == 0
        || owner_root_generation == 0
        || !userhi_l3_free_list_is_valid(state)
        || state
            .free
            .len()
            .checked_add(entries.len())
            .is_none_or(|count| count > USERHI12_L3_POOL_SIZE)
    {
        return false;
    }
    let currently_owned = state.owner_roots[..state.next]
        .iter()
        .filter(|root| **root == owner_root)
        .count();
    if currently_owned != entries.len() {
        return false;
    }
    for (position, entry) in entries.iter().enumerate() {
        let index = usize::from(entry.pool_index);
        if index >= state.next
            || (position != 0 && entries[position - 1].pool_index >= entry.pool_index)
            || userhi_l3_pool_index(entry.l3_phys) != Some(index)
            || state.owner_roots[index] != owner_root
            || state.owner_root_generations[index] != owner_root_generation
            || entry.owner_root_generation != owner_root_generation
            || state.issue_generations[index] != entry.issue_generation
        {
            return false;
        }
    }
    true
}

#[inline(always)]
fn userhi_l3_nonzero_leaf_count(table: &PageTable) -> usize {
    table
        .0
        .iter()
        .filter(|descriptor| **descriptor != 0)
        .count()
}

#[inline(always)]
pub(crate) unsafe fn read_ttbr0() -> u64 {
    unsafe {
        let mut val: u64 = 0;
        asm!("mrs {v}, ttbr0_el1", v = out(reg) val, options(nostack, preserves_flags));
        val
    }
}

/// Invalidate this CPU's EL1 stage-1 translations.
///
/// Installing another root in TTBR0 changes only what this CPU translates
/// through. The other CPUs keep the entries of the roots they have installed,
/// and every removal or change of a mapping still broadcasts on its own.
///
/// # Safety
///
/// The caller must run at EL1 with the new TTBR0 value already installed.
#[inline(always)]
unsafe fn tlb_flush_local_v1() {
    unsafe {
        asm!(
            "dsb nshst",
            "tlbi vmalle1",
            "dsb nsh",
            "isb",
            options(nostack, preserves_flags)
        );
    }
}

/// Install one exact raw TTBR0 value and return the raw architectural
/// readback after DSB/TLBI/DSB/ISB completion.
#[inline(always)]
pub(in crate::arch::aarch64) unsafe fn install_ttbr0_with_full_barriers(
    raw_ttbr0: u64,
) -> (u64, InnerShareableTlbShootdownReceiptV1) {
    unsafe {
        asm!(
            "dsb ish",
            "msr ttbr0_el1, {root}",
            "isb",
            root = in(reg) raw_ttbr0,
            options(nostack, preserves_flags)
        );
    }
    let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
    let readback = unsafe { read_ttbr0() };
    (readback, completion)
}

#[inline(always)]
pub(crate) fn ttbr_base(val: u64) -> u64 {
    // Strip ASID/RES0 and keep the base address bits.
    val & 0x0000_FFFF_FFFF_F000
}

#[inline(always)]
pub(in crate::arch::aarch64) unsafe fn write_ttbr0(val: u64) {
    unsafe {
        asm!(
            "msr ttbr0_el1, {v}",
            "isb",
            v = in(reg) val,
            options(nostack, preserves_flags)
        );
        tlb_flush_local_v1();
    }
}

/// Install the supplied user translation tables into TTBR0.
///
/// # Safety
///
/// The caller must ensure that `tables` names live, page-aligned translation
/// tables owned by the current address space, that the root table is valid for
/// TTBR0_EL1, and that no concurrent code is mutating those tables while the
/// base is installed and the TLB is flushed.
pub(super) unsafe fn activate_user_tables(tables: UserPageTables) {
    unsafe {
        let l0 = ttbr_base(tables.l0_phys);
        // The flush is unconditional: a root page released by one address
        // space can be the root of the next, so an equal TTBR0 value does not
        // show that this CPU's entries belong to these tables.
        if l0 != 0 {
            write_ttbr0(l0);
        }
    }
}

pub fn alloc_user_block_2m() -> Option<u64> {
    alloc_user_block_2m_typed().map(AllocationIdentityV1::physical_start)
}

pub(crate) fn alloc_user_block_2m_typed() -> Option<AllocationIdentityV1> {
    alloc_user_block_2m_identity_with_class(
        AllocationClassV1::LowUserBlock,
        AllocationOriginV1::FreshExtent,
    )
}

pub(crate) fn alloc_user_bootinfo_block_2m_typed() -> Option<UnpublishedBootInfoBlockOwnerV1> {
    alloc_user_block_2m_identity_with_class(
        AllocationClassV1::BootInfoBlock,
        AllocationOriginV1::FreshExtent,
    )
    .map(|identity| UnpublishedBootInfoBlockOwnerV1 {
        identity: Some(identity),
    })
}

pub(crate) fn alloc_initial_bootinfo_block_2m_typed() -> Option<UnpublishedBootInfoBlockOwnerV1> {
    alloc_user_block_2m_identity_with_class(
        AllocationClassV1::BootInfoBlock,
        AllocationOriginV1::InitialBootInfo,
    )
    .map(|identity| UnpublishedBootInfoBlockOwnerV1 {
        identity: Some(identity),
    })
}

/// Allocate the exact two BootInfo extents for the initial lifecycle pair.
///
/// The allocator provenance ledger admits exactly one `InitialBootInfo`
/// adoption.  The second member uses the ordinary typed BootInfo allocator in
/// the same class, not a second adoption.  If it cannot be issued, the first
/// owner is reclaimed before failure is reported; no scalar fallback or second
/// initial adoption is permitted here.
pub(crate) fn alloc_initial_bootinfo_pair_2m_typed() -> Option<[UnpublishedBootInfoBlockOwnerV1; 2]>
{
    let initial = alloc_initial_bootinfo_block_2m_typed()?;
    let sibling = match alloc_user_bootinfo_block_2m_typed() {
        Some(sibling) => sibling,
        None => {
            initial.reclaim_exact();
            return None;
        }
    };
    Some([initial, sibling])
}

fn alloc_user_block_2m_identity_with_class(
    class: AllocationClassV1,
    origin: AllocationOriginV1,
) -> Option<AllocationIdentityV1> {
    let allocation = { USER_BLOCK_POOL.lock().alloc_block_2m(class, origin) };
    match allocation {
        Ok(witness) => Some(witness.identity()),
        Err(_) => {
            crate::memory::reclaim::notify_allocation_failure();
            None
        }
    }
}

pub(crate) fn free_user_block_2m_exact_guarded(
    identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    expected_class: AllocationClassV1,
    mutation: &dyn MappingMutationAuthority,
) -> bool {
    if expected_class == AllocationClassV1::BootInfoBlock
        || identity.domain() != AllocatorDomainV1::UserBlock2M
        || identity.class() != expected_class
        || !mutation.permits_physical_reclaim(identity.physical_start(), identity.byte_len())
    {
        return false;
    }
    let mut pool = USER_BLOCK_POOL.lock();
    let Ok(token) = pool.provenance.reserve_return_identity(identity) else {
        return false;
    };
    pool.provenance.commit_return_infallible(token);
    true
}

pub(crate) fn free_user_block_2m_exact(
    identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    expected_class: AllocationClassV1,
) -> bool {
    if expected_class == AllocationClassV1::BootInfoBlock
        || identity.domain() != AllocatorDomainV1::UserBlock2M
        || identity.class() != expected_class
    {
        return false;
    }
    crate::memory::mapping_lease::with_physical_reclaim_guard(
        identity.physical_start(),
        identity.byte_len(),
        || {
            let mut pool = USER_BLOCK_POOL.lock();
            let Ok(token) = pool.provenance.reserve_return_identity(identity) else {
                return false;
            };
            pool.provenance.commit_return_infallible(token);
            true
        },
    )
    .is_ok_and(|released| released)
}

fn free_bootinfo_block_identity_exact(identity: AllocationIdentityV1) -> bool {
    if identity.domain() != AllocatorDomainV1::UserBlock2M
        || identity.class() != AllocationClassV1::BootInfoBlock
    {
        return false;
    }
    crate::memory::mapping_lease::with_physical_reclaim_guard(
        identity.physical_start(),
        identity.byte_len(),
        || {
            let mut pool = USER_BLOCK_POOL.lock();
            let Ok(token) = pool.provenance.reserve_return_identity(identity) else {
                return false;
            };
            pool.provenance.commit_return_infallible(token);
            true
        },
    )
    .is_ok_and(|released| released)
}

/// Prepare an exact last-root allocator binding before RES is acquired.
///
/// Only identities originating from ProcMem's owned user-page and owned
/// low-user-block journals are admitted. A transient index checks uniqueness
/// without changing journal order and is released before return-token storage
/// is allocated; the later arm only compares and reserves exact ledger tokens.
pub(crate) fn prepare_user_allocator_return_batch_binding_owned_exact(
    root: u64,
    address_space_incarnation: u64,
    page_identities: Vec<AllocationIdentityV1>,
    block_identities: Vec<AllocationIdentityV1>,
) -> Result<UserAllocatorReturnBatchPreparedStorageV1, MappingLeaseKernelError> {
    if root == 0
        || address_space_incarnation == 0
        || page_identities.iter().any(|identity| {
            identity.domain() != AllocatorDomainV1::UserPage4K
                || identity.class() != AllocationClassV1::UserData
                || identity.byte_len() != 4096
        })
        || block_identities.iter().any(|identity| {
            identity.domain() != AllocatorDomainV1::UserBlock2M
                || identity.class() != AllocationClassV1::LowUserBlock
                || identity.byte_len() != BLOCK_2M
        })
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    if allocation_identity_sets_have_duplicates_v1(&page_identities, &block_identities)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    let mut block_returns = Vec::new();
    block_returns
        .try_reserve_exact(block_identities.len())
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    Ok(UserAllocatorReturnBatchPreparedStorageV1 {
        root,
        address_space_incarnation,
        page_identities,
        block_identities,
        block_returns,
    })
}

/// Every possible allocation precedes this transition. A failure restores the
/// page prefix first, then the blocks in reverse order, and returns the same
/// prepared storage to its caller.
pub(crate) fn arm_user_allocator_return_batch_bound_exact(
    mut storage: UserAllocatorReturnBatchPreparedStorageV1,
) -> Result<
    UserAllocatorReturnBatchV1,
    (
        MappingLeaseKernelError,
        UserAllocatorReturnBatchPreparedStorageV1,
    ),
> {
    if !storage.block_returns.is_empty()
        || storage.block_returns.capacity() < storage.block_identities.len()
    {
        return Err((MappingLeaseKernelError::Busy, storage));
    }
    let mut block_pool = USER_BLOCK_POOL.lock();
    let mut page_pool = USER_PAGE_POOL.lock();
    for &identity in &storage.block_identities {
        let Ok(token) = block_pool.provenance.reserve_return_identity(identity) else {
            while let Some(reservation) = storage.block_returns.pop() {
                block_pool
                    .provenance
                    .abort_return_infallible(reservation.token);
            }
            return Err((MappingLeaseKernelError::Busy, storage));
        };
        storage
            .block_returns
            .push(UserBlockReturnReservationV1 { token });
    }
    let page_identities = core::mem::take(&mut storage.page_identities);
    let page_returns = match page_pool.provenance.reserve_owned_returns(page_identities) {
        Ok(returns) => returns,
        Err((_, identities)) => {
            storage.page_identities = identities;
            while let Some(reservation) = storage.block_returns.pop() {
                block_pool
                    .provenance
                    .abort_return_infallible(reservation.token);
            }
            return Err((MappingLeaseKernelError::Busy, storage));
        }
    };
    drop(page_pool);
    drop(block_pool);
    Ok(UserAllocatorReturnBatchV1 {
        root: storage.root,
        address_space_incarnation: storage.address_space_incarnation,
        page_returns: Some(page_returns),
        block_identities: storage.block_identities,
        block_returns: storage.block_returns,
        terminal: false,
    })
}

/// Validate every descriptor and reclaim permission before a page-table
/// teardown starts mutating process metadata or translation state.
pub(crate) unsafe fn preflight_reclaim_user_tables_and_bootinfo_in_context(
    context: &AddressSpaceMutationContext,
    mutation: &dyn MappingMutationAuthority,
) -> Result<UserPageTableReclaimPlan, MappingLeaseKernelError> {
    let plan = unsafe { inventory_reclaim_user_tables_and_bootinfo_in_context(context)? };
    let bootinfo_byte_len = u64::from(plan.bootinfo_page_count.max(1)) * 4096;
    if !context.permits_virtual_mutation(mutation, BOOTINFO_UVA, bootinfo_byte_len) {
        return Err(MappingLeaseKernelError::Busy);
    }
    for span in plan.reclaim_physical_spans() {
        if !mutation.permits_physical_reclaim(span.physical_start, span.byte_len) {
            return Err(MappingLeaseKernelError::Busy);
        }
    }
    Ok(plan)
}

/// Build an immutable page-table reclaim inventory without mutation authority.
///
/// This is prepare-only state: it is not acceptance evidence and does not
/// authorize descriptor or allocator mutation. A later guarded preflight must
/// still validate the inventory against a `MappingMutationAuthority`.
///
/// # Safety
///
/// The caller must hold lifecycle authority which keeps every table in
/// `context` live and excludes concurrent page-table mutation.
pub(crate) unsafe fn inventory_reclaim_user_tables_and_bootinfo_in_context(
    context: &AddressSpaceMutationContext,
) -> Result<UserPageTableReclaimPlan, MappingLeaseKernelError> {
    if !context.allocation_seal_is_current() {
        return Err(MappingLeaseKernelError::Busy);
    }
    let root_allocation_generation = context.root_allocation_generation();
    let tables = context.tables();
    let root = table_const_ptr_from_phys(PhysAddr::new(context.root_phys()));
    let l1_low_phys =
        unsafe { table_phys_from_desc((*root).0[0]) }.ok_or(MappingLeaseKernelError::Invalid)?;
    let l1_boot_phys =
        unsafe { table_phys_from_desc((*root).0[((BOOTINFO_UVA >> 39) & 0x1ff) as usize]) }
            .ok_or(MappingLeaseKernelError::Invalid)?;
    let l1_boot = table_const_ptr_from_phys(l1_boot_phys);
    let l2_bootinfo_phys =
        unsafe { table_phys_from_desc((*l1_boot).0[((BOOTINFO_UVA >> 30) & 0x1ff) as usize]) }
            .ok_or(MappingLeaseKernelError::Invalid)?;
    let l2_bootinfo = table_const_ptr_from_phys(l2_bootinfo_phys);
    let l3_bootinfo_phys =
        unsafe { table_phys_from_desc((*l2_bootinfo).0[((BOOTINFO_UVA >> 21) & 0x1ff) as usize]) }
            .ok_or(MappingLeaseKernelError::Invalid)?;
    let reclaim_table_phys = tables.structural_pages(
        l1_low_phys.as_u64(),
        l1_boot_phys.as_u64(),
        l2_bootinfo_phys.as_u64(),
        l3_bootinfo_phys.as_u64(),
    );
    if !reclaim_table_phys_are_well_formed_and_unique(&reclaim_table_phys) {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let Some(first_table_witness) = observe_user_page_allocation(reclaim_table_phys[0]) else {
        return Err(MappingLeaseKernelError::Busy);
    };
    let mut translation_table_identities =
        [first_table_witness.identity(); GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT];
    for (index, physical) in reclaim_table_phys.iter().copied().enumerate() {
        let Some(witness) = observe_user_page_allocation(physical) else {
            return Err(MappingLeaseKernelError::Busy);
        };
        if witness.identity().class() != AllocationClassV1::TranslationTable {
            return Err(MappingLeaseKernelError::Busy);
        }
        translation_table_identities[index] = witness.identity();
    }
    let l3_bootinfo = table_const_ptr_from_phys(l3_bootinfo_phys);
    let bootinfo_l3_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
    let bootinfo_desc = unsafe { (*l3_bootinfo).0[bootinfo_l3_base] };
    if bootinfo_desc != 0
        && ((bootinfo_desc & 0b11) != PAGE
            || (bootinfo_desc & (AP_USER_RW | AP_USER_RO)) != AP_USER_RO
            || (bootinfo_desc & UXN_PXN) != UXN_PXN)
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let bootinfo_identity = if bootinfo_desc == 0 {
        None
    } else {
        let witness = observe_user_block_allocation(bootinfo_desc & TABLE_ADDR_MASK)
            .filter(|witness| witness.identity().class() == AllocationClassV1::BootInfoBlock)
            .ok_or(MappingLeaseKernelError::Busy)?;
        Some(witness.identity())
    };
    let mut bootinfo_page_count = 0u32;
    if let Some(identity) = bootinfo_identity {
        while bootinfo_l3_base + (bootinfo_page_count as usize) < 512 {
            let index = bootinfo_l3_base + bootinfo_page_count as usize;
            let descriptor = unsafe { (*l3_bootinfo).0[index] };
            let expected = bootinfo_leaf_descriptor_v1(identity, bootinfo_page_count).unwrap_or(0);
            if descriptor == expected {
                bootinfo_page_count = bootinfo_page_count
                    .checked_add(1)
                    .ok_or(MappingLeaseKernelError::Invalid)?;
            } else if descriptor == 0 {
                break;
            } else {
                return Err(MappingLeaseKernelError::Invalid);
            }
        }
    }
    if bootinfo_identity.is_some() != (bootinfo_page_count != 0) {
        return Err(MappingLeaseKernelError::Invalid);
    }
    for index in 0..512usize {
        let in_bootinfo =
            index >= bootinfo_l3_base && index < bootinfo_l3_base + bootinfo_page_count as usize;
        if !in_bootinfo && unsafe { (*l3_bootinfo).0[index] } != 0 {
            return Err(MappingLeaseKernelError::Invalid);
        }
    }
    let low_l2 = table_const_ptr_from_phys(PhysAddr::new(tables.l2_low_phys));
    let mut expected_nonzero_low_block_count = 0usize;
    for index in 0..512usize {
        let descriptor = unsafe { (*low_l2).0[index] };
        if descriptor == 0 {
            continue;
        }
        match UserPageRegionV1::Low
            .classify_l2(descriptor)
            .map_err(|_| MappingLeaseKernelError::Invalid)?
        {
            UserL2EntryV1::Empty | UserL2EntryV1::Table => continue,
            UserL2EntryV1::LowBlock => {}
        }
        expected_nonzero_low_block_count = expected_nonzero_low_block_count
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::Invalid)?;
    }

    let mut userhi_l3_count = 0usize;
    for region in UserPageRegionV1::ALL {
        let parent_l2_phys = context.user_leaf_l2_phys(region);
        let parent = table_const_ptr_from_phys(PhysAddr::new(parent_l2_phys));
        for index in 0..512usize {
            let kind = region
                .classify_l2(unsafe { (*parent).0[index] })
                .map_err(|_| MappingLeaseKernelError::Invalid)?;
            if kind == UserL2EntryV1::Table {
                userhi_l3_count = userhi_l3_count
                    .checked_add(1)
                    .ok_or(MappingLeaseKernelError::NoMemory)?;
            }
        }
    }
    let mut userhi_l3_tables = Vec::new();
    userhi_l3_tables
        .try_reserve_exact(userhi_l3_count)
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    let l3_state = USERHI12_L3_STATE.lock();
    if !userhi_l3_free_list_is_valid(&l3_state) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let mut seen_l3 = [false; USERHI12_L3_POOL_SIZE];
    let mut expected_nonzero_leaf_count = 0usize;
    for region in UserPageRegionV1::ALL {
        let parent_l2_phys = context.user_leaf_l2_phys(region);
        let parent = table_const_ptr_from_phys(PhysAddr::new(parent_l2_phys));
        for index in 0..512usize {
            let descriptor = unsafe { (*parent).0[index] };
            if region
                .classify_l2(descriptor)
                .map_err(|_| MappingLeaseKernelError::Invalid)?
                != UserL2EntryV1::Table
            {
                continue;
            }
            let l3_phys = userhi_l3_table_phys_from_desc(descriptor)
                .ok_or(MappingLeaseKernelError::Invalid)?
                .as_u64();
            let pool_index =
                userhi_l3_pool_index(l3_phys).ok_or(MappingLeaseKernelError::Invalid)?;
            if l3_state.owner_roots[pool_index] != context.root_phys()
                || l3_state.owner_root_generations[pool_index] != root_allocation_generation
                || seen_l3[pool_index]
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            seen_l3[pool_index] = true;
            let l3 = unsafe { &*table_const_ptr_from_phys(PhysAddr::new(l3_phys)) };
            expected_nonzero_leaf_count = expected_nonzero_leaf_count
                .checked_add(userhi_l3_nonzero_leaf_count(l3))
                .ok_or(MappingLeaseKernelError::NoMemory)?;
            userhi_l3_tables.push(UserHiL3ReclaimEntry {
                parent_l2_phys,
                index: index as u16,
                pool_index: pool_index as u16,
                descriptor,
                l3_phys,
                owner_root_generation: root_allocation_generation,
                issue_generation: l3_state.issue_generations[pool_index],
            });
        }
    }
    userhi_l3_tables.sort_unstable_by_key(|entry| entry.pool_index);
    validate_userhi_l3_return_seal(
        &l3_state,
        &userhi_l3_tables,
        context.root_phys(),
        root_allocation_generation,
    )?;
    drop(l3_state);

    let mut physical_spans = Vec::new();
    physical_spans
        .try_reserve_exact(
            reclaim_table_phys
                .len()
                .checked_add(userhi_l3_tables.len())
                .and_then(|count| count.checked_add(usize::from(bootinfo_desc != 0)))
                .ok_or(MappingLeaseKernelError::NoMemory)?,
        )
        .map_err(|_| MappingLeaseKernelError::NoMemory)?;
    physical_spans.extend(
        reclaim_table_phys.map(|physical_start| ReclaimPhysicalSpan {
            physical_start,
            byte_len: 4096,
            kind: ReclaimPhysicalSpanKind::TranslationTable,
        }),
    );
    physical_spans.extend(userhi_l3_tables.iter().map(|entry| ReclaimPhysicalSpan {
        physical_start: entry.l3_phys,
        byte_len: 4096,
        kind: ReclaimPhysicalSpanKind::UserHiL3Table,
    }));
    if bootinfo_desc != 0 {
        physical_spans.push(ReclaimPhysicalSpan {
            physical_start: bootinfo_desc & TABLE_ADDR_MASK,
            byte_len: BLOCK_2M,
            kind: ReclaimPhysicalSpanKind::BootInfoBlock,
        });
    }
    for (index, span) in physical_spans.iter().enumerate() {
        let span_end = span
            .physical_start
            .checked_add(span.byte_len)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        if physical_spans[index + 1..].iter().any(|other| {
            other
                .physical_start
                .checked_add(other.byte_len)
                .is_none_or(|other_end| {
                    span.physical_start < other_end && other.physical_start < span_end
                })
        }) {
            return Err(MappingLeaseKernelError::Invalid);
        }
    }

    Ok(UserPageTableReclaimPlan {
        // The caller must retain the Proc pin (or stronger explicit terminal
        // owner) beside this plan through validation and descriptor commit.
        context: unsafe { context.duplicate_for_retained_terminal_custody_unchecked() },
        root_allocation_generation,
        l1_low_phys: l1_low_phys.as_u64(),
        l1_boot_phys: l1_boot_phys.as_u64(),
        l2_bootinfo_phys: l2_bootinfo_phys.as_u64(),
        l3_bootinfo_phys: l3_bootinfo_phys.as_u64(),
        bootinfo_desc,
        bootinfo_page_count,
        translation_table_identities,
        bootinfo_identity,
        expected_nonzero_leaf_count,
        initial_image_export_excluded: false,
        expected_nonzero_low_block_count,
        exact_user_leaves: None,
        exact_low_user_blocks: None,
        userhi_l3_tables,
        physical_spans,
    })
}

unsafe fn validate_reclaim_user_tables_and_bootinfo_plan(
    plan: &UserPageTableReclaimPlan,
    mutation: &dyn MappingMutationAuthority,
    leaf_validation: UserPageTableLeafValidationV1,
) -> Result<(), MappingLeaseKernelError> {
    let context = &plan.context;
    let bootinfo_byte_len = u64::from(plan.bootinfo_page_count.max(1)) * 4096;
    if !context.permits_virtual_mutation(mutation, BOOTINFO_UVA, bootinfo_byte_len)
        || context.root_allocation_generation() != plan.root_allocation_generation
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let tables = context.tables();
    let root = table_const_ptr_from_phys(PhysAddr::new(context.root_phys()));
    let l1_low_desc = unsafe { (*root).0[0] };
    let l1_boot_desc = unsafe { (*root).0[((BOOTINFO_UVA >> 39) & 0x1ff) as usize] };
    if table_phys_from_desc(l1_low_desc).map(PhysAddr::as_u64) != Some(plan.l1_low_phys)
        || table_phys_from_desc(l1_boot_desc).map(PhysAddr::as_u64) != Some(plan.l1_boot_phys)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let reclaim_table_phys = tables.structural_pages(
        plan.l1_low_phys,
        plan.l1_boot_phys,
        plan.l2_bootinfo_phys,
        plan.l3_bootinfo_phys,
    );
    if !reclaim_table_phys_are_well_formed_and_unique(&reclaim_table_phys) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l1_low = table_const_ptr_from_phys(PhysAddr::new(plan.l1_low_phys));
    if unsafe { table_phys_from_desc((*l1_low).0[0]).map(PhysAddr::as_u64) }
        != Some(tables.l2_low_phys)
        || unsafe { table_phys_from_desc((*l1_low).0[12]).map(PhysAddr::as_u64) }
            != Some(tables.l2_userhi_phys)
        || unsafe { table_phys_from_desc((*l1_low).0[13]).map(PhysAddr::as_u64) }
            != Some(tables.l2_userhi13_phys)
        || !unsafe { private_l2_descriptors_match(&*l1_low, &tables.l2_private_phys) }
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l1_boot = table_const_ptr_from_phys(PhysAddr::new(plan.l1_boot_phys));
    if unsafe {
        table_phys_from_desc((*l1_boot).0[((BOOTINFO_UVA >> 30) & 0x1ff) as usize])
            .map(PhysAddr::as_u64)
    } != Some(plan.l2_bootinfo_phys)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l2_bootinfo = table_const_ptr_from_phys(PhysAddr::new(plan.l2_bootinfo_phys));
    if unsafe {
        table_phys_from_desc((*l2_bootinfo).0[((BOOTINFO_UVA >> 21) & 0x1ff) as usize])
            .map(PhysAddr::as_u64)
    } != Some(plan.l3_bootinfo_phys)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l3_bootinfo = table_const_ptr_from_phys(PhysAddr::new(plan.l3_bootinfo_phys));
    let bootinfo_l3_base = ((BOOTINFO_UVA >> 12) & 0x1ff) as usize;
    if unsafe { (*l3_bootinfo).0[bootinfo_l3_base] } != plan.bootinfo_desc {
        return Err(MappingLeaseKernelError::Busy);
    }
    for index in 0..512usize {
        let expected = if let Some(identity) = plan.bootinfo_identity
            && index >= bootinfo_l3_base
            && index < bootinfo_l3_base + plan.bootinfo_page_count as usize
        {
            bootinfo_leaf_descriptor_v1(identity, (index - bootinfo_l3_base) as u32)
                .ok_or(MappingLeaseKernelError::Busy)?
        } else {
            0
        };
        if unsafe { (*l3_bootinfo).0[index] } != expected {
            return Err(MappingLeaseKernelError::Busy);
        }
    }

    for phys in reclaim_table_phys {
        if !mutation.permits_physical_reclaim(phys, 4096) {
            return Err(MappingLeaseKernelError::Busy);
        }
    }
    if plan.bootinfo_desc != 0
        && !mutation.permits_physical_reclaim(plan.bootinfo_desc & TABLE_ADDR_MASK, BLOCK_2M)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    for (physical, expected_identity) in tables
        .structural_pages(
            plan.l1_low_phys,
            plan.l1_boot_phys,
            plan.l2_bootinfo_phys,
            plan.l3_bootinfo_phys,
        )
        .into_iter()
        .zip(plan.translation_table_identities)
    {
        if physical != expected_identity.physical_start()
            || observe_user_page_allocation(physical)
                .is_none_or(|witness| witness.identity() != expected_identity)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
    }
    if let Some(expected_identity) = plan.bootinfo_identity
        && observe_user_block_allocation(expected_identity.physical_start())
            .is_none_or(|witness| witness.identity() != expected_identity)
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    let l3_state = USERHI12_L3_STATE.lock();
    validate_userhi_l3_return_seal(
        &l3_state,
        &plan.userhi_l3_tables,
        context.root_phys(),
        plan.root_allocation_generation,
    )?;
    let mut seen_l3 = [false; USERHI12_L3_POOL_SIZE];
    let mut observed_nonzero_leaf_count = 0usize;
    for entry in &plan.userhi_l3_tables {
        let pool_index = entry.pool_index as usize;
        let parent_index = entry.index as usize;
        if pool_index >= USERHI12_L3_POOL_SIZE
            || parent_index >= 512
            || !UserPageRegionV1::ALL
                .iter()
                .any(|region| context.user_leaf_l2_phys(*region) == entry.parent_l2_phys)
            || seen_l3[pool_index]
            || userhi_l3_pool_index(entry.l3_phys) != Some(pool_index)
            || table_phys_from_desc(entry.descriptor).map(PhysAddr::as_u64) != Some(entry.l3_phys)
            || l3_state.owner_roots[pool_index] != context.root_phys()
            || l3_state.owner_root_generations[pool_index] != entry.owner_root_generation
            || entry.owner_root_generation != plan.root_allocation_generation
            || l3_state.issue_generations[pool_index] != entry.issue_generation
            || !mutation.permits_physical_reclaim(entry.l3_phys, 4096)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let parent = table_const_ptr_from_phys(PhysAddr::new(entry.parent_l2_phys));
        if unsafe { (*parent).0[parent_index] } != entry.descriptor {
            return Err(MappingLeaseKernelError::Busy);
        }
        let l3 = unsafe { &*table_const_ptr_from_phys(PhysAddr::new(entry.l3_phys)) };
        observed_nonzero_leaf_count = observed_nonzero_leaf_count
            .checked_add(userhi_l3_nonzero_leaf_count(l3))
            .ok_or(MappingLeaseKernelError::Busy)?;
        seen_l3[pool_index] = true;
    }
    unsafe {
        validate_user_page_table_leaf_mode(
            plan,
            &l3_state,
            mutation,
            leaf_validation,
            observed_nonzero_leaf_count,
        )?
    };
    let mut descriptor_count = 0usize;
    for region in UserPageRegionV1::ALL {
        let parent_l2_phys = context.user_leaf_l2_phys(region);
        let parent = table_const_ptr_from_phys(PhysAddr::new(parent_l2_phys));
        for index in 0..512usize {
            let kind = region
                .classify_l2(unsafe { (*parent).0[index] })
                .map_err(|_| MappingLeaseKernelError::Invalid)?;
            if kind == UserL2EntryV1::Table {
                descriptor_count = descriptor_count
                    .checked_add(1)
                    .ok_or(MappingLeaseKernelError::NoMemory)?;
            }
        }
    }
    if descriptor_count != plan.userhi_l3_tables.len() {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(())
}

/// Bind the immutable reclaim plan to fixed-capacity terminal return storage.
/// This is allocation-free and must run before the composed RES frontier.
pub(crate) fn prepare_reclaim_user_tables_and_bootinfo_terminal(
    plan: UserPageTableReclaimPlan,
) -> UserPageTableReclaimPreparedTerminalV1 {
    UserPageTableReclaimPreparedTerminalV1 {
        plan,
        translation_table_return_tokens: TranslationTableReturnTokenStorageV1::empty(),
    }
}

/// Bind the prepared paging plan to the exact ProcMem leaf journal before the
/// RES frontier. Recoverable validation failure returns both exact owners.
pub(crate) fn bind_reclaim_user_tables_and_bootinfo_exact_leaves(
    mut prepared: UserPageTableReclaimPreparedTerminalV1,
    exact_user_leaves: Vec<UserPageTableLeafIdentityV1>,
) -> Result<
    UserPageTableReclaimPreparedTerminalV1,
    (
        MappingLeaseKernelError,
        UserPageTableReclaimPreparedTerminalV1,
        Vec<UserPageTableLeafIdentityV1>,
    ),
> {
    use crate::memory::proc_mem_group_exit_core::{
        ExactLeafJournalBindErrorV1, bind_exact_leaf_journal_v1,
    };
    if let Err((error, leaves)) = bind_exact_leaf_journal_v1(
        &mut prepared.plan.exact_user_leaves,
        prepared.plan.expected_nonzero_leaf_count,
        exact_user_leaves,
        |leaf| leaf.va,
    ) {
        let error = match error {
            ExactLeafJournalBindErrorV1::Busy => MappingLeaseKernelError::Busy,
            ExactLeafJournalBindErrorV1::NoMemory => MappingLeaseKernelError::NoMemory,
        };
        return Err((error, prepared, leaves));
    }
    Ok(prepared)
}

/// Bind the prepared paging plan to every exact low-user block descriptor
/// before the RES frontier. An empty Vec is still an explicit complete
/// inventory; `None` is reserved for the compatibility path and cannot enter
/// the owned combined terminal.
pub(crate) fn bind_reclaim_user_tables_and_bootinfo_exact_low_blocks(
    mut prepared: UserPageTableReclaimPreparedTerminalV1,
    exact_low_user_blocks: Vec<LowUserBlockDescriptorIdentityV1>,
) -> Result<
    UserPageTableReclaimPreparedTerminalV1,
    (
        MappingLeaseKernelError,
        UserPageTableReclaimPreparedTerminalV1,
        Vec<LowUserBlockDescriptorIdentityV1>,
    ),
> {
    if prepared.plan.exact_low_user_blocks.is_some()
        || exact_low_user_blocks.len() != prepared.plan.expected_nonzero_low_block_count
        || exact_low_user_blocks
            .windows(2)
            .any(|pair| pair[0].va >= pair[1].va)
        || exact_low_user_blocks
            .iter()
            .enumerate()
            .any(|(index, block)| {
                exact_low_user_blocks[index + 1..]
                    .iter()
                    .any(|other| other.va == block.va || other.physical == block.physical)
            })
    {
        return Err((
            MappingLeaseKernelError::Busy,
            prepared,
            exact_low_user_blocks,
        ));
    }
    prepared.plan.exact_low_user_blocks = Some(exact_low_user_blocks);
    Ok(prepared)
}

/// Close the final pre-RES substitution boundary by owning the prepared page
/// tables and the exact armed allocator batch in one private-field value.
/// Recoverable failure returns both exact owners unchanged.
pub(crate) fn bind_reclaim_user_tables_and_bootinfo_required_returns(
    paging: UserPageTableReclaimPreparedTerminalV1,
    required_returns: UserAllocatorReturnBatchV1,
) -> Result<
    UserPageTableAllocatorPreparedBindingV1,
    (
        MappingLeaseKernelError,
        UserPageTableReclaimPreparedTerminalV1,
        UserAllocatorReturnBatchV1,
    ),
> {
    let Some((root, _address_space_incarnation)) = required_returns.exact_address_space_identity()
    else {
        return Err((MappingLeaseKernelError::Busy, paging, required_returns));
    };
    let Some(exact_low_user_blocks) = paging.plan.exact_low_user_blocks.as_ref() else {
        return Err((MappingLeaseKernelError::Busy, paging, required_returns));
    };
    let Some(exact_block_returns) = required_returns.exact_block_identities() else {
        return Err((MappingLeaseKernelError::Busy, paging, required_returns));
    };
    let low_allocator_returns_match = exact_low_user_blocks
        .iter()
        .filter(|block| block.allocator_return_required)
        .map(|block| block.physical)
        .eq(exact_block_returns
            .iter()
            .map(|identity| identity.physical_start()));
    if !paging.matches_exact_root(root)
        || paging.plan.exact_user_leaves.is_none()
        || !low_allocator_returns_match
    {
        return Err((MappingLeaseKernelError::Busy, paging, required_returns));
    }
    Ok(UserPageTableAllocatorPreparedBindingV1 {
        paging,
        required_returns,
    })
}

unsafe fn exact_user_page_table_leaf_descriptor_under_l3_state(
    plan: &UserPageTableReclaimPlan,
    l3_state: &UserHiL3PoolState,
    va: u64,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    if (va & 0xfff) != 0 || canonical_user_leaf_uva(va) != Some(va) {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let region =
        UserPageRegionV1::for_canonical_address(va).ok_or(MappingLeaseKernelError::Invalid)?;
    let parent_l2_phys = plan.context.user_leaf_l2_phys(region);
    let parent_index = ((va >> 21) & 0x1ff) as u16;
    let Some(entry) = plan
        .userhi_l3_tables
        .iter()
        .find(|entry| entry.parent_l2_phys == parent_l2_phys && entry.index == parent_index)
    else {
        return Ok(None);
    };
    let pool_index = entry.pool_index as usize;
    if pool_index >= USERHI12_L3_POOL_SIZE
        || userhi_l3_pool_index(entry.l3_phys) != Some(pool_index)
        || l3_state.owner_roots[pool_index] != plan.context.root_phys()
        || l3_state.owner_root_generations[pool_index] != entry.owner_root_generation
        || entry.owner_root_generation != plan.root_allocation_generation
        || l3_state.issue_generations[pool_index] != entry.issue_generation
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let parent = table_const_ptr_from_phys(PhysAddr::new(parent_l2_phys));
    if unsafe { (*parent).0[parent_index as usize] } != entry.descriptor {
        return Err(MappingLeaseKernelError::Busy);
    }
    let l3 = table_const_ptr_from_phys(PhysAddr::new(entry.l3_phys));
    let descriptor = unsafe { (*l3).0[((va >> 12) & 0x1ff) as usize] };
    Ok(((descriptor & 0b11) == PAGE).then_some(descriptor))
}

unsafe fn validate_exact_low_user_block_descriptors(
    plan: &UserPageTableReclaimPlan,
    mutation: &dyn MappingMutationAuthority,
) -> Result<(), MappingLeaseKernelError> {
    let blocks = plan
        .exact_low_user_blocks
        .as_ref()
        .ok_or(MappingLeaseKernelError::Busy)?;
    let low_l2 = plan.context.low_l2_ptr();
    let mut observed_count = 0usize;
    for index in 0..512usize {
        let current = unsafe { (*low_l2).0[index] };
        match UserPageRegionV1::Low
            .classify_l2(current)
            .map_err(|_| MappingLeaseKernelError::Busy)?
        {
            UserL2EntryV1::Empty => continue,
            UserL2EntryV1::Table => {
                // The enclosing validator holds L3 custody and validates every
                // retained table's root/pool generation. A type bit alone may
                // never hide an unrecorded table from completeness accounting.
                if !retained_low_l3_descriptor_matches(plan, index, current) {
                    return Err(MappingLeaseKernelError::Busy);
                }
                continue;
            }
            UserL2EntryV1::LowBlock => {}
        }
        let block = blocks
            .get(observed_count)
            .ok_or(MappingLeaseKernelError::Busy)?;
        let expected_va = (index as u64) * BLOCK_2M;
        if !plan
            .context
            .permits_virtual_mutation(mutation, expected_va, BLOCK_2M)
            || (block.allocator_return_required
                && !mutation.permits_physical_reclaim(block.physical, BLOCK_2M))
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        if block.va != expected_va
            || current != block.descriptor
            || low_user_block_phys_from_desc(current) != Some(block.physical)
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        observed_count = observed_count
            .checked_add(1)
            .ok_or(MappingLeaseKernelError::Busy)?;
    }
    if observed_count != plan.expected_nonzero_low_block_count || observed_count != blocks.len() {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(())
}

fn retained_low_l3_descriptor_matches(
    plan: &UserPageTableReclaimPlan,
    index: usize,
    descriptor: u64,
) -> bool {
    UserPageRegionV1::Low.classify_l2(descriptor) == Ok(UserL2EntryV1::Table)
        && plan.userhi_l3_tables.iter().any(|entry| {
            entry.parent_l2_phys == plan.context.tables.l2_low_phys
                && usize::from(entry.index) == index
                && entry.descriptor == descriptor
        })
}

unsafe fn validate_user_page_table_leaf_mode(
    plan: &UserPageTableReclaimPlan,
    l3_state: &UserHiL3PoolState,
    mutation: &dyn MappingMutationAuthority,
    leaf_validation: UserPageTableLeafValidationV1,
    observed_nonzero_leaf_count: usize,
) -> Result<(), MappingLeaseKernelError> {
    match leaf_validation {
        UserPageTableLeafValidationV1::DescriptorClearedNoUserDataReturns => {
            if observed_nonzero_leaf_count != 0
                || plan.exact_user_leaves.is_some()
                || plan.exact_low_user_blocks.is_some()
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            let low_l2 = plan.context.low_l2_ptr();
            for index in 0..512usize {
                let descriptor = unsafe { (*low_l2).0[index] };
                if descriptor != 0 && !retained_low_l3_descriptor_matches(plan, index, descriptor) {
                    return Err(MappingLeaseKernelError::Busy);
                }
            }
        }
        UserPageTableLeafValidationV1::InventoriedExact => {
            let exact_user_leaves = plan
                .exact_user_leaves
                .as_ref()
                .ok_or(MappingLeaseKernelError::Busy)?;
            if observed_nonzero_leaf_count != plan.expected_nonzero_leaf_count
                || exact_user_leaves.len() != plan.expected_nonzero_leaf_count
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            for leaf in exact_user_leaves {
                let current = unsafe {
                    exact_user_page_table_leaf_descriptor_under_l3_state(plan, l3_state, leaf.va)?
                };
                if current != Some(leaf.descriptor)
                    || leaf.descriptor & TABLE_ADDR_MASK != leaf.physical
                {
                    return Err(MappingLeaseKernelError::Busy);
                }
            }
            unsafe { validate_exact_low_user_block_descriptors(plan, mutation)? };
        }
    }
    Ok(())
}

fn abort_paging_arm_return_tokens(
    translation_table_return_tokens: &mut TranslationTableReturnTokenStorageV1,
    bootinfo_return_token: &mut Option<AllocatorReturnTokenV1<USER_BLOCK_POOL_LEDGER_BRAND>>,
    block_pool: &mut UserBlockPool,
    page_pool: &mut UserPagePool,
) {
    translation_table_return_tokens.abort_with_pool(page_pool);
    if let Some(token) = bootinfo_return_token.take() {
        block_pool.provenance.abort_return_infallible(token);
    }
}

/// Arm a prepared last-root reclaim plan without crossing the descriptor
/// mutation frontier. The final arm allocates nothing: under canonical
/// L3 -> block -> page guards it only revalidates state and reserves tokens.
/// Every recoverable failure returns the exact plan and fixed storage owner.
unsafe fn arm_reclaim_user_tables_and_bootinfo_state(
    prepared: UserPageTableReclaimPreparedTerminalV1,
    mutation: &dyn MappingMutationAuthority,
    leaf_validation: UserPageTableLeafValidationV1,
) -> Result<
    UserPageTableReclaimArmedStateV1,
    (
        MappingLeaseKernelError,
        UserPageTableReclaimPreparedTerminalV1,
    ),
> {
    if let Err(error) = unsafe {
        validate_reclaim_user_tables_and_bootinfo_plan(&prepared.plan, mutation, leaf_validation)
    } {
        return Err((error, prepared));
    }
    if !prepared.translation_table_return_tokens.is_empty() {
        return Err((MappingLeaseKernelError::Busy, prepared));
    }
    let physical_exec_retirement =
        match crate::memory::physical_access::PreparedRootRetirement::prepare(
            prepared.plan.context.root_phys(),
            prepared.plan.root_allocation_generation,
        ) {
            Ok(owner) => owner,
            Err(_) => return Err((MappingLeaseKernelError::Busy, prepared)),
        };
    let UserPageTableReclaimPreparedTerminalV1 {
        plan,
        mut translation_table_return_tokens,
    } = prepared;

    // Fixed-slot L3 return capacity and exact ownership were checked by the
    // full validator above. Recheck under the state lock before reserving any
    // allocator token so every fallible observation precedes arm.
    let l3_state = USERHI12_L3_STATE.lock();
    let l3_revalidation = (|| -> Result<(), MappingLeaseKernelError> {
        validate_userhi_l3_return_seal(
            &l3_state,
            &plan.userhi_l3_tables,
            plan.context.root_phys(),
            plan.root_allocation_generation,
        )?;
        let mut observed_nonzero_leaf_count = 0usize;
        for entry in &plan.userhi_l3_tables {
            if l3_state.owner_roots[entry.pool_index as usize] != plan.context.root_phys()
                || l3_state.owner_root_generations[entry.pool_index as usize]
                    != plan.root_allocation_generation
                || entry.owner_root_generation != plan.root_allocation_generation
                || l3_state.issue_generations[entry.pool_index as usize] != entry.issue_generation
            {
                return Err(MappingLeaseKernelError::Busy);
            }
            let parent = table_const_ptr_from_phys(PhysAddr::new(entry.parent_l2_phys));
            if unsafe { (*parent).0[entry.index as usize] } != entry.descriptor {
                return Err(MappingLeaseKernelError::Busy);
            }
            let l3 = unsafe { &*table_const_ptr_from_phys(PhysAddr::new(entry.l3_phys)) };
            observed_nonzero_leaf_count = observed_nonzero_leaf_count
                .checked_add(userhi_l3_nonzero_leaf_count(l3))
                .ok_or(MappingLeaseKernelError::Busy)?;
        }
        unsafe {
            validate_user_page_table_leaf_mode(
                &plan,
                &l3_state,
                mutation,
                leaf_validation,
                observed_nonzero_leaf_count,
            )?
        };
        Ok(())
    })();
    if let Err(error) = l3_revalidation {
        return Err((
            error,
            UserPageTableReclaimPreparedTerminalV1 {
                plan,
                translation_table_return_tokens,
            },
        ));
    }

    let mut block_pool = USER_BLOCK_POOL.lock();
    let mut bootinfo_return_token = match plan.bootinfo_identity {
        Some(identity) => match block_pool.provenance.reserve_return_identity(identity) {
            Ok(token) => Some(token),
            Err(_) => {
                return Err((
                    MappingLeaseKernelError::Busy,
                    UserPageTableReclaimPreparedTerminalV1 {
                        plan,
                        translation_table_return_tokens,
                    },
                ));
            }
        },
        None => None,
    };
    let mut page_pool = USER_PAGE_POOL.lock();
    let mut page_reservation_failed = false;
    for (slot, identity) in translation_table_return_tokens
        .slots
        .iter_mut()
        .zip(plan.translation_table_identities.iter().copied())
    {
        match page_pool.provenance.reserve_return_identity(identity) {
            Ok(token) => *slot = Some(token),
            Err(_) => {
                page_reservation_failed = true;
                break;
            }
        }
    }
    if page_reservation_failed {
        abort_paging_arm_return_tokens(
            &mut translation_table_return_tokens,
            &mut bootinfo_return_token,
            &mut block_pool,
            &mut page_pool,
        );
        return Err((
            MappingLeaseKernelError::Busy,
            UserPageTableReclaimPreparedTerminalV1 {
                plan,
                translation_table_return_tokens,
            },
        ));
    }

    Ok(UserPageTableReclaimArmedStateV1 {
        plan: Some(plan),
        physical_exec_retirement: Some(physical_exec_retirement),
        leaf_validation,
        l3_state: Some(l3_state),
        block_pool: Some(block_pool),
        page_pool: Some(page_pool),
        page_return_tokens: Some(translation_table_return_tokens),
        bootinfo_return_token,
        terminal: false,
        _not_send_sync: PhantomData,
    })
}

#[derive(Clone, Copy)]
enum UserPageTableLeafValidationV1 {
    /// Allocation/registration rollback callers have already cleared every
    /// user descriptor and carry no user-data allocator-return inventory.
    DescriptorClearedNoUserDataReturns,
    /// Composed last-root callers arm against the exact pre-RES inventory.
    InventoriedExact,
}

/// Borrowed descriptor-cleared rollback arm. This wrapper remains
/// non-acceptance state and cannot carry a user-data return batch.
pub(crate) unsafe fn arm_reclaim_user_tables_and_bootinfo_plan<'a>(
    prepared: UserPageTableReclaimPreparedTerminalV1,
    mutation: &'a dyn MappingMutationAuthority,
) -> Result<
    UserPageTableReclaimTerminalSealV1<'a>,
    (
        MappingLeaseKernelError,
        UserPageTableReclaimPreparedTerminalV1,
    ),
> {
    let state = unsafe {
        arm_reclaim_user_tables_and_bootinfo_state(
            prepared,
            mutation,
            UserPageTableLeafValidationV1::DescriptorClearedNoUserDataReturns,
        )?
    };
    Ok(UserPageTableReclaimTerminalSealV1 {
        state,
        _mutation: mutation,
    })
}

/// Bind and arm the exact ProcMem descriptor inventory before the first
/// descriptor effect of a last-root teardown.
///
/// Every error is mutation-zero. The returned owner contains the allocator
/// reservations and pool guards needed by the irreversible suffix, so its
/// commit cannot allocate or invoke caller policy.
pub(crate) unsafe fn prepare_page_table_reclaim_before_descriptor_effects<'a>(
    plan: UserPageTableReclaimPlan,
    exact_user_leaves: Vec<UserPageTableLeafIdentityV1>,
    exact_low_user_blocks: Vec<LowUserBlockDescriptorIdentityV1>,
    mutation: &'a dyn MappingMutationAuthority,
) -> Result<PreparedPageTableReclaimV1<'a>, MappingLeaseKernelError> {
    let prepared = prepare_reclaim_user_tables_and_bootinfo_terminal(plan);
    let prepared = bind_reclaim_user_tables_and_bootinfo_exact_leaves(prepared, exact_user_leaves)
        .map_err(|(error, _prepared, _leaves)| error)?;
    let prepared =
        bind_reclaim_user_tables_and_bootinfo_exact_low_blocks(prepared, exact_low_user_blocks)
            .map_err(|(error, _prepared, _blocks)| error)?;
    let state = unsafe {
        arm_reclaim_user_tables_and_bootinfo_state(
            prepared,
            mutation,
            UserPageTableLeafValidationV1::InventoriedExact,
        )
    }
    .map_err(|(error, _prepared)| error)?;
    Ok(PreparedPageTableReclaimV1 {
        state: Some(state),
        _mutation: mutation,
    })
}

/// Commit descriptor-cleared allocation/registration rollback after routing
/// the mutation through the split terminal seal.
pub(crate) unsafe fn commit_reclaim_user_tables_and_bootinfo_plan(
    plan: UserPageTableReclaimPlan,
    mutation: &dyn MappingMutationAuthority,
) -> Result<(), MappingLeaseKernelError> {
    let prepared = prepare_reclaim_user_tables_and_bootinfo_terminal(plan);
    let seal = unsafe { arm_reclaim_user_tables_and_bootinfo_plan(prepared, mutation) }
        .map_err(|(error, _prepared)| error)?;
    seal.commit_infallible();
    Ok(())
}

/// Allocate and initialize a fresh set of user page tables.
///
/// # Safety
///
/// The user page-table pool must already contain kernel-mapped, page-aligned
/// physical pages that are exclusively owned by the pool. The caller becomes
/// responsible for consuming the returned linear owner into one Proc identity
/// or reclaiming it through `UnpublishedUserPageTablesOwnerV1`.
fn reclaim_partial_translation_table_allocations_or_fail_stop(physicals: &[u64]) {
    let all_returned = {
        let mut pool = USER_PAGE_POOL.lock();
        let mut all_returned = true;
        for physical in physicals.iter().rev().copied() {
            if pool.free_page(physical) != Some(AllocationClassV1::TranslationTable) {
                all_returned = false;
                break;
            }
        }
        all_returned
    };
    if !all_returned {
        paging_post_effect_ack_fail_stop();
    }
}

pub(crate) unsafe fn alloc_user_pagetables() -> Option<UnpublishedUserPageTablesOwnerV1> {
    unsafe {
        let mut allocated = [0u64; GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT];
        let mut allocated_count = 0usize;
        for index in 0..allocated.len() {
            let Some(physical) = alloc_user_page_with_class(AllocationClassV1::TranslationTable)
            else {
                reclaim_partial_translation_table_allocations_or_fail_stop(
                    &allocated[..allocated_count],
                );
                return None;
            };
            allocated[index] = physical;
            allocated_count += 1;
        }
        let [
            l0_phys,
            l1_low_phys,
            l1_boot_phys,
            l2_low_phys,
            l2_userhi12_phys,
            l2_userhi13_phys,
            l2_bootinfo_phys,
            l3_bootinfo_phys,
            l2_private_phys @ ..,
        ] = allocated;

        let l0_ptr = table_ptr_from_phys(PhysAddr::new(l0_phys));
        let l1_low_ptr = table_ptr_from_phys(PhysAddr::new(l1_low_phys));
        let l1_boot_ptr = table_ptr_from_phys(PhysAddr::new(l1_boot_phys));
        let l2_low_ptr = table_ptr_from_phys(PhysAddr::new(l2_low_phys));
        let l2_userhi12_ptr = table_ptr_from_phys(PhysAddr::new(l2_userhi12_phys));
        let l2_userhi13_ptr = table_ptr_from_phys(PhysAddr::new(l2_userhi13_phys));
        let private_tables =
            l2_private_phys.map(|physical| table_ptr_from_phys(PhysAddr::new(physical)));
        let l2_bootinfo_ptr = table_ptr_from_phys(PhysAddr::new(l2_bootinfo_phys));
        let l3_bootinfo_ptr = table_ptr_from_phys(PhysAddr::new(l3_bootinfo_phys));

        ptr::write_bytes(l0_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::copy_nonoverlapping(
            addr_of!(L1_LOW) as *const u8,
            l1_low_ptr as *mut u8,
            core::mem::size_of::<PageTable>(),
        );
        ptr::copy_nonoverlapping(
            addr_of!(L1_BOOTINFO) as *const u8,
            l1_boot_ptr as *mut u8,
            core::mem::size_of::<PageTable>(),
        );
        ptr::copy_nonoverlapping(
            addr_of!(L2_LOW0) as *const u8,
            l2_low_ptr as *mut u8,
            core::mem::size_of::<PageTable>(),
        );
        // Per-process L2 must not inherit kernel-only MMIO mappings (e.g. 0x0800_0000/0x0900_0000).
        // Otherwise large user images crossing that range fail with EPERM on exo_alloc_and_map.
        for ent in &mut (*l2_low_ptr).0 {
            if *ent != 0 && (*ent & (AP_USER_RW | AP_USER_RO)) == 0 {
                *ent = 0;
            }
        }
        // High user mappings are per-process isolation state. Do not inherit
        // the kernel bootstrap L2 entries, because they may contain rootless
        // user mappings from another process.
        ptr::write_bytes(
            l2_userhi12_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l2_userhi13_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        for table in private_tables {
            ptr::write_bytes(table, 0, 1);
        }
        ptr::write_bytes(
            l2_bootinfo_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l3_bootinfo_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );

        set_table_phys(l0_ptr, 0, PhysAddr::new(l1_low_phys));
        set_table_phys(
            l0_ptr,
            ((BOOTINFO_UVA >> 39) & 0x1ff) as usize,
            PhysAddr::new(l1_boot_phys),
        );
        set_table_phys(l1_low_ptr, 0, PhysAddr::new(l2_low_phys));
        set_table_phys(l1_low_ptr, 12, PhysAddr::new(l2_userhi12_phys));
        set_table_phys(l1_low_ptr, 13, PhysAddr::new(l2_userhi13_phys));
        for (index, physical) in l2_private_phys.into_iter().enumerate() {
            set_table_phys(
                l1_low_ptr,
                abi::aarch64_private_memory::FIRST_PRIVATE_SLOT + index,
                PhysAddr::new(physical),
            );
        }
        set_table_phys(
            l1_boot_ptr,
            ((BOOTINFO_UVA >> 30) & 0x1ff) as usize,
            PhysAddr::new(l2_bootinfo_phys),
        );
        set_table_phys(
            l2_bootinfo_ptr,
            ((BOOTINFO_UVA >> 21) & 0x1ff) as usize,
            PhysAddr::new(l3_bootinfo_phys),
        );

        let tables = UserPageTables {
            l0_phys,
            l2_low_phys,
            l2_userhi_phys: l2_userhi12_phys,
            l2_userhi13_phys,
            l2_private_phys,
        };
        let physicals = allocated;
        let Some(allocation_identities) = capture_translation_table_identity_seal(physicals) else {
            reclaim_partial_translation_table_allocations_or_fail_stop(&physicals);
            return None;
        };
        // The immutable allocation inventory travels through both participants
        // of bootstrap. Move its handle through the nested rollback paths.
        let Ok(allocation_identities) = alloc::boxed::Box::try_new(allocation_identities) else {
            reclaim_partial_translation_table_allocations_or_fail_stop(&physicals);
            return None;
        };
        Some(UnpublishedUserPageTablesOwnerV1 {
            tables,
            allocation_identities,
            bootinfo_identity: None,
            bootinfo_full_pid: 0,
            bootinfo_page_count: 0,
            bootinfo_content_len: 0,
            bootinfo_content_digest: abi::proof::Digest256::zero(),
            bootinfo_mapping_receipt_digest: abi::proof::Digest256::zero(),
            bootinfo_shootdown_sequence: 0,
            bootinfo_seal: None,
            bootinfo_detached: false,
            state: UnpublishedUserPageTablesStateV1::Allocated,
        })
    }
}

#[inline(always)]
pub fn phys_to_virt(phys: u64) -> *mut u8 {
    phys_addr_to_kva(PhysAddr::new(phys)).as_mut_ptr::<u8>()
}

pub fn translate_user_va(l0_phys: u64, va: u64) -> Option<(u64, u64)> {
    let l0_phys = ttbr_base(l0_phys);
    if !is_canonical_low_addr(va) || l0_phys == 0 {
        return None;
    }
    const L1_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_C000_0000; // [47:30]
    const L2_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_FFE0_0000; // [47:21]
    const L3_PAGE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000; // [47:12]
    let l0_idx = ((va >> 39) & 0x1ff) as usize;
    let l1_idx = ((va >> 30) & 0x1ff) as usize;
    let l2_idx = ((va >> 21) & 0x1ff) as usize;
    let l3_idx = ((va >> 12) & 0x1ff) as usize;

    let l0 = unsafe { &*table_const_ptr_from_phys(PhysAddr::new(l0_phys)) };
    let l0e = l0.0[l0_idx];
    let l1_phys = table_phys_from_desc(l0e)?;
    let l1 = unsafe { &*table_const_ptr_from_phys(l1_phys) };
    let l1e = l1.0[l1_idx];
    match l1e & 0b11 {
        0 => return None,
        BLOCK => {
            let base = l1e & L1_BLOCK_ADDR_MASK;
            let pa = base + (va & ((1u64 << 30) - 1));
            return Some((l1e, pa));
        }
        TABLE => {}
        _ => return None,
    }

    let l2_phys = table_phys_from_desc(l1e)?;
    let l2 = unsafe { &*table_const_ptr_from_phys(l2_phys) };
    let l2e = l2.0[l2_idx];
    match l2e & 0b11 {
        0 => return None,
        BLOCK => {
            let base = l2e & L2_BLOCK_ADDR_MASK;
            let pa = base + (va & ((1u64 << 21) - 1));
            return Some((l2e, pa));
        }
        TABLE => {}
        _ => return None,
    }

    let l3_phys = table_phys_from_desc(l2e)?;
    let l3 = unsafe { &*table_const_ptr_from_phys(l3_phys) };
    let l3e = l3.0[l3_idx];
    if (l3e & 0b11) != PAGE {
        return None;
    }
    let base = l3e & L3_PAGE_ADDR_MASK;
    let pa = base + (va & 0xFFF);
    Some((l3e, pa))
}

/// Non-forgeable completion receipt for one EL1 stage-1 TLB invalidation
/// broadcast to the inner-shareable domain.
///
/// Construction remains private to the architectural TLBI primitive.  The
/// monotonic sequence is allocated only after DSB/ISB completion and is used
/// by mapping transactions to reject local-only invalidation as a commit
/// boundary.
#[must_use = "descriptor effects require a completed inner-shareable shootdown receipt"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct InnerShareableTlbShootdownReceiptV1 {
    sequence: u64,
}

/// Minted only by the exact raw-root detach path after its descriptor stores
/// and inner-shareable TLBI. Scalars and a generic shootdown cannot mint it.
#[must_use]
pub(crate) struct PhysicalExecRootCutoverReceiptV1 {
    root: u64,
    generation: u64,
    completion: InnerShareableTlbShootdownReceiptV1,
}
impl PhysicalExecRootCutoverReceiptV1 {
    pub(crate) fn exact_completed_identity(self) -> (u64, u64) {
        if self.root == 0 || self.generation == 0 || !self.completion.is_complete() {
            paging_post_effect_ack_fail_stop();
        }
        (self.root, self.generation)
    }
}

impl InnerShareableTlbShootdownReceiptV1 {
    pub(crate) const fn sequence(self) -> u64 {
        self.sequence
    }

    pub(crate) const fn is_complete(self) -> bool {
        self.sequence != 0
    }
}

/// Broadcast-invalidate all EL1 stage-1 translations and return only after
/// completion is visible throughout the inner-shareable domain.
///
/// # Safety
///
/// The caller must run at EL1 and must have completed every page-table store
/// that precedes this shootdown.  `DSB ISHST` orders descriptor writes before
/// `TLBI VMALLE1IS`; the trailing `DSB ISH` and `ISB` complete the broadcast
/// before the receipt sequence is published.
#[inline(always)]
pub(crate) unsafe fn tlb_shootdown_inner_shareable_all_v1() -> InnerShareableTlbShootdownReceiptV1 {
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vmalle1is",
            "dsb ish",
            "isb",
            options(nostack, preserves_flags)
        );
    }
    InnerShareableTlbShootdownReceiptV1 {
        sequence: next_completed_tlbi_sequence(),
    }
}

// A single new 4 KiB data leaf in an existing L3 table, in a slot that held
// no descriptor. The VA is canonical, and the effect plan excludes a
// contiguous hint or a topology change. A translation fault is never cached
// in a TLB, so no CPU holds an entry for this address and none is
// invalidated: the barriers complete the store before any later table walk.
// The receipt still orders this publication among the completed ones.
unsafe fn publish_demand_leaf(va: u64) -> ExactDescriptorShootdownV1 {
    unsafe {
        asm!("dsb ishst", "isb", options(nostack, preserves_flags));
    }
    ExactDescriptorShootdownV1::DemandLeaf {
        va,
        sequence: next_completed_tlbi_sequence(),
    }
}

fn next_completed_tlbi_sequence() -> u64 {
    INNER_SHAREABLE_TLB_SHOOTDOWN_SEQUENCE_V1
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |previous| {
            previous.checked_add(1)
        })
        .map(|previous| previous + 1)
        .unwrap_or_else(|_| paging_post_effect_ack_fail_stop())
}

/// Flush all EL1 stage-1 TLB entries visible to this kernel.
///
/// # Safety
///
/// The caller must run at a privilege level where `tlbi vmalle1is` is legal
/// and must only use this after page-table writes are complete enough for a
/// global invalidation to expose them. This affects all EL1 translations, not
/// just the mapping being edited. New transactional code must consume
/// `tlb_shootdown_inner_shareable_all_v1` directly so completion cannot be
/// silently discarded.
#[inline(always)]
pub unsafe fn tlb_flush_all() {
    let _completed = unsafe { tlb_shootdown_inner_shareable_all_v1() };
}

#[inline(always)]
pub(crate) fn align_down_u64(v: u64, a: u64) -> u64 {
    debug_assert!(a.is_power_of_two());
    v & !(a - 1)
}

#[inline(always)]
pub(crate) fn align_up_u64(v: u64, a: u64) -> u64 {
    debug_assert!(a.is_power_of_two());
    (v + (a - 1)) & !(a - 1)
}

#[inline(always)]
fn is_canonical_low_addr(addr: u64) -> bool {
    (addr & 0xFFFF_8000_0000_0000u64) == 0
}

#[inline(always)]
unsafe fn set_table_phys(parent: *mut PageTable, idx: usize, child: PhysAddr) {
    unsafe {
        (*parent).0[idx] = table_desc_from_phys(child);
    }
}

#[inline(always)]
unsafe fn set_table_kva(parent: *mut PageTable, idx: usize, child: *const PageTable) {
    unsafe {
        let child_phys = kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(child));
        set_table_phys(parent, idx, child_phys);
    }
}

unsafe fn set_block(
    table: *mut PageTable,
    idx: usize,
    phys: u64,
    attr: u64,
    share: u64,
    executable: bool,
) {
    unsafe {
        let mut desc = (phys & 0x0000_FFFF_FFFF_F000) | (attr << 2) | share | AF | BLOCK;
        if !executable {
            desc |= UXN_PXN;
        }
        (*table).0[idx] = desc;
    }
}

fn linked_kernel_exec_extent() -> kernel_alias_core::KernelExecExtent {
    unsafe extern "C" {
        static __kernel_exec_start: u8;
        static __kernel_exec_end: u8;
    }
    kernel_alias_core::KernelExecExtent::checked(
        addr_of!(__kernel_exec_start) as u64,
        addr_of!(__kernel_exec_end) as u64,
    )
    .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
}

/// Newer Kernel code and its constants get their access for good: read-only,
/// and executable for the code. Only the permission bits of live entries
/// change, so no break is needed before the make.
///
/// # Safety
/// Whole blocks of the live code region that nothing writes to again, with
/// the code already published to the instruction side.
#[cfg(feature = "aarch64-live-kernel")]
pub(super) unsafe fn settle_live_code(
    code: core::ops::Range<u64>,
    constants: core::ops::Range<u64>,
) {
    for (blocks, executable) in [(code, true), (constants, false)] {
        for block in blocks.step_by(BLOCK_2M as usize) {
            let descriptor = kernel_alias_core::settled_descriptor(block, executable)
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            let index = ((block - QEMU_AARCH64_DRAM_BASE) / BLOCK_2M) as usize;
            unsafe {
                ptr::write_volatile(
                    addr_of_mut!(L2_KERNEL_DRAM_IDENTITY)
                        .cast::<u64>()
                        .add(index),
                    descriptor,
                );
            }
        }
    }
    unsafe { tlb_flush_all() };
}

unsafe fn install_qemu_aarch64_low_dram_identity_blocks(
    table: *mut PageTable,
    identity: *mut PageTable,
    extent: kernel_alias_core::KernelExecExtent,
) {
    unsafe {
        // Only the actual linked text + whole vector section can execute at
        // EL1. This permanent table is shared by every process's low identity.
        for index in 0..512 {
            (*identity).0[index] = extent
                .low_descriptor(index)
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        }
        set_table_kva(table, 1, identity);
        // Kernel data, BSS and stacks may extend into the second GiB, but must
        // never become executable through the low identity map.
        set_block(
            table,
            2,
            QEMU_AARCH64_DRAM_1GIB_END,
            ATTR_NORMAL_WB,
            SH_INNER,
            false,
        );
    }
}

unsafe fn install_el1_stack_guard_tables(
    low: *mut PageTable,
    high: *mut PageTable,
    tables: *mut PageTable,
    layout: super::el1_stack_core::Layout,
) {
    unsafe {
        let mut physical = layout.start();
        while physical < layout.end() {
            let slot = layout
                .slot_for_block(physical)
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            let table = tables.add(slot);
            for page in 0..512 {
                (*table).0[page] = layout
                    .page_descriptor(slot, page)
                    .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
            }
            let index = ((physical - QEMU_AARCH64_DRAM_BASE) >> 21) as usize;
            set_table_kva(low, index, table);
            set_table_kva(high, index, table);
            physical += BLOCK_2M;
        }
    }
}

/// Observation produced only from actual Kernel aliases under an exact
/// two-root MappingLease and the real Proc address pin. It grants no DMA/BME.
#[allow(
    dead_code,
    reason = "owned Frame probe fence admission is being connected"
)]
pub(crate) struct KernelAliasNxObservationV1 {
    root: u64,
    root_generation: u64,
    physical_start: u64,
    byte_len: u64,
}

#[allow(
    dead_code,
    reason = "owned Frame probe fence admission is being connected"
)]
pub(crate) fn observe_kernel_ram_aliases_nx_in_pair(
    pinned: &crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
    mutation: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    physical_start: u64,
    byte_len: u64,
) -> Result<KernelAliasNxObservationV1, MappingLeaseKernelError> {
    let context = pinned.context();
    let roots = mutation.roots_exact();
    if !pinned.revalidate()
        || !context.allocation_seal_is_current()
        || !mutation.revalidate_exact(roots)
        || !roots.contains(&context.root_phys())
        || !linked_kernel_exec_extent().accepts_frame_span(
            physical_start,
            byte_len,
            super::entry::physical_alloc_end(),
        )
        || super::entry::el1_stack_layout().overlaps(physical_start, byte_len)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let expected_identity =
        kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(addr_of!(L2_KERNEL_DRAM_IDENTITY)))
            .as_u64();
    let expected_high =
        kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(addr_of!(L1_HIGH))).as_u64();
    let expected_boot_low =
        kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(addr_of!(L1_LOW))).as_u64();
    let expected_kernel_root =
        kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(addr_of!(L0_TABLE))).as_u64();
    let ttbr1: u64;
    unsafe {
        asm!("mrs {root}, ttbr1_el1", root = out(reg) ttbr1, options(nomem, nostack, preserves_flags));
    }
    if ttbr_base(ttbr1) != expected_kernel_root {
        return Err(MappingLeaseKernelError::Busy);
    }
    let read = |table: *const PageTable, index: usize| unsafe {
        ptr::read_volatile(addr_of!((*table).0[index]))
    };
    let root = table_const_ptr_from_phys(PhysAddr::new(context.root_phys()));
    let low_descriptor = read(root, 0);
    if table_phys_from_desc(low_descriptor).map(|p| p.as_u64()) != Some(context.l1_low_phys()) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let low = table_const_ptr_from_phys(PhysAddr::new(context.l1_low_phys()));
    let expected_upper =
        QEMU_AARCH64_DRAM_1GIB_END | (ATTR_NORMAL_WB << 2) | SH_INNER | AF | BLOCK | UXN_PXN;
    if read(low, 1) != table_desc_from_phys(PhysAddr::new(expected_identity))
        || read(addr_of!(L0_TABLE), 0) != table_desc_from_phys(PhysAddr::new(expected_boot_low))
        || read(addr_of!(L1_LOW), 1) != table_desc_from_phys(PhysAddr::new(expected_identity))
        || read(addr_of!(L1_LOW), 2) != expected_upper
        || read(low, 2) != expected_upper
        || read(addr_of!(L0_TABLE), KERNEL_VIRT_ROOT_INDEX)
            != table_desc_from_phys(PhysAddr::new(expected_high))
        || read(addr_of!(L1_HIGH), 1)
            != table_desc_from_phys(kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(
                addr_of!(L2_HIGH1),
            )))
        || read(addr_of!(L1_HIGH), 2)
            != table_desc_from_phys(kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(
                addr_of!(L2_HIGH2),
            )))
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    let end = physical_start
        .checked_add(byte_len)
        .ok_or(MappingLeaseKernelError::Invalid)?;
    let mut block = physical_start & !(BLOCK_2M - 1);
    while block < end {
        let expected_2m = block_2m_desc(block, ATTR_NORMAL_WB, SH_INNER, false, false);
        let (high, window_base) = high_dram_table(block).ok_or(MappingLeaseKernelError::Invalid)?;
        let window = (window_base >> 30) as usize;
        if read(addr_of!(L1_HIGH), window)
            != table_desc_from_phys(kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(high)))
        {
            return Err(MappingLeaseKernelError::Busy);
        }
        let index = ((block & (0x4000_0000 - 1)) >> 21) as usize;
        if read(high, index) != expected_2m {
            return Err(MappingLeaseKernelError::Busy);
        }
        if block < QEMU_AARCH64_DRAM_1GIB_END {
            if read(addr_of!(L2_KERNEL_DRAM_IDENTITY), index)
                != linked_kernel_exec_extent()
                    .low_descriptor(index)
                    .ok_or(MappingLeaseKernelError::Invalid)?
                || read(addr_of!(L2_KERNEL_DRAM_IDENTITY), index) & UXN_PXN != UXN_PXN
            {
                return Err(MappingLeaseKernelError::Busy);
            }
        } else {
            let descriptor = window_base | (ATTR_NORMAL_WB << 2) | SH_INNER | AF | BLOCK | UXN_PXN;
            if read(low, window) != descriptor || read(addr_of!(L1_LOW), window) != descriptor {
                return Err(MappingLeaseKernelError::Busy);
            }
        }
        block = block
            .checked_add(BLOCK_2M)
            .ok_or(MappingLeaseKernelError::Invalid)?;
    }
    if !pinned.revalidate()
        || !mutation.revalidate_exact(roots)
        || !context.allocation_seal_is_current()
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(KernelAliasNxObservationV1 {
        root: context.root_phys(),
        root_generation: context.root_allocation_generation(),
        physical_start,
        byte_len,
    })
}

unsafe fn set_block_2m(
    table: *mut PageTable,
    idx: usize,
    phys: u64,
    attr: u64,
    share: u64,
    executable: bool,
    user: bool,
) {
    unsafe {
        (*table).0[idx] = block_2m_desc(phys, attr, share, executable, user);
    }
}

#[inline(always)]
fn block_2m_desc(phys: u64, attr: u64, share: u64, executable: bool, user: bool) -> u64 {
    let mut desc = (phys & !0x1F_FFFFu64) | (attr << 2) | share | AF | BLOCK;
    if user {
        desc |= AP_USER_RW;
        // ユーザ領域は kernel が実行しない前提（誤実行を防ぐ）
        desc |= PXN;
    }
    if !executable {
        desc |= UXN_PXN;
    }
    desc
}

fn high_dram_table(physical: u64) -> Option<(*mut PageTable, u64)> {
    if !(QEMU_AARCH64_DRAM_BASE..virt_ram::MAX_END).contains(&physical) {
        return None;
    }
    Some(if physical < QEMU_AARCH64_DRAM_1GIB_END {
        (addr_of_mut!(L2_HIGH1), QEMU_AARCH64_DRAM_BASE)
    } else if physical < QEMU_AARCH64_DRAM_2GIB_END {
        (addr_of_mut!(L2_HIGH2), QEMU_AARCH64_DRAM_1GIB_END)
    } else {
        let index = ((physical - virt_ram::EXTRA_START) / virt_ram::GIB) as usize;
        (
            addr_of_mut!(L2_EXTRA_DRAM)
                .cast::<PageTable>()
                .wrapping_add(index),
            virt_ram::EXTRA_START + index as u64 * virt_ram::GIB,
        )
    })
}

/// Install supervisor-only data aliases before creating the first user address space.
/// The caller has validated the boot firmware's extra contiguous RAM in QEMU virt.
pub(super) unsafe fn install_extra_dram(range: virt_ram::ExtraRamRange) {
    unsafe {
        for window in range.windows() {
            let base = window as u64 * virt_ram::GIB;
            let (upper, _) =
                high_dram_table(base).expect("firmware RAM window in Kernel alias range");
            for index in 0..512 {
                set_block_2m(
                    upper,
                    index,
                    base + index as u64 * BLOCK_2M,
                    ATTR_NORMAL_WB,
                    SH_INNER,
                    false,
                    false,
                );
            }
            set_table_kva(addr_of_mut!(L1_HIGH), window, upper);
            set_block(
                addr_of_mut!(L1_LOW),
                window,
                base,
                ATTR_NORMAL_WB,
                SH_INNER,
                false,
            );
            (*addr_of_mut!(PARKED_TTBR0_L1)).0[window] = (*addr_of!(L1_LOW)).0[window];
        }
        tlb_flush_all();
    }
}

pub(super) unsafe fn build_tables() {
    unsafe {
        let l0_ptr = addr_of_mut!(L0_TABLE);
        let parked_ttbr0_ptr = addr_of_mut!(PARKED_TTBR0_TABLE);
        let l1_low_ptr = addr_of_mut!(L1_LOW);
        let l1_high_ptr = addr_of_mut!(L1_HIGH);
        let l2_low0_ptr = addr_of_mut!(L2_LOW0);
        let l2_kernel_identity_ptr = addr_of_mut!(L2_KERNEL_DRAM_IDENTITY);
        let l2_high1_ptr = addr_of_mut!(L2_HIGH1);
        let l2_high2_ptr = addr_of_mut!(L2_HIGH2);
        let l1_boot_ptr = addr_of_mut!(L1_BOOTINFO);
        let l2_boot0_ptr = addr_of_mut!(L2_BOOTINFO0);
        let l2_userhi12_ptr = addr_of_mut!(L2_USERHI12);
        let l2_userhi13_ptr = addr_of_mut!(L2_USERHI13);
        let private_tables = addr_of_mut!(L2_PRIVATE).cast::<PageTable>();

        ptr::write_bytes(l0_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::write_bytes(
            parked_ttbr0_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(l1_low_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::write_bytes(l1_high_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::write_bytes(l2_low0_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::write_bytes(
            l2_kernel_identity_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l2_high1_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l2_high2_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(l1_boot_ptr as *mut u8, 0, core::mem::size_of::<PageTable>());
        ptr::write_bytes(
            l2_boot0_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l2_userhi12_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            l2_userhi13_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        ptr::write_bytes(
            private_tables,
            0,
            abi::aarch64_private_memory::PRIVATE_SLOTS,
        );

        // Root tables for lower half and kernel high half
        set_table_kva(l0_ptr, 0, l1_low_ptr);
        set_table_kva(l0_ptr, KERNEL_VIRT_ROOT_INDEX, l1_high_ptr);
        // BootInfo fixed UVA slot (canonical-low): map only when kernel fills it.
        set_table_kva(l0_ptr, ((BOOTINFO_UVA >> 39) & 0x1ff) as usize, l1_boot_ptr);
        set_table_kva(
            l1_boot_ptr,
            ((BOOTINFO_UVA >> 30) & 0x1ff) as usize,
            l2_boot0_ptr,
        );

        // 0x0000_0000 - 0x3fff_ffff : 2MiB 粒度で device/user を混在させるため L2 テーブルへ
        set_table_kva(l1_low_ptr, 0, l2_low0_ptr);
        // 0x0000_0003_0000_0000.. (12-13GiB) : libOS の map_caps 用ユーザ領域
        set_table_kva(l1_low_ptr, 12, l2_userhi12_ptr);
        set_table_kva(l1_low_ptr, 13, l2_userhi13_ptr);
        for index in 0..abi::aarch64_private_memory::PRIVATE_SLOTS {
            set_table_kva(
                l1_low_ptr,
                abi::aarch64_private_memory::FIRST_PRIVATE_SLOT + index,
                private_tables.add(index),
            );
        }
        // 必須 MMIO 領域だけ device として張る（QEMU virt: GIC + PL011）
        set_block_2m(
            l2_low0_ptr,
            (0x0800_0000usize >> 21) & 0x1ff,
            0x0800_0000,
            ATTR_DEVICE,
            SH_NONE,
            false,
            false,
        );
        set_block_2m(
            l2_low0_ptr,
            (0x0900_0000usize >> 21) & 0x1ff,
            0x0900_0000,
            ATTR_DEVICE,
            SH_NONE,
            false,
            false,
        );
        // 0x4000_0000 - 0xbfff_ffff : DRAM (QEMU virt, 2 GiB)
        install_qemu_aarch64_low_dram_identity_blocks(
            l1_low_ptr,
            l2_kernel_identity_ptr,
            linked_kernel_exec_extent(),
        );
        // The parked root shares only the Kernel identity entries (the first
        // and second DRAM GiB); device, BootInfo and user regions stay absent.
        let parked_l1_ptr = addr_of_mut!(PARKED_TTBR0_L1);
        ptr::write_bytes(
            parked_l1_ptr as *mut u8,
            0,
            core::mem::size_of::<PageTable>(),
        );
        (*parked_l1_ptr).0[1] = (*l1_low_ptr).0[1];
        (*parked_l1_ptr).0[2] = (*l1_low_ptr).0[2];
        set_table_kva(parked_ttbr0_ptr, 0, parked_l1_ptr);

        // High-half aliases
        set_block(l1_high_ptr, 0, 0x0000_0000, ATTR_DEVICE, SH_NONE, false);
        set_table_kva(l1_high_ptr, 1, l2_high1_ptr);
        set_table_kva(l1_high_ptr, 2, l2_high2_ptr);
        for idx in 0..512usize {
            let phys = 0x4000_0000u64 + (idx as u64) * 0x20_0000u64;
            set_block_2m(
                l2_high1_ptr,
                idx,
                phys,
                ATTR_NORMAL_WB,
                SH_INNER,
                false,
                false,
            );
        }
        for idx in 0..512usize {
            let phys = 0x8000_0000u64 + (idx as u64) * 0x20_0000u64;
            set_block_2m(
                l2_high2_ptr,
                idx,
                phys,
                ATTR_NORMAL_WB,
                SH_INNER,
                false,
                false,
            );
        }
        install_el1_stack_guard_tables(
            l2_kernel_identity_ptr,
            l2_high1_ptr,
            addr_of_mut!(EL1_STACK_L3).cast::<PageTable>(),
            super::entry::el1_stack_layout(),
        );
        // QEMU virt PCIe ECAM window (info mtree: 0x0040_1000_0000..0x0040_1fff_ffff)
        set_block(
            l1_high_ptr,
            0x100,
            0x0040_0000_0000,
            ATTR_DEVICE,
            SH_NONE,
            false,
        );
    }
}

/// Map a low-user block through an explicit address-space context.
///
pub(crate) unsafe fn map_user_block_2m_guarded_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    phys: u64,
    executable: bool,
    mutation: &dyn MappingMutationAuthority,
) -> Result<u64, MappingLeaseKernelError> {
    if (va & (BLOCK_2M - 1)) != 0 || (phys & (BLOCK_2M - 1)) != 0 || va >= 0x4000_0000 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let previous = unsafe { read_low_user_block_desc_in_context(context, va, mutation)? };
    let replacement = low_user_block_desc_2m(phys, executable)?;
    match unsafe {
        replace_low_user_block_desc_2m_exact_guarded_in_context(
            context,
            va,
            previous,
            replacement,
            mutation,
        )
    } {
        Ok(receipt)
            if receipt.previous_descriptor() == previous
                && receipt.replacement_descriptor() == replacement
                && receipt.has_completed_inner_shareable_shootdown() =>
        {
            Ok(previous)
        }
        Err(ExactDescriptorMutationErrorV1::MutationZero(error)) => Err(error),
        _ => paging_post_effect_ack_fail_stop(),
    }
}

/// Map a 2MiB device block in the low VA range (0..1GiB).
///
/// # Safety
///
/// The permanent bootstrap low L2 table must be initialized and safe to
/// modify. The caller must ensure the aligned device block is the intended
/// MMIO range and that the target slot is not concurrently used for a
/// different memory type. Per-Proc L2 state never participates in this kernel
/// device mapping.
pub unsafe fn map_device_block_2m(phys: u64) -> bool {
    unsafe {
        const BLOCK_2M: u64 = 0x20_0000;
        let base = align_down_u64(phys, BLOCK_2M);
        if base >= 0x4000_0000 {
            return false;
        }
        let idx = ((base >> 21) & 0x1ff) as usize;
        let l2 = addr_of_mut!(L2_LOW0);
        set_block_2m(l2, idx, base, ATTR_DEVICE, SH_NONE, false, false);
        tlb_flush_all();
        true
    }
}

/// Map a 2MiB kernel block as normal non-cacheable (for DMA buffers).
///
/// # Safety
///
/// The high-half kernel tables must be initialized and the selected DRAM block
/// must be safe to expose with non-cacheable attributes. The caller must ensure
/// any existing cacheable aliases and DMA users are synchronized before changing
/// the descriptor.
pub unsafe fn map_kernel_block_2m_nc(phys: u64) -> bool {
    unsafe {
        const BLOCK_2M: u64 = 0x20_0000;
        let base = align_down_u64(phys, BLOCK_2M);
        if !(QEMU_AARCH64_DRAM_BASE..super::entry::physical_alloc_end()).contains(&base) {
            return false;
        }
        if super::entry::el1_stack_layout().overlaps(base, BLOCK_2M) {
            return false;
        }
        let Some(span) = crate::memory::physical_access_core::Span::checked(base, BLOCK_2M) else {
            return false;
        };
        let Ok(_physical_guard) =
            crate::memory::physical_access::KernelAliasCacheMutationGuard::prepare(span)
        else {
            return false;
        };
        let Some((l2, table_base)) = high_dram_table(base) else {
            return false;
        };
        let idx = ((base - table_base) >> 21) as usize;
        set_block_2m(l2, idx, base, ATTR_NORMAL_NC, SH_INNER, false, false);
        tlb_flush_all();
        true
    }
}

pub(crate) fn set_xchan_v1_range(base_pfn: u32, end_pfn: u32) {
    XCHAN_V1_BASE_PFN.store(base_pfn as u64, Ordering::Release);
    XCHAN_V1_END_PFN.store(end_pfn as u64, Ordering::Release);
}

#[inline(always)]
pub(crate) fn is_xchan_v1_pfn(pfn: u32) -> bool {
    let end = XCHAN_V1_END_PFN.load(Ordering::Acquire) as u32;
    if end == 0 {
        return false;
    }
    let base = XCHAN_V1_BASE_PFN.load(Ordering::Acquire) as u32;
    pfn >= base && pfn < end
}

#[inline(always)]
fn canonical_userhi12_uva(va: u64) -> Option<u64> {
    let mmu_config = active_user_mmu_config_identity_v1()?;
    let va = canonicalize_user_virtual_start_v1(va, mmu_config)?;
    // 0x0000_0003_0000_0000.. (L0=0, L1=12-13)
    UserPageRegionV1::for_canonical_address(va)
        .filter(|region| matches!(region, UserPageRegionV1::High12 | UserPageRegionV1::High13))
        .map(|_| va)
}

#[inline(always)]
pub(crate) fn is_userhi12_uva(va: u64) -> bool {
    canonical_userhi12_uva(va).is_some()
}

#[inline(always)]
fn canonical_user_leaf_uva(va: u64) -> Option<u64> {
    let mmu_config = active_user_mmu_config_identity_v1()?;
    let va = canonicalize_user_virtual_start_v1(va, mmu_config)?;
    UserPageRegionV1::for_canonical_address(va).map(|_| va)
}

/// Image and shared projection windows. The separate private mmap slot is
/// available only to the owned memory and fork paths.
pub(crate) fn is_user_leaf_uva(va: u64) -> bool {
    canonical_user_leaf_uva(va).is_some_and(|address| {
        matches!(
            UserPageRegionV1::for_canonical_address(address),
            Some(UserPageRegionV1::Low | UserPageRegionV1::High12 | UserPageRegionV1::High13)
        )
    })
}

pub(crate) fn is_private_mmap_uva(va: u64) -> bool {
    canonical_user_leaf_uva(va).is_some_and(|address| {
        UserPageRegionV1::for_canonical_address(address) != Some(UserPageRegionV1::Low)
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A fork range uses the same address for its hardware, receipt and exclusion
/// checks. Tagged aliases retain the scalar path's two separate address checks.
pub(crate) fn is_canonical_private_mmap_uva(va: u64) -> bool {
    canonical_user_leaf_uva(va) == Some(va)
        && UserPageRegionV1::for_canonical_address(va) != Some(UserPageRegionV1::Low)
}

#[inline(always)]
#[cfg(test)]
unsafe fn alloc_l3_userhi12(owner_root: u64, owner_root_generation: u64) -> Option<*mut PageTable> {
    if owner_root == 0 || owner_root_generation == 0 {
        return None;
    }
    unsafe {
        let mut state = USERHI12_L3_STATE.lock();
        if !userhi_l3_free_list_is_valid(&state) {
            return None;
        }
        let (idx, recycled) = if let Some(idx) = state.free.last().copied() {
            (idx, true)
        } else {
            if state.next >= USERHI12_L3_POOL_SIZE {
                return None;
            }
            let idx = state.next;
            (idx, false)
        };
        if state.owner_roots[idx] != 0 || state.owner_root_generations[idx] != 0 {
            return None;
        }
        let issue_generation =
            crate::memory::allocator_provenance_core::next_fixed_slot_generation(
                state.issue_generations[idx],
            )
            .ok()?;
        if recycled {
            let popped = state.free.pop();
            debug_assert_eq!(popped, Some(idx));
        } else {
            state.next += 1;
        }
        state.owner_roots[idx] = owner_root;
        state.owner_root_generations[idx] = owner_root_generation;
        state.issue_generations[idx] = issue_generation;
        let pt = addr_of_mut!(L3_USERHI12_POOL).cast::<PageTable>().add(idx);
        ptr::write_bytes(pt as *mut u8, 0, core::mem::size_of::<PageTable>());
        Some(pt)
    }
}

#[inline(always)]
#[cfg(test)]
unsafe fn ensure_l3_for_userhi12_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    l2_idx: usize,
) -> Result<*mut PageTable, MappingLeaseKernelError> {
    unsafe {
        if !context.allocation_seal_is_current() {
            return Err(MappingLeaseKernelError::Busy);
        }
        let l2 = context
            .user_leaf_l2_ptr_for(va)
            .ok_or(MappingLeaseKernelError::Invalid)?;
        let cur = (*l2).0[l2_idx];
        if let Some(addr) = userhi_l3_table_phys_for_context(context, cur) {
            return Ok(table_ptr_from_phys(addr));
        }
        if cur != 0 {
            return Err(MappingLeaseKernelError::Busy);
        }
        let child = alloc_l3_userhi12(context.root_phys(), context.root_allocation_generation())
            .ok_or(MappingLeaseKernelError::NoMemory)?;
        set_table_kva(l2, l2_idx, child);
        Ok(child)
    }
}

/// A fixed L3 pool slot reserved for one exact address space but not yet
/// published into its L2 table.  The slot generation is deliberately burned
/// on abort, while the slot itself and every byte of the table are returned to
/// the free inventory.  This makes preparation address-space mutation-zero.
#[must_use = "prepared L3 custody must be published or exactly aborted"]
pub(crate) struct PreparedUserL3TableV1 {
    l2_region_base: u64,
    pool_index: usize,
    table_phys: u64,
    owner_root: u64,
    owner_root_generation: u64,
    issue_generation: u64,
    terminal: bool,
}

impl PreparedUserL3TableV1 {
    pub(crate) const fn l2_region_base(&self) -> u64 {
        self.l2_region_base
    }

    fn return_slot_infallible(&mut self) {
        if self.terminal {
            return;
        }
        let mut state = USERHI12_L3_STATE.lock();
        if !userhi_l3_free_list_is_valid(&state)
            || self.pool_index >= state.next
            || state.free.contains(&self.pool_index)
            || state.owner_roots[self.pool_index] != self.owner_root
            || state.owner_root_generations[self.pool_index] != self.owner_root_generation
            || state.issue_generations[self.pool_index] != self.issue_generation
        {
            paging_post_effect_ack_fail_stop();
        }
        let table = table_ptr_from_phys(PhysAddr::new(self.table_phys));
        if userhi_l3_nonzero_leaf_count(unsafe { &*table }) != 0 {
            paging_post_effect_ack_fail_stop();
        }
        unsafe {
            ptr::write_bytes(table.cast::<u8>(), 0, core::mem::size_of::<PageTable>());
        }
        state.owner_roots[self.pool_index] = 0;
        state.owner_root_generations[self.pool_index] = 0;
        if state.free.push(self.pool_index).is_err() {
            paging_post_effect_ack_fail_stop();
        }
        self.terminal = true;
    }

    /// Publish the exact empty L3 table with an atomic `0 -> table`
    /// transition.  CAS failure is mutation-zero and returns the preparation
    /// owner unchanged so Drop can abort its allocator reservation.
    pub(crate) unsafe fn publish(
        mut self,
        context: &AddressSpaceMutationContext,
        mutation: &dyn MappingMutationAuthority,
    ) -> Result<PublishedUserL3TableV1, (MappingLeaseKernelError, Self)> {
        let va = self.l2_region_base;
        if context.root_phys() != self.owner_root
            || context.root_allocation_generation() != self.owner_root_generation
            || !context.allocation_seal_is_current()
            || !context.permits_virtual_mutation(mutation, va, 4096)
        {
            return Err((MappingLeaseKernelError::Busy, self));
        }
        let Some(l2) = context.user_leaf_l2_ptr_for(va) else {
            return Err((MappingLeaseKernelError::Invalid, self));
        };
        let l2_index = ((va >> 21) & 0x1ff) as usize;
        let descriptor = unsafe { &*core::ptr::addr_of!((*l2).0[l2_index]).cast::<AtomicU64>() };
        let published_descriptor = table_desc_from_phys(PhysAddr::new(self.table_phys));
        if descriptor
            .compare_exchange(0, published_descriptor, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err((MappingLeaseKernelError::Busy, self));
        }
        let published = PublishedUserL3TableV1 {
            l2_region_base: self.l2_region_base,
            pool_index: self.pool_index,
            table_phys: self.table_phys,
            owner_root: self.owner_root,
            owner_root_generation: self.owner_root_generation,
            issue_generation: self.issue_generation,
            published_descriptor,
            terminal: false,
        };
        self.terminal = true;
        Ok(published)
    }
}

impl Drop for PreparedUserL3TableV1 {
    fn drop(&mut self) {
        self.return_slot_infallible();
    }
}

/// Published upper-table descriptor custody retained by an address-space
/// transaction until its leaf journal commits.  Dropping an unresolved owner
/// would lose the only exact rollback edge, so it quarantines and fail-stops.
#[must_use = "published L3 custody must be committed or exactly rolled back"]
pub(crate) struct PublishedUserL3TableV1 {
    l2_region_base: u64,
    pool_index: usize,
    table_phys: u64,
    owner_root: u64,
    owner_root_generation: u64,
    issue_generation: u64,
    published_descriptor: u64,
    terminal: bool,
}

impl PublishedUserL3TableV1 {
    #[cfg(test)]
    pub(crate) const fn l2_region_base(&self) -> u64 {
        self.l2_region_base
    }

    pub(crate) fn resident_exact(&self, context: &AddressSpaceMutationContext) -> bool {
        if self.terminal
            || context.root_phys() != self.owner_root
            || context.root_allocation_generation() != self.owner_root_generation
            || !context.allocation_seal_is_current()
        {
            return false;
        }
        let Some(l2) = context.user_leaf_l2_ptr_for(self.l2_region_base) else {
            return false;
        };
        let l2_index = ((self.l2_region_base >> 21) & 0x1ff) as usize;
        let descriptor = unsafe { &*core::ptr::addr_of!((*l2).0[l2_index]).cast::<AtomicU64>() };
        if descriptor.load(Ordering::Acquire) != self.published_descriptor {
            return false;
        }
        let state = USERHI12_L3_STATE.lock();
        userhi_l3_free_list_is_valid(&state)
            && self.pool_index < state.next
            && !state.free.contains(&self.pool_index)
            && state.owner_roots[self.pool_index] == self.owner_root
            && state.owner_root_generations[self.pool_index] == self.owner_root_generation
            && state.issue_generations[self.pool_index] == self.issue_generation
    }

    /// Leave the table installed as part of the committed address space.
    pub(crate) fn commit(mut self) {
        self.terminal = true;
    }

    /// Remove the exact empty table, perform the required shootdown, and only
    /// then return its pool slot.  Any drift is an unknown page-table outcome.
    pub(crate) unsafe fn rollback_or_fail_stop(
        mut self,
        context: &AddressSpaceMutationContext,
        mutation: &dyn MappingMutationAuthority,
    ) -> InnerShareableTlbShootdownReceiptV1 {
        let va = self.l2_region_base;
        if context.root_phys() != self.owner_root
            || context.root_allocation_generation() != self.owner_root_generation
            || !context.allocation_seal_is_current()
            || !context.permits_virtual_mutation(mutation, va, 4096)
        {
            paging_post_effect_ack_fail_stop();
        }
        let table = table_ptr_from_phys(PhysAddr::new(self.table_phys));
        if userhi_l3_nonzero_leaf_count(unsafe { &*table }) != 0 {
            paging_post_effect_ack_fail_stop();
        }
        let l2 = context
            .user_leaf_l2_ptr_for(va)
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let l2_index = ((va >> 21) & 0x1ff) as usize;
        let descriptor = unsafe { &*core::ptr::addr_of!((*l2).0[l2_index]).cast::<AtomicU64>() };
        if descriptor
            .compare_exchange(
                self.published_descriptor,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            paging_post_effect_ack_fail_stop();
        }
        let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if !completion.is_complete() {
            paging_post_effect_ack_fail_stop();
        }

        let mut state = USERHI12_L3_STATE.lock();
        if !userhi_l3_free_list_is_valid(&state)
            || self.pool_index >= state.next
            || state.free.contains(&self.pool_index)
            || state.owner_roots[self.pool_index] != self.owner_root
            || state.owner_root_generations[self.pool_index] != self.owner_root_generation
            || state.issue_generations[self.pool_index] != self.issue_generation
        {
            paging_post_effect_ack_fail_stop();
        }
        unsafe {
            ptr::write_bytes(table.cast::<u8>(), 0, core::mem::size_of::<PageTable>());
        }
        state.owner_roots[self.pool_index] = 0;
        state.owner_root_generations[self.pool_index] = 0;
        if state.free.push(self.pool_index).is_err() {
            paging_post_effect_ack_fail_stop();
        }
        self.terminal = true;
        completion
    }
}

impl Drop for PublishedUserL3TableV1 {
    fn drop(&mut self) {
        if !self.terminal {
            paging_post_effect_ack_fail_stop();
        }
    }
}

/// The failed precondition is retained by the fatal fault observer before a
/// syscall-facing caller chooses its errno. All failures precede publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UserL3PreparationError {
    Address,
    RootSeal,
    MutationRange,
    UpperTable,
    ForeignDescriptor,
    RootIdentity,
    PoolPartition,
    PoolExhausted,
    SlotOwner,
    SlotGeneration,
}

impl From<UserL3PreparationError> for MappingLeaseKernelError {
    fn from(error: UserL3PreparationError) -> Self {
        match error {
            UserL3PreparationError::PoolExhausted => Self::NoMemory,
            UserL3PreparationError::UpperTable | UserL3PreparationError::RootIdentity => {
                Self::Invalid
            }
            _ => Self::Busy,
        }
    }
}

/// Reserve an L3 pool slot without publishing an upper-table descriptor.
/// Existing exact L3 tables return `None`.  All pool mutations are held by the
/// returned move-only custody and are exactly aborted by Drop.
pub(crate) unsafe fn prepare_user_l3_table_for_leaf(
    context: &AddressSpaceMutationContext,
    va: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<PreparedUserL3TableV1>, UserL3PreparationError> {
    let Some(va) = canonical_user_leaf_uva(va) else {
        return Err(UserL3PreparationError::Address);
    };
    if (va & 0xfff) != 0 {
        return Err(UserL3PreparationError::Address);
    }
    if !context.allocation_seal_is_current() {
        return Err(UserL3PreparationError::RootSeal);
    }
    if !context.permits_virtual_mutation(mutation, va, 4096) {
        return Err(UserL3PreparationError::MutationRange);
    }
    let l2 = context
        .user_leaf_l2_ptr_for(va)
        .ok_or(UserL3PreparationError::UpperTable)?;
    let l2_index = ((va >> 21) & 0x1ff) as usize;
    let current = unsafe { (*l2).0[l2_index] };
    if userhi_l3_table_phys_for_context(context, current).is_some() {
        return Ok(None);
    }
    if current != 0 {
        return Err(UserL3PreparationError::ForeignDescriptor);
    }

    let owner_root = context.root_phys();
    let owner_root_generation = context.root_allocation_generation();
    if owner_root == 0 || owner_root_generation == 0 {
        return Err(UserL3PreparationError::RootIdentity);
    }
    let mut state = USERHI12_L3_STATE.lock();
    if !userhi_l3_free_list_is_valid(&state) {
        return Err(UserL3PreparationError::PoolPartition);
    }
    let (pool_index, recycled) = if let Some(index) = state.free.last().copied() {
        (index, true)
    } else {
        if state.next >= USERHI12_L3_POOL_SIZE {
            return Err(UserL3PreparationError::PoolExhausted);
        }
        (state.next, false)
    };
    if state.owner_roots[pool_index] != 0 || state.owner_root_generations[pool_index] != 0 {
        return Err(UserL3PreparationError::SlotOwner);
    }
    let issue_generation = crate::memory::allocator_provenance_core::next_fixed_slot_generation(
        state.issue_generations[pool_index],
    )
    .map_err(|_| UserL3PreparationError::SlotGeneration)?;
    if recycled {
        if state.free.pop() != Some(pool_index) {
            paging_post_effect_ack_fail_stop();
        }
    } else {
        state.next += 1;
    }
    state.owner_roots[pool_index] = owner_root;
    state.owner_root_generations[pool_index] = owner_root_generation;
    state.issue_generations[pool_index] = issue_generation;
    drop(state);
    if !recycled && pool_index != 0 && pool_index.is_multiple_of(USER_L2_ENTRIES) {
        crate::serial_println!(
            "[PAGING] private L3 pool high_water={} capacity={} root=0x{:x} generation={} va=0x{:x}",
            pool_index + 1,
            USERHI12_L3_POOL_SIZE,
            owner_root,
            owner_root_generation,
            va
        );
    }

    let table = unsafe {
        addr_of_mut!(L3_USERHI12_POOL)
            .cast::<PageTable>()
            .add(pool_index)
    };
    unsafe {
        ptr::write_bytes(table.cast::<u8>(), 0, core::mem::size_of::<PageTable>());
    }
    let table_phys = kernel_virt_to_phys_addr(KernelVirtAddr::from_ptr(table)).as_u64();
    Ok(Some(PreparedUserL3TableV1 {
        l2_region_base: va & !(BLOCK_2M - 1),
        pool_index,
        table_phys,
        owner_root,
        owner_root_generation,
        issue_generation,
        terminal: false,
    }))
}

#[derive(Debug, Eq, PartialEq)]
enum ExactDescriptorShootdownV1 {
    NoChange,
    DemandLeaf {
        va: u64,
        sequence: u64,
    },
    InvalidToValid(InnerShareableTlbShootdownReceiptV1),
    ValidToInvalid(InnerShareableTlbShootdownReceiptV1),
    BreakBeforeMake {
        break_completion: InnerShareableTlbShootdownReceiptV1,
        make_completion: InnerShareableTlbShootdownReceiptV1,
    },
    /// A missing leaf was installed in a root no CPU has had installed. No
    /// translation of it can be cached, so no invalidation belongs to this
    /// one store; the unpublished transaction broadcasts once after its last.
    UnpublishedInstall,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExactUserDescriptorKindV1 {
    Leaf4K,
    Block2M,
}

const CANONICAL_DESCRIPTOR_HIERARCHY_MAX_STEPS_V1: usize = 4;
// Gate V1 compares the complete SSOT register identity, including TTBR1 and
// every expected-zero semantic bit (EPD0/HPD0/TBID0/E0PD0/TCMA0/DS included).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CanonicalUserMmuConfigIdentityV1 {
    tcr_el1: u64,
    physical_address_bits: u8,
    virtual_address_bits: u8,
    granule_shift: u8,
    shareability: u8,
    outer_cacheability: u8,
    inner_cacheability: u8,
    top_byte_ignore: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum CanonicalDescriptorKindV1 {
    Invalid = 0,
    Block2M = 1,
    Table4K = 2,
    Leaf4K = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CanonicalDescriptorHierarchyStepV1 {
    level: u8,
    table_identity: u64,
    slot_index: u16,
    descriptor_kind: CanonicalDescriptorKindV1,
    raw_descriptor: u64,
}

impl CanonicalDescriptorHierarchyStepV1 {
    const EMPTY: Self = Self {
        level: 0,
        table_identity: 0,
        slot_index: 0,
        descriptor_kind: CanonicalDescriptorKindV1::Invalid,
        raw_descriptor: 0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CanonicalDescriptorHierarchyV1 {
    depth: u8,
    steps: [CanonicalDescriptorHierarchyStepV1; CANONICAL_DESCRIPTOR_HIERARCHY_MAX_STEPS_V1],
}

/// AArch64-derived canonical descriptor state. All normalized fields are
/// computed from raw stage-1 bits and the exact guarded writer's descriptor
/// kind; callers cannot supply presence, PA, page size, topology, or user RWX.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CanonicalUserDescriptorStateV1 {
    raw_descriptor: u64,
    present: bool,
    physical_base: u64,
    page_size: u64,
    topology_identity: u64,
    normalized_user_rwx: u8,
    descriptor_kind: CanonicalDescriptorKindV1,
    access_flag: bool,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
    hierarchy: CanonicalDescriptorHierarchyV1,
}

/// Opaque pre-effect plan derived solely from the exact raw descriptors that
/// the architecture writer will compare-exchange. The same plan is embedded
/// in the post-effect receipt, closing intended-versus-applied drift.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExactDescriptorEffectPlanV1 {
    kind: ExactUserDescriptorKindV1,
    requested_virtual_start: u64,
    virtual_start: u64,
    byte_len: u64,
    before: CanonicalUserDescriptorStateV1,
    after: CanonicalUserDescriptorStateV1,
}

fn canonical_user_descriptor_state_v1(
    kind: ExactUserDescriptorKindV1,
    raw_descriptor: u64,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
    hierarchy: CanonicalDescriptorHierarchyV1,
) -> Option<CanonicalUserDescriptorStateV1> {
    let user_access = raw_descriptor & (0b11 << 6);
    let pa_mask = physical_address_mask_v1(mmu_config.physical_address_bits)?;
    let common_attribute_mask =
        0b11 | (0b111 << 2) | (1 << 5) | (0b11 << 6) | (0b11 << 8) | AF | (1 << 11) | PXN | UXN;
    let (page_size, topology_identity, physical_base, present_kind, address_mask) = match kind {
        ExactUserDescriptorKindV1::Leaf4K => {
            if raw_descriptor != 0
                && ((raw_descriptor & 0b11) != PAGE
                    || raw_descriptor & AF == 0
                    || raw_descriptor & PXN == 0
                    || (user_access != AP_USER_RW && user_access != AP_USER_RO)
                    || !canonical_user_descriptor_attribute_tuple_is_supported_v1(
                        kind,
                        raw_descriptor,
                    )
                    || raw_descriptor & !(common_attribute_mask | (TABLE_ADDR_MASK & pa_mask)) != 0
                    || raw_descriptor & TABLE_ADDR_MASK & !pa_mask != 0)
            {
                return None;
            }
            (
                4096,
                0x4136_344c_334c_4546,
                raw_descriptor & TABLE_ADDR_MASK,
                CanonicalDescriptorKindV1::Leaf4K,
                TABLE_ADDR_MASK,
            )
        }
        ExactUserDescriptorKindV1::Block2M => {
            if raw_descriptor != 0
                && ((raw_descriptor & 0b11) != BLOCK
                    || raw_descriptor & AF == 0
                    || raw_descriptor & PXN == 0
                    || (user_access != AP_USER_RW && user_access != AP_USER_RO)
                    || !canonical_user_descriptor_attribute_tuple_is_supported_v1(
                        kind,
                        raw_descriptor,
                    )
                    || raw_descriptor & !(common_attribute_mask | (L2_BLOCK_ADDR_MASK & pa_mask))
                        != 0
                    || raw_descriptor & L2_BLOCK_ADDR_MASK & !pa_mask != 0)
            {
                return None;
            }
            (
                BLOCK_2M,
                0x4136_344c_3242_4c4b,
                raw_descriptor & L2_BLOCK_ADDR_MASK,
                CanonicalDescriptorKindV1::Block2M,
                L2_BLOCK_ADDR_MASK,
            )
        }
    };
    let present = raw_descriptor != 0;
    if present
        && (physical_base == 0
            || physical_base & !pa_mask != 0
            || physical_base & (page_size - 1) != 0
            || raw_descriptor & address_mask != physical_base)
    {
        return None;
    }
    let descriptor_kind = if present {
        present_kind
    } else {
        CanonicalDescriptorKindV1::Invalid
    };
    if !canonical_descriptor_hierarchy_is_exact_v1(
        hierarchy,
        raw_descriptor,
        descriptor_kind,
        mmu_config,
    ) {
        return None;
    }
    let normalized_user_rwx = if !present {
        0
    } else {
        let writable = user_access == AP_USER_RW;
        let executable = raw_descriptor & UXN == 0;
        0b001 | (u8::from(writable) << 1) | (u8::from(executable) << 2)
    };
    Some(CanonicalUserDescriptorStateV1 {
        raw_descriptor,
        present,
        physical_base,
        page_size,
        topology_identity,
        normalized_user_rwx,
        descriptor_kind,
        access_flag: present,
        mmu_config,
        hierarchy,
    })
}

#[inline(always)]
fn canonical_user_descriptor_attribute_tuple_is_supported_v1(
    kind: ExactUserDescriptorKindV1,
    raw_descriptor: u64,
) -> bool {
    let attr_index = (raw_descriptor >> 2) & 0b111;
    let non_secure = raw_descriptor & (1 << 5) != 0;
    let shareability = (raw_descriptor >> 8) & 0b11;
    let not_global = raw_descriptor & (1 << 11) != 0;
    !non_secure
        && !not_global
        && match kind {
            ExactUserDescriptorKindV1::Block2M => attr_index == 0 && shareability == 0b11,
            ExactUserDescriptorKindV1::Leaf4K => {
                matches!((attr_index, shareability), (0, 0b11) | (2, 0b11) | (1, 0))
            }
        }
}

fn physical_address_mask_v1(physical_address_bits: u8) -> Option<u64> {
    if !(32..=52).contains(&physical_address_bits) {
        return None;
    }
    1u64.checked_shl(u32::from(physical_address_bits))
        .map(|limit| limit - 1)
}

fn canonical_user_mmu_config_from_tcr_v1(tcr: u64) -> Option<CanonicalUserMmuConfigIdentityV1> {
    let configured = AARCH64_USER_MMU_CONFIG_V1;
    let t0sz = (tcr & 0x3f) as u8;
    let ips = ((tcr >> 32) & 0b111) as u8;
    let physical_address_bits = match ips {
        0 => 32,
        1 => 36,
        2 => 40,
        3 => 42,
        4 => 44,
        5 => 48,
        6 => 52,
        _ => return None,
    };
    let tg0 = ((tcr >> 14) & 0b11) as u8;
    if tcr != configured.tcr_el1
        || t0sz != 64 - configured.virtual_address_bits
        || tg0 != 0
        || physical_address_bits != configured.physical_address_bits
        || ((tcr >> 12) & 0b11) as u8 != configured.shareability
        || ((tcr >> 10) & 0b11) as u8 != configured.outer_cacheability
        || ((tcr >> 8) & 0b11) as u8 != configured.inner_cacheability
    {
        return None;
    }
    Some(CanonicalUserMmuConfigIdentityV1 {
        tcr_el1: tcr,
        physical_address_bits: configured.physical_address_bits,
        virtual_address_bits: configured.virtual_address_bits,
        granule_shift: configured.granule_shift,
        shareability: configured.shareability,
        outer_cacheability: configured.outer_cacheability,
        inner_cacheability: configured.inner_cacheability,
        top_byte_ignore: configured.top_byte_ignore,
    })
}

fn active_user_mmu_config_identity_v1() -> Option<CanonicalUserMmuConfigIdentityV1> {
    #[cfg(not(test))]
    let tcr = {
        let observed: u64;
        unsafe {
            asm!("mrs {value}, tcr_el1", value = out(reg) observed, options(nostack, preserves_flags));
        }
        observed
    };
    #[cfg(test)]
    let tcr = CONFIGURED_TCR_EL1_V1;
    canonical_user_mmu_config_from_tcr_v1(tcr)
}

fn canonical_table_descriptor_target_v1(
    raw_descriptor: u64,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
) -> Option<u64> {
    let pa_mask = physical_address_mask_v1(mmu_config.physical_address_bits)?;
    let address = raw_descriptor & TABLE_ADDR_MASK;
    (raw_descriptor != 0
        && raw_descriptor & 0b11 == TABLE
        && raw_descriptor & !(TABLE | (TABLE_ADDR_MASK & pa_mask)) == 0
        && address != 0
        && address & !pa_mask == 0)
        .then_some(address)
}

fn canonical_descriptor_hierarchy_is_exact_v1(
    hierarchy: CanonicalDescriptorHierarchyV1,
    final_raw_descriptor: u64,
    final_kind: CanonicalDescriptorKindV1,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
) -> bool {
    let depth = usize::from(hierarchy.depth);
    if !(3..=CANONICAL_DESCRIPTOR_HIERARCHY_MAX_STEPS_V1).contains(&depth) {
        return false;
    }
    let steps = &hierarchy.steps[..depth];
    for (index, step) in steps.iter().enumerate() {
        if usize::from(step.level) != index
            || step.table_identity == 0
            || step.table_identity & ((1 << mmu_config.granule_shift) - 1) != 0
            || step.slot_index >= 512
        {
            return false;
        }
        if index + 1 < depth {
            if step.descriptor_kind != CanonicalDescriptorKindV1::Table4K
                || canonical_table_descriptor_target_v1(step.raw_descriptor, mmu_config)
                    != Some(steps[index + 1].table_identity)
            {
                return false;
            }
        } else if step.descriptor_kind != final_kind || step.raw_descriptor != final_raw_descriptor
        {
            return false;
        }
    }
    hierarchy.steps[depth..]
        .iter()
        .all(|step| *step == CanonicalDescriptorHierarchyStepV1::EMPTY)
}

fn exact_descriptor_effect_plan_v1(
    kind: ExactUserDescriptorKindV1,
    requested_virtual_start: u64,
    virtual_start: u64,
    previous: u64,
    replacement: u64,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
    before_hierarchy: CanonicalDescriptorHierarchyV1,
    after_hierarchy: CanonicalDescriptorHierarchyV1,
) -> Option<ExactDescriptorEffectPlanV1> {
    let byte_len = match kind {
        ExactUserDescriptorKindV1::Leaf4K => 4096,
        ExactUserDescriptorKindV1::Block2M => BLOCK_2M,
    };
    if virtual_start % byte_len != 0
        || canonicalize_user_virtual_start_v1(requested_virtual_start, mmu_config)
            != Some(virtual_start)
    {
        return None;
    }
    Some(ExactDescriptorEffectPlanV1 {
        kind,
        requested_virtual_start,
        virtual_start,
        byte_len,
        before: canonical_user_descriptor_state_v1(kind, previous, mmu_config, before_hierarchy)?,
        after: canonical_user_descriptor_state_v1(kind, replacement, mmu_config, after_hierarchy)?,
    })
}

fn canonicalize_user_virtual_start_v1(
    requested_virtual_start: u64,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
) -> Option<u64> {
    let top_byte = requested_virtual_start & 0xff00_0000_0000_0000;
    if top_byte != 0 && !mmu_config.top_byte_ignore {
        return None;
    }
    let canonical = if mmu_config.top_byte_ignore {
        requested_virtual_start & 0x00ff_ffff_ffff_ffff
    } else {
        requested_virtual_start
    };
    let limit = 1u64.checked_shl(u32::from(mmu_config.virtual_address_bits))?;
    (canonical < limit).then_some(canonical)
}

fn descriptor_kind_for_raw_v1(
    kind: ExactUserDescriptorKindV1,
    raw_descriptor: u64,
) -> CanonicalDescriptorKindV1 {
    if raw_descriptor == 0 {
        CanonicalDescriptorKindV1::Invalid
    } else {
        match kind {
            ExactUserDescriptorKindV1::Leaf4K => CanonicalDescriptorKindV1::Leaf4K,
            ExactUserDescriptorKindV1::Block2M => CanonicalDescriptorKindV1::Block2M,
        }
    }
}

fn canonical_descriptor_hierarchies_for_context_v1(
    context: &AddressSpaceMutationContext,
    kind: ExactUserDescriptorKindV1,
    virtual_start: u64,
    previous: u64,
    replacement: u64,
    mmu_config: CanonicalUserMmuConfigIdentityV1,
    checked_l3: Option<&crate::memory::allocator_provenance_core::ValidatedFixedSlotStateV1<'_>>,
) -> Option<(
    CanonicalDescriptorHierarchyV1,
    CanonicalDescriptorHierarchyV1,
)> {
    if !context.allocation_seal_is_current() {
        return None;
    }
    let root_identity = context.root_phys();
    let l0_index = ((virtual_start >> 39) & 0x1ff) as usize;
    if l0_index != 0 {
        return None;
    }
    let root = table_const_ptr_from_phys(PhysAddr::new(root_identity));
    let l0_descriptor = unsafe { (*root).0[l0_index] };
    let l1_identity = context.l1_low_phys();
    if canonical_table_descriptor_target_v1(l0_descriptor, mmu_config) != Some(l1_identity) {
        return None;
    }
    let l1 = table_const_ptr_from_phys(PhysAddr::new(l1_identity));
    let l1_index = ((virtual_start >> 30) & 0x1ff) as usize;
    let l1_descriptor = unsafe { (*l1).0[l1_index] };
    let expected_l2_identity = match kind {
        ExactUserDescriptorKindV1::Block2M if l1_index == 0 => context.tables.l2_low_phys,
        ExactUserDescriptorKindV1::Block2M => return None,
        ExactUserDescriptorKindV1::Leaf4K => {
            context.user_leaf_l2_phys(UserPageRegionV1::for_canonical_address(virtual_start)?)
        }
    };
    if canonical_table_descriptor_target_v1(l1_descriptor, mmu_config) != Some(expected_l2_identity)
    {
        return None;
    }
    let l2_identity = expected_l2_identity;
    let mut common =
        [CanonicalDescriptorHierarchyStepV1::EMPTY; CANONICAL_DESCRIPTOR_HIERARCHY_MAX_STEPS_V1];
    common[0] = CanonicalDescriptorHierarchyStepV1 {
        level: 0,
        table_identity: root_identity,
        slot_index: l0_index as u16,
        descriptor_kind: CanonicalDescriptorKindV1::Table4K,
        raw_descriptor: l0_descriptor,
    };
    common[1] = CanonicalDescriptorHierarchyStepV1 {
        level: 1,
        table_identity: l1_identity,
        slot_index: l1_index as u16,
        descriptor_kind: CanonicalDescriptorKindV1::Table4K,
        raw_descriptor: l1_descriptor,
    };
    let (depth, final_level, final_table_identity, final_index, prefix) = match kind {
        ExactUserDescriptorKindV1::Block2M => (
            3,
            2,
            l2_identity,
            ((virtual_start >> 21) & 0x1ff) as u16,
            common,
        ),
        ExactUserDescriptorKindV1::Leaf4K => {
            let l2 = table_const_ptr_from_phys(PhysAddr::new(l2_identity));
            let l2_index = ((virtual_start >> 21) & 0x1ff) as usize;
            let l2_descriptor = unsafe { (*l2).0[l2_index] };
            let l3_identity =
                userhi_l3_table_phys_for_checked_context_v1(context, l2_descriptor, checked_l3?)?
                    .as_u64();
            let mut prefix = common;
            prefix[2] = CanonicalDescriptorHierarchyStepV1 {
                level: 2,
                table_identity: l2_identity,
                slot_index: l2_index as u16,
                descriptor_kind: CanonicalDescriptorKindV1::Table4K,
                raw_descriptor: l2_descriptor,
            };
            (
                4,
                3,
                l3_identity,
                ((virtual_start >> 12) & 0x1ff) as u16,
                prefix,
            )
        }
    };
    if !context.allocation_seal_is_current()
        || unsafe {
            (*root).0[l0_index] != l0_descriptor
                || (*l1).0[l1_index] != l1_descriptor
                || (depth == 4 && {
                    let l2 = table_const_ptr_from_phys(PhysAddr::new(l2_identity));
                    let l2_index = ((virtual_start >> 21) & 0x1ff) as usize;
                    (*l2).0[l2_index] != prefix[2].raw_descriptor
                        || userhi_l3_table_phys_for_checked_context_v1(
                            context,
                            prefix[2].raw_descriptor,
                            checked_l3?,
                        )
                        .map(PhysAddr::as_u64)
                            != Some(final_table_identity)
                })
        }
    {
        return None;
    }
    let build = |raw_descriptor| {
        let mut steps = prefix;
        steps[usize::from(final_level)] = CanonicalDescriptorHierarchyStepV1 {
            level: final_level,
            table_identity: final_table_identity,
            slot_index: final_index,
            descriptor_kind: descriptor_kind_for_raw_v1(kind, raw_descriptor),
            raw_descriptor,
        };
        CanonicalDescriptorHierarchyV1 { depth, steps }
    };
    Some((build(previous), build(replacement)))
}

/// Canonical pre-effect source for the guarded low/high 4 KiB exact writer.
///
/// # Safety
///
/// The caller must retain either the exact pin-owning mutation-context wrapper
/// or the already-preclaimed terminal/bootstrap lifecycle owner through this
/// complete hierarchy walk. `checked` must borrow the actual L3 pool under
/// the same held guard as the caller's direct leaf lookup. It is observation
/// only and does not replace the context's pin or lifecycle custody.
pub(crate) unsafe fn exact_user_leaf_effect_plan_v1(
    context: &AddressSpaceMutationContext,
    virtual_start: u64,
    previous: Option<u64>,
    replacement: Option<u64>,
    checked: &crate::memory::allocator_provenance_core::ValidatedFixedSlotStateV1<'_>,
) -> Option<ExactDescriptorEffectPlanV1> {
    let requested_virtual_start = virtual_start;
    let previous = previous.unwrap_or(0);
    let replacement = replacement.unwrap_or(0);
    let mmu_config = active_user_mmu_config_identity_v1()?;
    let virtual_start = canonicalize_user_virtual_start_v1(requested_virtual_start, mmu_config)?;
    let (before_hierarchy, after_hierarchy) = canonical_descriptor_hierarchies_for_context_v1(
        context,
        ExactUserDescriptorKindV1::Leaf4K,
        virtual_start,
        previous,
        replacement,
        mmu_config,
        Some(checked),
    )?;
    exact_descriptor_effect_plan_v1(
        ExactUserDescriptorKindV1::Leaf4K,
        requested_virtual_start,
        virtual_start,
        previous,
        replacement,
        mmu_config,
        before_hierarchy,
        after_hierarchy,
    )
}

/// Canonical pre-effect source for the guarded 2MiB exact writer. Production
/// callsites remain zero until EntryDispatchCutover.
///
/// # Safety
///
/// The caller must retain either the exact pin-owning mutation-context wrapper
/// or the already-preclaimed terminal/bootstrap lifecycle owner through this
/// complete hierarchy walk.
pub(crate) unsafe fn exact_low_user_block_effect_plan_v1(
    context: &AddressSpaceMutationContext,
    virtual_start: u64,
    previous: u64,
    replacement: u64,
) -> Option<ExactDescriptorEffectPlanV1> {
    let requested_virtual_start = virtual_start;
    let mmu_config = active_user_mmu_config_identity_v1()?;
    let virtual_start = canonicalize_user_virtual_start_v1(requested_virtual_start, mmu_config)?;
    let (before_hierarchy, after_hierarchy) = canonical_descriptor_hierarchies_for_context_v1(
        context,
        ExactUserDescriptorKindV1::Block2M,
        virtual_start,
        previous,
        replacement,
        mmu_config,
        None,
    )?;
    exact_descriptor_effect_plan_v1(
        ExactUserDescriptorKindV1::Block2M,
        requested_virtual_start,
        virtual_start,
        previous,
        replacement,
        mmu_config,
        before_hierarchy,
        after_hierarchy,
    )
}

#[must_use = "exact descriptor mutation and TLBI receipt must be consumed"]
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ExactDescriptorMutationReceiptV1 {
    plan: ExactDescriptorEffectPlanV1,
    shootdown: ExactDescriptorShootdownV1,
}

impl ExactDescriptorMutationReceiptV1 {
    fn from_completed_exact_writer(
        plan: ExactDescriptorEffectPlanV1,
        shootdown: ExactDescriptorShootdownV1,
    ) -> Self {
        let receipt = Self { plan, shootdown };
        assert!(
            receipt.has_completed_inner_shareable_shootdown(),
            "exact descriptor writer returned before inner-shareable TLBI completion"
        );
        receipt
    }

    pub(crate) const fn previous_descriptor(&self) -> u64 {
        self.plan.before.raw_descriptor
    }

    pub(crate) const fn replacement_descriptor(&self) -> u64 {
        self.plan.after.raw_descriptor
    }

    /// A changed descriptor is complete only when every architecturally
    /// required inner-shareable TLBI has completed after its matching store.
    pub(crate) const fn has_completed_inner_shareable_shootdown(&self) -> bool {
        match &self.shootdown {
            ExactDescriptorShootdownV1::DemandLeaf { va, sequence } => {
                *sequence != 0
                    && self.plan.virtual_start == *va
                    && self.plan.byte_len == 4096
                    && matches!(self.plan.kind, ExactUserDescriptorKindV1::Leaf4K)
                    && self.previous_descriptor() == 0
                    && self.replacement_descriptor() & UXN_PXN == UXN_PXN
            }
            ExactDescriptorShootdownV1::NoChange => {
                self.previous_descriptor() == self.replacement_descriptor()
            }
            ExactDescriptorShootdownV1::InvalidToValid(completion)
            | ExactDescriptorShootdownV1::ValidToInvalid(completion) => {
                self.previous_descriptor() != self.replacement_descriptor()
                    && completion.is_complete()
            }
            ExactDescriptorShootdownV1::BreakBeforeMake {
                break_completion,
                make_completion,
            } => {
                self.previous_descriptor() != 0
                    && self.replacement_descriptor() != 0
                    && self.previous_descriptor() != self.replacement_descriptor()
                    && break_completion.is_complete()
                    && make_completion.is_complete()
                    && make_completion.sequence() > break_completion.sequence()
            }
            ExactDescriptorShootdownV1::UnpublishedInstall => {
                self.plan.byte_len == 4096
                    && matches!(self.plan.kind, ExactUserDescriptorKindV1::Leaf4K)
                    && self.previous_descriptor() == 0
                    && self.replacement_descriptor() != 0
            }
        }
    }

    /// The store was an install into an unpublished root and carries no
    /// invalidation of its own.
    const fn is_unpublished_install(&self) -> bool {
        matches!(
            self.shootdown,
            ExactDescriptorShootdownV1::UnpublishedInstall
        )
    }

    pub(crate) const fn final_shootdown_sequence(&self) -> Option<u64> {
        match &self.shootdown {
            ExactDescriptorShootdownV1::DemandLeaf { sequence, .. } => Some(*sequence),
            ExactDescriptorShootdownV1::NoChange => None,
            ExactDescriptorShootdownV1::InvalidToValid(completion)
            | ExactDescriptorShootdownV1::ValidToInvalid(completion) => Some(completion.sequence()),
            ExactDescriptorShootdownV1::BreakBeforeMake {
                make_completion, ..
            } => Some(make_completion.sequence()),
            ExactDescriptorShootdownV1::UnpublishedInstall => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExactDescriptorMutationErrorV1 {
    MutationZero(MappingLeaseKernelError),
    UnknownOutcome,
}

/// Replace one exact low/high user leaf. Valid-to-valid changes execute a full
/// break-before-make sequence.  Every successful effect includes a typed TLB
/// shootdown receipt; CAS failure before the first write is mutation-zero,
/// while failure after the break is an unknown outcome.
///
/// # Safety
///
/// `context` must remain backed by either its exact pin-owning wrapper or the
/// typed terminal/bootstrap owner for the whole hierarchy walk, descriptor
/// CAS, BBM, and TLBI sequence. `mutation` must authorize this exact root,
/// leaf and descriptor pair.
pub(crate) unsafe fn replace_user_page_desc_4k_exact_guarded_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    expected: Option<u64>,
    replacement: Option<u64>,
    mutation: &dyn MappingMutationAuthority,
) -> Result<ExactDescriptorMutationReceiptV1, ExactDescriptorMutationErrorV1> {
    unsafe {
        replace_leaf_in_context(
            context,
            va,
            mutation,
            LeafWrite::Guarded {
                expected,
                replacement,
            },
        )
    }
}

/// Install one missing non-executable leaf. The caller retains an unchanged L3
/// hierarchy and holds the same exact mutation custody as the ordinary writer.
pub(crate) unsafe fn install_demand_leaf_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    replacement: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<ExactDescriptorMutationReceiptV1, ExactDescriptorMutationErrorV1> {
    if replacement & UXN_PXN != UXN_PXN {
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Invalid,
        ));
    }
    unsafe { replace_leaf_in_context(context, va, mutation, LeafWrite::Demand(replacement)) }
}

/// Install one missing leaf in a root that no CPU has had installed. The
/// store is audited like any other; only the invalidation is left to the
/// caller, which broadcasts once after the last install of its transaction.
///
/// # Safety
///
/// `context` must be the root of an unpublished page-table owner that the
/// caller holds exclusively, in addition to the ordinary writer's custody.
unsafe fn install_unpublished_leaf_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    replacement: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<ExactDescriptorMutationReceiptV1, ExactDescriptorMutationErrorV1> {
    if replacement == 0 {
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Invalid,
        ));
    }
    unsafe { replace_leaf_in_context(context, va, mutation, LeafWrite::Unpublished(replacement)) }
}

enum LeafWrite {
    Guarded {
        expected: Option<u64>,
        replacement: Option<u64>,
    },
    Demand(u64),
    Unpublished(u64),
}

/// Resolve and audit the L3 slot and both effect images before any physical
/// registry acquisition. The borrowed slot is valid only while the exact
/// root, L3 lifetime, execution exclusion and mutation custody are held.
unsafe fn checked_leaf_write_slot<'a>(
    context: &'a AddressSpaceMutationContext,
    mutation: &'a dyn MappingMutationAuthority,
    requested_va: u64,
    expected: u64,
    replacement: u64,
) -> Result<(u64, &'a AtomicU64, ExactDescriptorEffectPlanV1), ExactDescriptorMutationErrorV1> {
    let mmu_config = active_user_mmu_config_identity_v1().ok_or(
        ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Invalid),
    )?;
    let va = canonicalize_user_virtual_start_v1(requested_va, mmu_config).ok_or(
        ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Invalid),
    )?;
    let valid_leaf = |descriptor: u64| {
        descriptor == 0
            || ((descriptor & 0b11) == PAGE && (descriptor & (AP_USER_RW | AP_USER_RO)) != 0)
    };
    if (va & 0xfff) != 0
        || UserPageRegionV1::for_canonical_address(va).is_none()
        || !valid_leaf(expected)
        || !valid_leaf(replacement)
        || !context.permits_virtual_mutation(mutation, va, 4096)
        || [expected, replacement].into_iter().any(|descriptor| {
            descriptor != 0
                && !mutation.permits_physical_reclaim(descriptor & TABLE_ADDR_MASK, 4096)
        })
    {
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Busy,
        ));
    }
    let l2 =
        context
            .user_leaf_l2_ptr_for(va)
            .ok_or(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Invalid,
            ))?;
    let l2_index = ((va >> 21) & 0x1ff) as usize;
    let l2_descriptor = unsafe { (*l2).0[l2_index] };
    if l2_descriptor == 0 && expected == 0 && replacement == 0 {
        // An absent parent table is a topology state, not an exact L3 leaf
        // state. Gate V1 has no upper-table writer, so it fails closed here.
        return Err(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Invalid,
        ));
    }
    let (descriptor, plan) = {
        // All three target lookups borrow one fully checked pool state. The
        // guard ends before physical publication or any CAS.
        let state = USERHI12_L3_STATE.lock();
        if !context.allocation_seal_is_current() {
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        let checked = state
            .checked()
            .ok_or(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ))?;
        let l3_phys = userhi_l3_table_phys_for_checked_context_v1(context, l2_descriptor, &checked)
            .ok_or(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ))?;
        let l3 = table_ptr_from_phys(l3_phys);
        let l3_index = ((va >> 12) & 0x1ff) as usize;
        let descriptor = unsafe { &*core::ptr::addr_of!((*l3).0[l3_index]).cast::<AtomicU64>() };
        if descriptor.load(Ordering::Acquire) != expected {
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        let plan = unsafe {
            exact_user_leaf_effect_plan_v1(
                context,
                requested_va,
                Some(expected),
                Some(replacement),
                &checked,
            )
        }
        .ok_or(ExactDescriptorMutationErrorV1::MutationZero(
            MappingLeaseKernelError::Invalid,
        ))?;
        (descriptor, plan)
    };
    Ok((va, descriptor, plan))
}

unsafe fn replace_leaf_in_context(
    context: &AddressSpaceMutationContext,
    va: u64,
    mutation: &dyn MappingMutationAuthority,
    request: LeafWrite,
) -> Result<ExactDescriptorMutationReceiptV1, ExactDescriptorMutationErrorV1> {
    let (expected, replacement, demand_leaf, unpublished) = match request {
        LeafWrite::Guarded {
            expected,
            replacement,
        } => (expected, replacement, false, false),
        LeafWrite::Demand(leaf) => (None, Some(leaf), true, false),
        LeafWrite::Unpublished(leaf) => (None, Some(leaf), false, true),
    };
    let requested_va = va;
    let expected = expected.unwrap_or(0);
    let replacement = replacement.unwrap_or(0);
    let (va, descriptor, plan) =
        unsafe { checked_leaf_write_slot(context, mutation, requested_va, expected, replacement)? };
    let physical_key = crate::memory::physical_access_core::PublicationKey {
        root: context.root_phys(),
        root_generation: context.root_allocation_generation(),
        va,
        len: 4096,
    };
    let executable = (replacement != 0 && replacement & UXN_PXN != UXN_PXN)
        .then(|| {
            crate::memory::physical_access_core::Span::checked(replacement & TABLE_ADDR_MASK, 4096)
        })
        .flatten();
    let physical_writer = crate::memory::physical_access::ExactWriterGuard::prepare(
        physical_key,
        executable,
        (replacement != 0 && replacement & (1 << 7) == 0)
            .then(|| {
                crate::memory::physical_access_core::Span::checked(
                    replacement & TABLE_ADDR_MASK,
                    4096,
                )
            })
            .flatten(),
    )
    .map_err(|_| ExactDescriptorMutationErrorV1::MutationZero(MappingLeaseKernelError::Busy))?;
    if expected == replacement {
        physical_writer.complete_known();
        return Ok(
            ExactDescriptorMutationReceiptV1::from_completed_exact_writer(
                plan,
                ExactDescriptorShootdownV1::NoChange,
            ),
        );
    }
    let shootdown = if expected != 0 && replacement != 0 {
        if descriptor
            .compare_exchange(expected, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            physical_writer.reject_mutation_zero();
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        let break_completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        if descriptor
            .compare_exchange(0, replacement, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(ExactDescriptorMutationErrorV1::UnknownOutcome);
        }
        let make_completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
        ExactDescriptorShootdownV1::BreakBeforeMake {
            break_completion,
            make_completion,
        }
    } else {
        if descriptor
            .compare_exchange(expected, replacement, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            physical_writer.reject_mutation_zero();
            return Err(ExactDescriptorMutationErrorV1::MutationZero(
                MappingLeaseKernelError::Busy,
            ));
        }
        if demand_leaf {
            unsafe { publish_demand_leaf(va) }
        } else if unpublished {
            ExactDescriptorShootdownV1::UnpublishedInstall
        } else {
            let completion = unsafe { tlb_shootdown_inner_shareable_all_v1() };
            if expected == 0 {
                ExactDescriptorShootdownV1::InvalidToValid(completion)
            } else {
                ExactDescriptorShootdownV1::ValidToInvalid(completion)
            }
        }
    };
    physical_writer.complete_known();
    Ok(ExactDescriptorMutationReceiptV1::from_completed_exact_writer(plan, shootdown))
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum DataLeafRunChange {
    Install,
    Retire,
}

impl DataLeafRunChange {
    pub(crate) fn admits_pages(self, pages: usize) -> bool {
        match self {
            Self::Install => (2..=2048).contains(&pages),
            // The private unmap path selects its dense staging by
            // DENSE_DATA_RETIREMENT_PAGES itself; the run only bounds its metadata.
            Self::Retire => (2..=*DENSE_DATA_RETIREMENT_PAGES.end()).contains(&pages),
        }
    }
}

/// Move-only completion for one contiguous, preflighted run. It cannot be
/// substituted for a per-leaf descriptor mutation or used on another root.
#[must_use]
pub(crate) struct CompletedDataLeafRun {
    change: DataLeafRunChange,
    root: u64,
    root_generation: u64,
    first_va: u64,
    pages: usize,
    completion: InnerShareableTlbShootdownReceiptV1,
}

impl CompletedDataLeafRun {
    pub(crate) fn covers(
        &self,
        change: DataLeafRunChange,
        context: &AddressSpaceMutationContext,
        first_va: u64,
        pages: usize,
    ) -> bool {
        self.change == change
            && self.completion.is_complete()
            && self.root == context.root_phys()
            && self.root_generation == context.root_allocation_generation()
            && self.first_va == first_va
            && self.pages == pages
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.completion.sequence()
    }
}

pub(crate) const DENSE_DATA_RETIREMENT_PAGES: core::ops::RangeInclusive<usize> = 128..=8192;

/// Install or retire an entire run of NX leaves under an unchanged hierarchy.
///
/// # Safety
/// The caller must retain execution exclusion, the exact root and L3 tables,
/// all frame owners and their backing metadata through the final broadcast
/// and the corresponding software publication or rollback.
pub(crate) unsafe fn change_owned_data_leaf_run(
    change: DataLeafRunChange,
    context: &AddressSpaceMutationContext,
    mutation: &dyn MappingMutationAuthority,
    entries: impl ExactSizeIterator<Item = (u64, u64)>,
) -> Result<Option<CompletedDataLeafRun>, MappingLeaseKernelError> {
    use crate::memory::physical_access_core::{Error, PublicationKey, Span};
    // Bound temporary metadata and time holding the physical registry.
    if !change.admits_pages(entries.len()) {
        return Ok(None);
    }
    let mut leaves = alloc::vec::Vec::new();
    if leaves.try_reserve_exact(entries.len()).is_err() {
        return Ok(None);
    }
    let mut previous: Option<u64> = None;
    for (va, descriptor) in entries {
        const CONTIGUOUS_HINT: u64 = 1 << 52;
        if va & 4095 != 0
            || descriptor & UXN_PXN != UXN_PXN
            || descriptor & CONTIGUOUS_HINT != 0
            || previous.is_some_and(|last| last.checked_add(4096) != Some(va))
        {
            return Ok(None);
        }
        let (before, after) = match change {
            DataLeafRunChange::Install => (0, descriptor),
            DataLeafRunChange::Retire => (descriptor, 0),
        };
        let (canonical, slot, _) =
            unsafe { checked_leaf_write_slot(context, mutation, va, before, after) }
                .map_err(|_| MappingLeaseKernelError::Busy)?;
        if canonical != va {
            return Ok(None);
        }
        leaves.push(data_leaf_run::DataLeaf {
            slot,
            before,
            after,
            va,
        });
        previous = Some(va);
    }
    let keys = leaves.iter().map(|leaf| {
        let key = PublicationKey {
            root: context.root_phys(),
            root_generation: context.root_allocation_generation(),
            va: leaf.va,
            len: 4096,
        };
        // Exactly one side is a valid descriptor. A writable publication
        // must be admissible both for install and for rollback of retirement.
        let descriptor = leaf.before | leaf.after;
        let writable = (descriptor & (1 << 7) == 0).then(|| {
            Span::checked(descriptor & TABLE_ADDR_MASK, 4096).expect("validated data leaf")
        });
        (key, writable)
    });
    let completed = crate::memory::physical_access::with_data_leaf_writers(keys, || {
        data_leaf_run::change_and_synchronize(
            &leaves,
            || unsafe { tlb_shootdown_inner_shareable_all_v1() },
            |completion| completion.sequence(),
            paging_post_effect_ack_fail_stop,
        )
        .map_err(|()| Error::Stale)
    })
    .map_err(|_| MappingLeaseKernelError::Busy)?;
    Ok(completed.map(|completion| CompletedDataLeafRun {
        change,
        root: context.root_phys(),
        root_generation: context.root_allocation_generation(),
        first_va: leaves[0].va,
        pages: leaves.len(),
        completion,
    }))
}

#[cfg(test)]
#[inline(always)]
unsafe fn set_page_4k(
    table: *mut PageTable,
    idx: usize,
    phys: u64,
    attr: u64,
    share: u64,
    perm: u32,
) {
    unsafe {
        (*table).0[idx] = page_4k_desc(phys, attr, share, perm);
    }
}

#[inline(always)]
fn page_4k_desc(phys: u64, attr: u64, share: u64, perm: u32) -> u64 {
    let mut desc = (phys & 0x0000_FFFF_FFFF_F000) | (attr << 2) | share | AF | PAGE;
    // Kernel should never execute user pages.
    desc |= PXN;
    // Access permission: default is RO, upgrade to RW if requested.
    if (perm & PERM_W) != 0 {
        desc |= AP_USER_RW;
    } else {
        desc |= AP_USER_RO;
    }
    // Execute permission: UXN=1 means EL0 cannot execute.
    if (perm & PERM_X) == 0 {
        desc |= UXN_PXN;
    }
    desc
}

#[cfg(test)]
pub(crate) unsafe fn map_userhi12_page_4k_guarded_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    phys: u64,
    perm: u32,
    is_mmio: bool,
    mutation: &dyn MappingMutationAuthority,
) -> Result<u64, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_userhi12_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    if (dest_uva & 0xFFF) != 0 || (phys & 0xFFF) != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if !context.permits_virtual_mutation(mutation, dest_uva, 4096)
        || !mutation.permits_physical_reclaim(phys, 4096)
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    let l2_idx = ((dest_uva >> 21) & 0x1ff) as usize;
    let l3_idx = ((dest_uva >> 12) & 0x1ff) as usize;
    let l3 = unsafe { ensure_l3_for_userhi12_in_context(context, dest_uva, l2_idx)? };
    let previous = unsafe { (*l3).0[l3_idx] };
    if previous & 0b11 == PAGE
        && !mutation.permits_physical_reclaim(previous & 0x0000_FFFF_FFFF_F000, 4096)
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    let replacement = userhi12_page_desc_4k(phys, perm, is_mmio)?;
    unsafe { (*l3).0[l3_idx] = replacement };
    Ok(previous)
}

pub(crate) fn userhi12_page_desc_4k(
    phys: u64,
    perm: u32,
    is_mmio: bool,
) -> Result<u64, MappingLeaseKernelError> {
    if phys == 0 || (phys & 0xfff) != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let pfn = (phys >> 12) as u32;
    let is_xchan_v1 = is_xchan_v1_pfn(pfn);
    let attr = if is_mmio || is_xchan_v1 {
        ATTR_DEVICE
    } else if (perm & PERM_UC) != 0 {
        ATTR_NORMAL_NC
    } else {
        ATTR_NORMAL_WB
    };
    let share = if is_mmio || is_xchan_v1 {
        SH_NONE
    } else {
        SH_INNER
    };
    Ok(page_4k_desc(phys, attr, share, perm))
}

#[cfg(test)]
pub(crate) unsafe fn unmap_userhi12_page_4k_guarded_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_userhi12_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    if (dest_uva & 0xFFF) != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if !context.permits_virtual_mutation(mutation, dest_uva, 4096) {
        return Err(MappingLeaseKernelError::Busy);
    }
    let Some(previous) =
        (unsafe { read_user_page_desc_4k_in_context(context, dest_uva, mutation)? })
    else {
        return Ok(None);
    };
    let phys = previous & 0x0000_FFFF_FFFF_F000;
    if !mutation.permits_physical_reclaim(phys, 4096) {
        return Err(MappingLeaseKernelError::Busy);
    }
    unsafe {
        write_userhi12_page_desc_4k_guarded_in_context(context, dest_uva, None, mutation)?;
    }
    Ok(Some(phys))
}

impl EmptyUserLeafProbe {
    /// # Safety
    /// The caller must retain the exact root pin and MappingLease mutation
    /// and execution guards through this scan and every use of its result.
    pub(crate) unsafe fn empty_prefix_end(
        &mut self,
        context: &AddressSpaceMutationContext,
        va: u64,
        end: u64,
        mutation: &dyn MappingMutationAuthority,
    ) -> Option<u64> {
        self.checked_prefix_end(
            va,
            end,
            |index, pages| {
                let last = va + (pages as u64 - 1) * 4096;
                if canonical_user_leaf_uva(va) != Some(va)
                    || canonical_user_leaf_uva(last) != Some(last)
                {
                    return None;
                }
                match unsafe { user_leaf_l3_phys_for_context_observed(context, va, None) } {
                    Ok(None) => Some(pages),
                    Ok(Some(physical)) => {
                        let table = unsafe { &*table_ptr_from_phys(physical) };
                        Some(
                            table.0[index..index + pages]
                                .iter()
                                .take_while(|&&raw| raw == 0)
                                .count(),
                        )
                    }
                    Err(_) => None,
                }
            },
            |bytes| context.permits_virtual_mutation(mutation, va, bytes),
        )
    }
}

pub(crate) unsafe fn read_user_page_desc_4k_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_user_leaf_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    let descriptor = unsafe { inventory_user_page_desc_4k_in_context(context, dest_uva)? };
    if !context.permits_virtual_mutation(mutation, dest_uva, 4096) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(descriptor)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Observe a bounded raw prefix from one L3 table. Only the current L2 and the
/// pool are validated here; future leaf kinds are checked on their actual visit.
///
/// # Safety
/// The caller must retain the exact root pin, MappingLease mutation/lifecycle
/// custody and execution-user-access exclusion through this read and every use
/// of the snapshot. As in the ordinary single-leaf reader, the L3 pool mutex
/// protects its audit only; the retained root authority excludes L3 replacement,
/// descriptor mutation and table retirement while the raw prefix is read/used.
/// The returned scalars do not provide mutation authority.
pub(crate) unsafe fn snapshot_user_leaf_descriptors_in_context_observed(
    context: &AddressSpaceMutationContext,
    first_uva: u64,
    raw: &mut [u64],
    work: &mut abi::image_replacement_timing::ForkWork,
) -> Result<(), MappingLeaseKernelError> {
    let Some(first_uva) = canonical_user_leaf_uva(first_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    let first_index = ((first_uva >> 12) & 0x1ff) as usize;
    if first_uva & 0xfff != 0 || raw.is_empty() || raw.len() > 16 || first_index + raw.len() > 512 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let Some(l3_phys) =
        (unsafe { user_leaf_l3_phys_for_context_observed(context, first_uva, Some(work))? })
    else {
        raw.fill(0);
        return Ok(());
    };
    let l3 = table_ptr_from_phys(l3_phys);
    for (offset, observed) in raw.iter_mut().enumerate() {
        *observed = unsafe { (*l3).0[first_index + offset] };
    }
    Ok(())
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Observe the whole L3 table below the L2 slot that covers `slot_uva`, for a
/// bounded absent-leaf scan. `Ok(None)` is an empty L2 slot. The L2 entry and
/// the pool ownership of the table are validated like the bounded prefix above.
///
/// # Safety
/// Same custody as `snapshot_user_leaf_descriptors_in_context_observed`: the
/// caller retains the exact root pin, MappingLease mutation/lifecycle custody
/// and execution-user-access exclusion through this read and every use of the
/// returned leaves. The leaves do not provide mutation authority.
pub(crate) unsafe fn observe_user_leaf_l3_entries_in_context(
    context: &AddressSpaceMutationContext,
    slot_uva: u64,
) -> Result<Option<&[u64; 512]>, MappingLeaseKernelError> {
    if slot_uva & 0xfff != 0 || canonical_user_leaf_uva(slot_uva) != Some(slot_uva) {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let Some(l3_phys) =
        (unsafe { user_leaf_l3_phys_for_context_observed(context, slot_uva, None)? })
    else {
        return Ok(None);
    };
    Ok(Some(unsafe { &(*table_ptr_from_phys(l3_phys)).0 }))
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Validate the visited leaf with the same decoder and per-VA authority as the
/// ordinary reader. This function does not accept a scalar as custody.
///
/// # Safety
/// `raw` must come from a snapshot captured under the same still-retained exact
/// root authority. The caller must not reuse it across authority release or a
/// different root allocation generation/incarnation/revision.
pub(crate) unsafe fn read_user_page_desc_4k_from_snapshot_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    raw: u64,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_user_leaf_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    if dest_uva & 0xfff != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let descriptor = decode_user_leaf_4k_observation_v1(raw)?;
    if !context.permits_virtual_mutation(mutation, dest_uva, 4096) {
        return Err(MappingLeaseKernelError::Busy);
    }
    Ok(descriptor)
}

/// Inventory one low/high 4 KiB user leaf without mutation authority.
///
/// # Safety
///
/// The caller must hold lifecycle authority which keeps `context` live and
/// excludes concurrent descriptor mutation for the duration of the read.
pub(crate) unsafe fn inventory_user_page_desc_4k_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
) -> Result<Option<u64>, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_user_leaf_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    if dest_uva & 0xfff != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let Some(l3_phys) =
        (unsafe { user_leaf_l3_phys_for_context_observed(context, dest_uva, None)? })
    else {
        return Ok(None);
    };
    let l3_idx = ((dest_uva >> 12) & 0x1ff) as usize;
    let raw = unsafe { (*table_ptr_from_phys(l3_phys)).0[l3_idx] };
    decode_user_leaf_4k_observation_v1(raw)
}

unsafe fn user_leaf_l3_phys_for_context_observed(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    work: Option<&mut abi::image_replacement_timing::ForkWork>,
) -> Result<Option<PhysAddr>, MappingLeaseKernelError> {
    let l2_idx = ((dest_uva >> 21) & 0x1ff) as usize;
    let Some(l2) = context.user_leaf_l2_ptr_for(dest_uva) else {
        return Ok(None);
    };
    let l2e = unsafe { (*l2).0[l2_idx] };
    if l2e == 0 {
        return Ok(None);
    }
    if l2e & 0b11 != TABLE {
        return Err(MappingLeaseKernelError::Invalid);
    }
    userhi_l3_table_phys_for_context_observed(context, l2e, work)
        .map(Some)
        .ok_or(MappingLeaseKernelError::Busy)
}

fn decode_user_leaf_4k_observation_v1(raw: u64) -> Result<Option<u64>, MappingLeaseKernelError> {
    match raw {
        0 => Ok(None),
        leaf if leaf & 0b11 == PAGE => Ok(Some(leaf)),
        _ => Err(MappingLeaseKernelError::Invalid),
    }
}

#[cfg(test)]
pub(crate) unsafe fn write_userhi12_page_desc_4k_guarded_in_context(
    context: &AddressSpaceMutationContext,
    dest_uva: u64,
    desc: Option<u64>,
    mutation: &dyn MappingMutationAuthority,
) -> Result<u64, MappingLeaseKernelError> {
    let Some(dest_uva) = canonical_userhi12_uva(dest_uva) else {
        return Err(MappingLeaseKernelError::Invalid);
    };
    if (dest_uva & 0xFFF) != 0 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if let Some(next) = desc
        && ((next & 0b11) != PAGE || (next & (AP_USER_RW | AP_USER_RO)) == 0)
    {
        return Err(MappingLeaseKernelError::Invalid);
    }
    if !context.permits_virtual_mutation(mutation, dest_uva, 4096) {
        return Err(MappingLeaseKernelError::Busy);
    }
    if let Some(next) = desc
        && !mutation.permits_physical_reclaim(next & 0x0000_FFFF_FFFF_F000, 4096)
    {
        return Err(MappingLeaseKernelError::Busy);
    }

    let l2_idx = ((dest_uva >> 21) & 0x1ff) as usize;
    let l3_idx = ((dest_uva >> 12) & 0x1ff) as usize;
    let l3 = match desc {
        Some(_) => unsafe { ensure_l3_for_userhi12_in_context(context, dest_uva, l2_idx)? },
        None => {
            let Some(l2) = context.user_leaf_l2_ptr_for(dest_uva) else {
                return Ok(0);
            };
            let l2e = unsafe { (*l2).0[l2_idx] };
            if l2e == 0 {
                return Ok(0);
            }
            if (l2e & 0b11) != TABLE {
                return Err(MappingLeaseKernelError::Invalid);
            }
            let l3_phys = userhi_l3_table_phys_for_context(context, l2e)
                .ok_or(MappingLeaseKernelError::Busy)?;
            table_ptr_from_phys(l3_phys)
        }
    };
    let previous = unsafe { (*l3).0[l3_idx] };
    if previous & 0b11 == PAGE
        && !mutation.permits_physical_reclaim(previous & 0x0000_FFFF_FFFF_F000, 4096)
    {
        return Err(MappingLeaseKernelError::Busy);
    }
    unsafe { (*l3).0[l3_idx] = desc.unwrap_or(0) };
    Ok(previous)
}

#[cfg(test)]
pub(crate) fn alloc_user_page() -> Option<u64> {
    alloc_user_page_typed().map(AllocationIdentityV1::physical_start)
}

pub(crate) fn alloc_user_page_typed() -> Option<AllocationIdentityV1> {
    alloc_user_page_typed_with_prefix(&[]).ok()
}

pub(crate) fn alloc_user_page_typed_with_prefix(
    bytes: &[u8],
) -> Result<AllocationIdentityV1, AllocatorProvenanceError> {
    let contents = crate::memory::image_copy::UserPageContents::from_prefix(bytes)
        .ok_or(AllocatorProvenanceError::InvalidRange)?;
    let identity =
        crate::memory::page_resource_publication::next_page_with_a_row(&crate::RES_TABLE, || {
            alloc_user_page_identity_with_class_detailed(AllocationClassV1::UserData)
        })?;
    // This fresh or recycled frame is exclusively ours until its initialized
    // identity is returned. Callers supply bytes retained outside the new frame.
    let page = unsafe {
        &mut *phys_to_virt(identity.physical_start()).cast::<[core::mem::MaybeUninit<u8>; 4096]>()
    };
    contents.initialize(page);
    account_user_page_allocation_infallible();
    maybe_notify_low_watermark();
    Ok(identity)
}

pub(crate) fn alloc_user_pages_contiguous_typed(
    count: usize,
) -> Result<Vec<AllocationIdentityV1>, AllocatorProvenanceError> {
    let allocation = {
        let mut pool = USER_PAGE_POOL.lock();
        // The pool's existing partial 2 MiB tail stays owned by next/end.
        // Fresh contiguous allocations and their rounded spares enter the
        // same ledger, so individual allocation can reuse every spare page.
        loop {
            let run = unsafe {
                pool.provenance
                    .allocate_contiguous_user_pages(count, super::entry::alloc_user_phys_range)
            };
            match run.map(|pages| {
                crate::memory::page_resource_publication::run_with_rows(
                    &crate::RES_TABLE,
                    &mut pool.provenance,
                    pages,
                )
            }) {
                Ok(Ok(Some(pages))) => break Ok(pages),
                Ok(Ok(None)) => {}
                Ok(Err(())) => paging_post_effect_ack_fail_stop(),
                Err(error) => break Err(error),
            }
        }
    };
    let pages = match allocation {
        Ok(pages) => pages,
        Err(error) => {
            crate::memory::reclaim::notify_allocation_failure();
            return Err(error);
        }
    };
    // Only complete batches reach zeroing/accounting and the external owner.
    for identity in &pages {
        unsafe {
            ptr::write_bytes(phys_to_virt(identity.physical_start()), 0, 4096);
        }
        account_user_page_allocation_infallible();
    }
    maybe_notify_low_watermark();
    Ok(pages)
}

fn alloc_user_page_with_class(class: AllocationClassV1) -> Option<u64> {
    alloc_user_page_identity_with_class(class).map(AllocationIdentityV1::physical_start)
}

fn alloc_user_page_identity_with_class(class: AllocationClassV1) -> Option<AllocationIdentityV1> {
    alloc_user_page_identity_with_class_detailed(class).ok()
}

fn alloc_user_page_identity_with_class_detailed(
    class: AllocationClassV1,
) -> Result<AllocationIdentityV1, AllocatorProvenanceError> {
    let allocation = { USER_PAGE_POOL.lock().alloc_page(class) };
    match allocation {
        Ok(witness) => Ok(witness.identity()),
        Err(error) => {
            crate::memory::reclaim::notify_allocation_failure();
            Err(error)
        }
    }
}

fn account_user_page_allocation_infallible() {
    if USERHI12_ALLOCATED_FRAMES
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .is_err()
    {
        paging_post_effect_ack_fail_stop();
    }
}

pub(crate) fn free_userhi12_page_exact(
    identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
) -> bool {
    crate::memory::mapping_lease::with_physical_reclaim_guard(
        identity.physical_start(),
        identity.byte_len(),
        || free_userhi12_page_exact_in_pool(identity),
    )
    .is_ok_and(|released| released)
}

pub(crate) fn free_userhi12_page_exact_guarded(
    identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    mutation: &dyn MappingMutationAuthority,
) -> bool {
    if identity.domain() != AllocatorDomainV1::UserPage4K
        || identity.class() != AllocationClassV1::UserData
        || !mutation.permits_physical_reclaim(identity.physical_start(), identity.byte_len())
    {
        return false;
    }
    free_userhi12_page_exact_in_pool(identity)
}

fn free_userhi12_page_exact_in_pool(
    identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
) -> bool {
    if identity.domain() != AllocatorDomainV1::UserPage4K
        || identity.class() != AllocationClassV1::UserData
    {
        return false;
    }
    let mut pool = USER_PAGE_POOL.lock();
    let Ok(token) = pool.provenance.reserve_return_identity(identity) else {
        return false;
    };
    pool.provenance.commit_return_infallible(token);
    drop(pool);
    if USERHI12_ALLOCATED_FRAMES
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_sub(1)
        })
        .is_err()
    {
        paging_post_effect_ack_fail_stop();
    }
    maybe_notify_low_watermark();
    true
}

pub(crate) fn reserve_user_page_return(
    pa: u64,
    expected_class: AllocationClassV1,
) -> Option<UserPageReturnReservationV1> {
    let mut pool = USER_PAGE_POOL.lock();
    let witness = pool.provenance.observe_live(pa)?;
    let class = witness.identity().class();
    if class != expected_class {
        return None;
    }
    let token = pool.provenance.reserve_return(witness).ok()?;
    Some(UserPageReturnReservationV1 { token, class })
}

/// Reserve one exact generation-tagged 4 KiB page return without committing
/// it. The returned private token is safe to retain across composed preflight.
#[allow(
    dead_code,
    reason = "composed ProcMem arm reserves exact page identities before paging terminal arm"
)]
pub(crate) fn reserve_user_page_return_exact(
    identity: AllocationIdentityV1,
    expected_class: AllocationClassV1,
) -> Option<UserPageReturnReservationV1> {
    if identity.domain() != AllocatorDomainV1::UserPage4K
        || identity.class() != expected_class
        || identity.byte_len() != 4096
    {
        return None;
    }
    let token = USER_PAGE_POOL
        .lock()
        .provenance
        .reserve_return_identity(identity)
        .ok()?;
    Some(UserPageReturnReservationV1 {
        token,
        class: expected_class,
    })
}

pub(crate) fn abort_user_page_return(reservation: UserPageReturnReservationV1) {
    USER_PAGE_POOL
        .lock()
        .provenance
        .abort_return_infallible(reservation.token);
}

pub(crate) fn commit_user_page_return_without_reclaim_notification(
    reservation: UserPageReturnReservationV1,
) {
    commit_user_page_return_without_reclaim_notification_infallible(reservation);
}

/// Standalone compatibility commit. A composed last-root terminal must attach
/// its batch to `UserPageTableReclaimTerminalSealV1` instead, because this
/// helper acquires the page-pool lock.
pub(crate) fn commit_user_page_return_without_reclaim_notification_infallible(
    reservation: UserPageReturnReservationV1,
) {
    commit_user_page_return_inner(reservation, false);
}

fn commit_user_page_return_inner(reservation: UserPageReturnReservationV1, notify_reclaim: bool) {
    USER_PAGE_POOL
        .lock()
        .provenance
        .commit_return_infallible(reservation.token);
    account_user_page_return_infallible(reservation.class, notify_reclaim);
}

fn account_user_page_return_infallible(class: AllocationClassV1, notify_reclaim: bool) {
    if class == AllocationClassV1::UserData {
        if USERHI12_ALLOCATED_FRAMES
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_sub(1)
            })
            .is_err()
        {
            paging_post_effect_ack_fail_stop();
        }
        if notify_reclaim {
            maybe_notify_low_watermark();
        }
    }
}

pub(crate) fn observe_user_page_allocation(pa: u64) -> Option<LiveAllocationWitnessV1> {
    USER_PAGE_POOL.lock().provenance.observe_live(pa)
}

pub(crate) fn observe_user_page_allocation_exact(
    expected: AllocationIdentityV1,
) -> Option<LiveAllocationWitnessV1> {
    USER_PAGE_POOL
        .lock()
        .provenance
        .observe_live_exact(expected)
}

pub(crate) fn observe_user_block_allocation(phys: u64) -> Option<LiveAllocationWitnessV1> {
    USER_BLOCK_POOL.lock().provenance.observe_live(phys)
}

pub(crate) fn set_userhi12_total_frames(total: u64) {
    USERHI12_TOTAL_FRAMES.store(total, Ordering::Relaxed);
    maybe_notify_low_watermark();
}

/// Admission hint only. The normal allocator and transaction still own every
/// allocation and can reject if another writer consumes the sampled headroom.
pub(crate) fn user_fault_frame_headroom() -> (u64, u64) {
    let total = super::virt_ram::fault_headroom_total_frames(
        super::entry::physical_alloc_end(),
        USERHI12_TOTAL_FRAMES.load(Ordering::Relaxed),
    );
    let pool = USER_PAGE_POOL.lock();
    let fresh = super::entry::unallocated_user_extent_bytes() / 4096;
    let tail = pool.end.saturating_sub(pool.next) / 4096;
    let available = fresh
        .saturating_add(tail)
        .saturating_add(pool.provenance.free_count() as u64);
    (available, total)
}

fn maybe_notify_low_watermark() {
    let total = USERHI12_TOTAL_FRAMES.load(Ordering::Relaxed);
    if total == 0 {
        return;
    }
    let allocated = USERHI12_ALLOCATED_FRAMES.load(Ordering::Relaxed);
    let free = total.saturating_sub(allocated);
    crate::memory::reclaim::notify_low_watermark(free, total);
}

pub(crate) const PERM_R: u32 = 1 << 0;
pub(crate) const PERM_W: u32 = 1 << 1;
pub(crate) const PERM_X: u32 = 1 << 2;
pub(crate) const PERM_UC: u32 = 1 << 3;

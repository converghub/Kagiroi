extern crate alloc;

use crate::arch::x86_64::paging;
use crate::arch::x86_64::usermode::elf_loader::load_elf;
use crate::serial_println;
use acpi::{AcpiHandler, PhysicalMapping, rsdp::Rsdp, sdt::SdtHeader};

// Boot-time verbose logging helper for usermode bring-up: expands to nothing.
macro_rules! boot_dbg {
    ($($arg:tt)*) => {};
}
use alloc::vec::Vec;
use core::ptr::NonNull;
use x86_64::{
    VirtAddr,
    structures::paging::{Page, PageSize, PageTableFlags, Size4KiB},
};

#[inline]
fn kva_of_addr_at(pml4_phys: u64, phys_off: VirtAddr, va: u64) -> *mut u8 {
    use crate::arch::x86_64::paging::{phys_to_virt, translate_addr_at};
    use x86_64::{PhysAddr, VirtAddr as V};
    match translate_addr_at(PhysAddr::new(pml4_phys), V::new_truncate(va), phys_off) {
        Some(pa) => phys_to_virt(phys_off, pa.as_u64()).as_mut_ptr::<u8>(),
        None => core::ptr::null_mut(),
    }
}
use crate::RES_TABLE;
use crate::arch::x86_64::pci;
use crate::cap::res_table::ClaimError;
use crate::cap::resid::ResId;
use crate::cap::{self, Capability, Rights};
use crate::memory::arch::{
    CheckedPhysicalPfnRangeV2, checked_pfn_res_v2, checked_physical_pfn_range_v2,
};
use crate::storage::{
    DIAGNOSTICSOS_PID, DISPLAYOS_PID, NETWORKOS_PID, ORCHESTRATOROS_PID, STORAGEOS_PID,
};
use abi::bootinfo::{
    BOOTINFO_ALIGN, BOOTREC_ACPI_RSDP, BOOTREC_ACPI_TABLES, BOOTREC_CAP_ARRAY, BOOTREC_END,
    BOOTREC_FB, BOOTREC_LOG_RING_CAPS, BOOTREC_MEM_TOTAL, BOOTREC_SPAWN_RING_CAPS,
    BOOTREC_TELEMETRY_RING_CAPS, BOOTREC_VERSION_V1, BOOTREC_VIRTIO, BootAcpiRsdpV1,
    BootAcpiTableEntryV1, BootCapRangeV1, BootCapability, BootFbInfo, BootRecordHeader,
    BootSpawnRingCapsV1, ExoAbiHeaderV1, align_up,
};
use abi::spawn::{SPAWN_RING_ENTRY_COUNT_V2, SPAWN_RING_ENTRY_STRIDE_V2, SpawnRingHeaderV2};
use abi::virtio::BootVirtioHeader;
use bootloader_api::info::MemoryRegionKind;

// Boot-owned framebuffer/ring resources share this bounded staging array. PCI
// and device-DMA resources remain absent until an explicit OrchestratorOS
// endpoint + domain + binding grant transaction exists.
const MAX_EXTRA_CAPS: usize = 1280;
const DMA_CAP_ATTEMPTS: usize = 128;
const DIAG_RING_PAGES: usize = 4;
const LOG_RING_PAGES: usize = 16;
const SPAWN_RING_HEADER_BYTES: usize = core::mem::size_of::<SpawnRingHeaderV2>();
const SPAWN_RING_ENTRY_STRIDE: usize = SPAWN_RING_ENTRY_STRIDE_V2;
const SPAWN_RING_ENTRY_COUNT: usize = SPAWN_RING_ENTRY_COUNT_V2 as usize;
const SPAWN_RING_BYTES: usize =
    SPAWN_RING_HEADER_BYTES + SPAWN_RING_ENTRY_STRIDE * SPAWN_RING_ENTRY_COUNT;
const SPAWN_RING_PAGES: usize = (SPAWN_RING_BYTES + 0xFFF) >> 12;
const BOOTSTRAP_RING_RES_CLAIM_LIMIT: usize =
    DIAG_RING_PAGES + LOG_RING_PAGES + SPAWN_RING_PAGES.saturating_mul(2);

#[derive(Clone, Copy)]
struct AcpiEcamHandler;

impl AcpiHandler for AcpiEcamHandler {
    unsafe fn map_physical_region<T>(
        &self,
        physical_address: usize,
        size: usize,
    ) -> PhysicalMapping<Self, T> {
        unsafe {
            let phys_off = crate::BOOT_INFO.get().unwrap().physical_memory_offset;
            let virt = (phys_off + physical_address as u64) as *mut T;
            let virt = NonNull::new(virt).expect("ACPI mapping failed");
            PhysicalMapping::new(physical_address, virt, size, size, *self)
        }
    }

    fn unmap_physical_region<T>(_region: &PhysicalMapping<Self, T>) {}
}

fn signature_to_u32(sig: acpi::sdt::Signature) -> Option<u32> {
    let bytes = sig.as_str().as_bytes();
    if bytes.len() != 4 {
        return None;
    }
    let mut arr = [0u8; 4];
    arr.copy_from_slice(bytes);
    Some(u32::from_le_bytes(arr))
}

fn collect_acpi_table_entries(rsdp_phys: u64) -> Option<Vec<BootAcpiTableEntryV1>> {
    let handler = AcpiEcamHandler;
    let rsdp_mapping = unsafe {
        handler.map_physical_region::<Rsdp>(rsdp_phys as usize, core::mem::size_of::<Rsdp>())
    };
    if let Err(err) = rsdp_mapping.validate() {
        serial_println!("[BOOTCHK] acpi rsdp invalid: {:?}", err);
        return None;
    }
    let revision = rsdp_mapping.revision();
    let root_phys = if revision == 0 {
        rsdp_mapping.rsdt_address() as u64
    } else {
        rsdp_mapping.xsdt_address()
    };
    if root_phys == 0 {
        return None;
    }

    let root_hdr = unsafe {
        handler
            .map_physical_region::<SdtHeader>(root_phys as usize, core::mem::size_of::<SdtHeader>())
    };
    let root_len = root_hdr.length as usize;
    if root_len < core::mem::size_of::<SdtHeader>() {
        return None;
    }

    let root_map = unsafe { handler.map_physical_region::<u8>(root_phys as usize, root_len) };
    let root_bytes =
        unsafe { core::slice::from_raw_parts(root_map.virtual_start().as_ptr(), root_len) };
    let entries = &root_bytes[core::mem::size_of::<SdtHeader>()..];
    let entry_size = if revision == 0 { 4 } else { 8 };

    let mut out = Vec::new();
    if let Some(sig) = signature_to_u32(root_hdr.signature) {
        out.push(BootAcpiTableEntryV1 {
            signature: sig,
            length: root_hdr.length,
            phys_addr: root_phys,
        });
    }

    for chunk in entries.chunks(entry_size) {
        if chunk.len() < entry_size {
            break;
        }
        let phys = if entry_size == 4 {
            let mut arr = [0u8; 4];
            arr.copy_from_slice(&chunk[..4]);
            u32::from_le_bytes(arr) as u64
        } else {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&chunk[..8]);
            u64::from_le_bytes(arr)
        };
        if phys == 0 {
            continue;
        }
        let hdr_map = unsafe {
            handler
                .map_physical_region::<SdtHeader>(phys as usize, core::mem::size_of::<SdtHeader>())
        };
        if let Some(sig) = signature_to_u32(hdr_map.signature) {
            out.push(BootAcpiTableEntryV1 {
                signature: sig,
                length: hdr_map.length,
                phys_addr: phys,
            });
        }
    }

    Some(out)
}

#[derive(Clone, Copy)]
struct ExtraCapEntry {
    res: ResId,
    rights: u32,
}

impl ExtraCapEntry {
    const fn new(res: ResId, rights: u32) -> Self {
        Self { res, rights }
    }
}

impl Default for ExtraCapEntry {
    fn default() -> Self {
        Self::new(ResId::make(0, 0), 0)
    }
}

/// BootFbInfo has no leading-byte-offset field. Its base PFN therefore denotes
/// byte zero of the projected framebuffer and an unaligned translation cannot
/// be represented truthfully.
fn checked_bootinfo_framebuffer_pfn_range_v2(
    phys_start: u64,
    len: usize,
) -> Option<CheckedPhysicalPfnRangeV2> {
    if phys_start % abi::iommu::PAGE_SIZE != 0 {
        return None;
    }
    checked_physical_pfn_range_v2(phys_start, len)
}

/// Encode the authority-free VIRTIO record with the exact payload length the
/// libOS BootInfo parser validates. A zero total length is only valid for the
/// parser's synthetic "record absent" fallback, never for a serialized record.
fn empty_boot_virtio_header_v2() -> BootVirtioHeader {
    BootVirtioHeader {
        total_length: u32::try_from(core::mem::size_of::<BootVirtioHeader>())
            .expect("BootVirtio header length exceeds its ABI field"),
        device_count: 0,
        config_count: 0,
    }
}

/// Reserve bootstrap pages solely for the initial OrchestratorOS image.
///
/// This mechanism deliberately does not mirror capabilities into service PID
/// tables and does not encode service placement. OrchestratorOS may delegate
/// resources only through a later explicit authorization transaction.
fn reserve_orchestrator_boot_pages_v2(
    extra: &mut Vec<ExtraCapEntry>,
    unpublished_root: &mut crate::arch::x86_64::paging::UnpublishedPageTableRootV1,
    res_claims: &mut crate::proc::X86UnpublishedResClaimBatchV1,
    frame_allocator: &mut crate::arch::x86_64::paging::SimpleFrameAllocator<'static>,
    rights: Rights,
    pages: usize,
) -> Option<u64> {
    if pages == 0 {
        return None;
    }

    let rights_bits = rights.bits();

    for attempt in 0..DMA_CAP_ATTEMPTS {
        let batch = match unpublished_root.allocate_contiguous_construction_data_batch_v1(
            frame_allocator,
            paging::UnpublishedFrameClassV1::UserData,
            pages,
        ) {
            Ok(batch) => batch,
            Err(_) => continue,
        };
        let frames = batch.physical_frames();

        let base_pfn = frames[0].start_address().as_u64() >> 12;
        let mut resources: Vec<ResId> = Vec::with_capacity(pages);
        let mut exact_resource_domain = true;
        for frame in frames.iter() {
            let pfn = frame.start_address().as_u64() >> 12;
            let Some(res) = checked_pfn_res_v2(pfn) else {
                serial_println!(
                    "[WARN] bootstrap page PFN outside exact ResId domain (pfn=0x{:x} exclusive_end=0x{:x})",
                    pfn,
                    abi::iommu::DMA_PFN_EXCLUSIVE_END_V1
                );
                exact_resource_domain = false;
                break;
            };
            resources.push(res);
        }
        if !exact_resource_domain {
            batch.reclaim(frame_allocator);
            return None;
        }

        let checkpoint = res_claims.checkpoint();
        let mut claim_error = None;
        for (idx, (res, physical_frame)) in resources
            .iter()
            .copied()
            .zip(frames.iter().map(|frame| frame.start_address().as_u64()))
            .enumerate()
        {
            if let Err(error) = res_claims.claim_fresh_frame_exact(physical_frame, res) {
                serial_println!(
                    "[WARN] bootstrap fresh-frame RES claim failed (attempt={} idx={} res=0x{:08x} owner={} err={:?})",
                    attempt,
                    idx,
                    res.0,
                    ORCHESTRATOROS_PID,
                    error
                );
                claim_error = Some(error);
                break;
            }
        }

        if let Some(error) = claim_error {
            res_claims.rollback_to_infallible(checkpoint);
            if matches!(
                error,
                crate::proc::X86ResClaimBatchErrorV1::ResourceConflict
                    | crate::proc::X86ResClaimBatchErrorV1::ExistingOwnerIsNotFreshAllocation
            ) {
                // A live RES owner for a freshly allocated PFN means allocator
                // and resource ownership disagree. Retain the exact frame
                // owners in the unpublished root and fail closed; reclaiming
                // them would leave a stale RES -> freed-frame alias.
                unpublished_root.commit_construction_data_batch_infallible_v1(batch);
                panic!("fresh bootstrap frame collided with an existing RES owner");
            }
            batch.reclaim(frame_allocator);
            return None;
        }

        if !res_claims.tail_matches_frames_exact(checkpoint, frames) {
            res_claims.rollback_to_infallible(checkpoint);
            batch.reclaim(frame_allocator);
            panic!("bootstrap frame and RES ordinal identity diverged");
        }

        if let Err(batch) = unpublished_root.commit_construction_data_batch_v1(batch) {
            res_claims.rollback_to_infallible(checkpoint);
            batch.reclaim(frame_allocator);
            panic!("bootstrap frame batch no longer matched its unpublished root");
        }

        for res in resources.iter().copied() {
            extra.push(ExtraCapEntry::new(res, rights_bits));
        }
        serial_println!(
            "[DEBUG] bootstrap page reservation: base_pfn=0x{:x} rights=0x{:x} count={} owner={}",
            base_pfn,
            rights_bits,
            pages,
            ORCHESTRATOROS_PID
        );
        return Some(base_pfn);
    }

    serial_println!(
        "[WARN] bootstrap page reservation exhausted attempts (pages={})",
        pages
    );
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PciOpaqueInventoryObservationV2 {
    device_count: usize,
    activation_state: pci::PciActivationStateV2,
    acceptance_eligible: bool,
}

/// Boot only observes the opaque inventory. Device classification, service
/// placement, resource claims, capability-slot insertion and BootInfo
/// projection remain disconnected until OrchestratorOS supplies a move-only
/// endpoint + domain + binding grant transaction.
fn observe_pci_inventory_v2() -> Result<PciOpaqueInventoryObservationV2, pci::PciInventoryErrorV2> {
    pci::ensure_pci_inventory_v2()?;
    Ok(PciOpaqueInventoryObservationV2 {
        device_count: pci::get_pci_devices().len(),
        activation_state: pci::pci_activation_state_v2(),
        acceptance_eligible: false,
    })
}

#[cold]
#[track_caller]
fn pci_inventory_fail_stop_v2(error: pci::PciInventoryErrorV2) -> ! {
    serial_println!("[K-PCI] typed inventory failure: {:?}", error);
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::BootReject,
        crate::stop::BootStopReason::PciInventory,
        &[],
    )
}

// ビルド済みのユーザプログラムを埋め込み

#[cfg(debug_assertions)]
static USER_PROGRAM: &[u8] = {
    // ファイルが存在する場合は埋め込み、存在しない場合はダミーデータ
    #[cfg(any(
        not(feature = "include-displayos"),
        not(any(target_os = "none", target_os = "unknown"))
    ))]
    {
        // ダミーELFヘッダー（最小限の有効なELF）
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_ORCHESTRATOROS_PATH"))
    }
};

#[cfg(not(debug_assertions))]
static USER_PROGRAM: &[u8] = {
    // ファイルが存在する場合は埋め込み、存在しない場合はダミーデータ
    #[cfg(any(
        not(feature = "include-displayos"),
        not(any(target_os = "none", target_os = "unknown"))
    ))]
    {
        // ダミーELFヘッダー（最小限の有効なELF）
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_ORCHESTRATOROS_PATH"))
    }
};

#[cfg(all(
    feature = "include-linux-compat",
    any(target_os = "none", target_os = "unknown")
))]
static LINUX_COMPAT_GUEST_PROGRAM: &[u8] =
    include_bytes!(env!("KAGIROI_EMBED_LINUX_COMPAT_GUEST_PATH"));

#[cfg(not(all(
    feature = "include-linux-compat",
    any(target_os = "none", target_os = "unknown")
)))]
static LINUX_COMPAT_GUEST_PROGRAM: &[u8] =
    b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";

struct FreshLoadedX86InitialImageV1 {
    root: crate::arch::x86_64::paging::UnpublishedPageTableRootV1,
    res_claims: crate::proc::X86UnpublishedResClaimBatchV1,
    entry: u64,
    stack_top: u64,
}

unsafe fn load_fresh_x86_initial_image_exact_v1(
    full_pid: u32,
    elf: &[u8],
    bootinfo_draft: &[u8],
    physical_memory_offset: VirtAddr,
    frame_allocator: &mut crate::arch::x86_64::paging::SimpleFrameAllocator<'_>,
) -> FreshLoadedX86InitialImageV1 {
    use crate::arch::x86_64::paging::{
        UnpublishedFrameClassV1, acquire_unpublished_page_table_mutation_authority_v1,
        active_level_4_table, allocate_unpublished_page_table_root_v1, phys_to_virt,
    };
    use x86_64::structures::paging::{OffsetPageTable, PageTable};

    if elf.len() < core::mem::size_of::<crate::arch::x86_64::usermode::elf_loader::Elf64Ehdr>()
        || bootinfo_draft.is_empty()
        || bootinfo_draft.len() > abi::bootinfo::BOOTINFO_MAX_BYTES_V1
        || abi::bootinfo::validate_bootinfo_blob_structure_v1(bootinfo_draft).is_err()
    {
        panic!("fresh x86 initial image input is invalid");
    }

    let mut root = allocate_unpublished_page_table_root_v1(frame_allocator)
        .unwrap_or_else(|| panic!("fresh x86 initial root allocation failed"));
    let root_phys = root.root();
    let root_generation = root.root_generation();
    let res_claims = crate::proc::X86UnpublishedResClaimBatchV1::try_new(
        full_pid,
        root_phys,
        root_generation,
        1,
    )
    .unwrap_or_else(|| panic!("fresh x86 initial RES batch reservation failed"));
    let mutation = acquire_unpublished_page_table_mutation_authority_v1(&root)
        .unwrap_or_else(|_| panic!("fresh x86 initial root mutation authority failed"));

    let root_kva = phys_to_virt(physical_memory_offset, root_phys);
    let root_table: &mut PageTable = unsafe { &mut *root_kva.as_mut_ptr() };
    for entry in root_table.iter_mut() {
        entry.set_unused();
    }
    let active = unsafe { active_level_4_table(physical_memory_offset) };
    for index in 256..512 {
        root_table[index] = active[index].clone();
    }
    root_table[2] = active[2].clone();
    root_table[3] = active[3].clone();
    let direct_map_index = ((physical_memory_offset.as_u64() >> 39) & 0x1ff) as usize;
    root_table[direct_map_index] = active[direct_map_index].clone();

    let mut mapper = unsafe {
        OffsetPageTable::new(
            &mut *root_kva.as_mut_ptr::<PageTable>(),
            physical_memory_offset,
        )
    };
    let entry = unsafe {
        load_elf(
            elf,
            0x0040_0000,
            physical_memory_offset,
            &mutation,
            root_phys,
            &mut mapper,
            &mut root,
            frame_allocator,
        )
    }
    .unwrap_or_else(|reason| panic!("fresh x86 initial ELF load failed: {reason}"));

    const STACK_BASE: u64 = 0x0000_7fff_f000_0000;
    const STACK_PAGES: usize = 256;
    let stack_flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE;
    let stack_start = Page::<Size4KiB>::containing_address(VirtAddr::new(STACK_BASE));
    for index in 0..STACK_PAGES {
        let page = stack_start + index as u64;
        let _stack_mapping = unsafe {
            root.map_construction_data_page_v1(
                frame_allocator,
                UnpublishedFrameClassV1::UserData,
                &mutation,
                root_phys,
                page,
                stack_flags,
                &mut mapper,
            )
        }
        .unwrap_or_else(|_| panic!("fresh x86 initial stack mapping failed"));
    }
    let stack_top = STACK_BASE + (STACK_PAGES as u64 * Size4KiB::SIZE) - 16;

    let bootinfo_flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
    let bootinfo_page_count = bootinfo_draft.len().div_ceil(Size4KiB::SIZE as usize);
    let bootinfo_start = Page::<Size4KiB>::containing_address(VirtAddr::new(
        crate::arch::x86_64::usermode::BOOTINFO_UVA,
    ));
    for index in 0..bootinfo_page_count {
        let page = bootinfo_start + index as u64;
        let (frame, _mapping_receipt) = unsafe {
            root.map_construction_data_page_v1(
                frame_allocator,
                UnpublishedFrameClassV1::BootInfoData,
                &mutation,
                root_phys,
                page,
                bootinfo_flags,
                &mut mapper,
            )
        }
        .unwrap_or_else(|_| panic!("fresh x86 initial BootInfo mapping failed"));
        let destination =
            phys_to_virt(physical_memory_offset, frame.start_address().as_u64()).as_mut_ptr::<u8>();
        unsafe {
            core::ptr::write_bytes(destination, 0, Size4KiB::SIZE as usize);
        }
        let source_start = index * Size4KiB::SIZE as usize;
        let source_end =
            core::cmp::min(source_start + Size4KiB::SIZE as usize, bootinfo_draft.len());
        if source_start < source_end {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bootinfo_draft.as_ptr().add(source_start),
                    destination,
                    source_end - source_start,
                );
            }
        }
    }
    drop(mapper);
    drop(mutation);

    FreshLoadedX86InitialImageV1 {
        root,
        res_claims,
        entry: entry.as_u64(),
        stack_top,
    }
}

fn allocate_x86_initial_endpoint_extent_exact_v1(
    root: &mut crate::arch::x86_64::paging::UnpublishedPageTableRootV1,
    frame_allocator: &mut crate::arch::x86_64::paging::SimpleFrameAllocator<'_>,
) -> crate::arch::x86_64::paging::ProtectedEndpointExtentAllocationOwnerV1 {
    let root_phys = root.root();
    let root_generation = root.root_generation();
    let batch = root
        .allocate_contiguous_construction_data_batch_v1(
            frame_allocator,
            crate::arch::x86_64::paging::UnpublishedFrameClassV1::UserData,
            1,
        )
        .unwrap_or_else(|_| panic!("fresh x86 endpoint extent allocation failed"));
    match batch.into_protected_endpoint_extent_owner_v1(root_phys, root_generation) {
        Ok(owner) => owner,
        Err(batch) => {
            batch.reclaim(frame_allocator);
            panic!("fresh x86 endpoint extent custody conversion failed");
        }
    }
}

unsafe fn enter_user_mode_after_initial_pair_resident_install_v1(entry: u64, stack_top: u64) -> ! {
    unsafe {
        super::switch_to_user_mode(
            VirtAddr::new(entry),
            VirtAddr::new(stack_top),
            crate::arch::x86_64::usermode::BOOTINFO_UVA,
        )
    }
}

/// D4 exact-two x86 construction origin.
///
/// OrchestratorOS and the embedded no_std LinuxCompat server receive fresh
/// roots, ELF/stack/BootInfo allocation custody, and the canonical lifecycle
/// endpoint. The selector is consumed once and every non-published outcome is
/// terminal; the scalar initial-image path is not entered.
unsafe fn start_initial_lifecycle_pair_exact_v1() -> ! {
    let orchestrator_pid = crate::storage::ORCHESTRATOROS_PID;
    let linux_compat_pid = crate::storage::DISPLAYOS_PID;
    let full_pids = [orchestrator_pid, linux_compat_pid];
    let endpoint_role_full_pids = [full_pids[1], full_pids[0]];
    if USER_PROGRAM.len() < 64 || LINUX_COMPAT_GUEST_PROGRAM.len() < 64 {
        panic!("embedded x86 initial-pair ELF is unavailable");
    }
    let bootinfo_draft =
        crate::proc::bootinfo_seal::reserved_protected_endpoint_initial_bootinfo_draft_v1(
            abi::version::EXO_ABI_ARCH_X86_64,
        )
        .unwrap_or_else(|| panic!("canonical x86 initial-pair BootInfo draft failed"));
    let selector = crate::proc::prepare_x86_execution_generation_selector_v1(orchestrator_pid)
        .unwrap_or_else(|_| panic!("x86 initial-pair selector reservation failed"));
    let boot_info = crate::BOOT_INFO.get().expect("BOOT_INFO not initialized");
    let physical_memory_offset = VirtAddr::new(boot_info.physical_memory_offset);
    let mut allocator_guard = crate::FRAME_ALLOCATOR.lock();
    let frame_allocator = allocator_guard
        .as_mut()
        .expect("frame allocator not initialized");
    let orchestrator = unsafe {
        load_fresh_x86_initial_image_exact_v1(
            orchestrator_pid,
            USER_PROGRAM,
            &bootinfo_draft,
            physical_memory_offset,
            frame_allocator,
        )
    };
    let mut linux_compat = unsafe {
        load_fresh_x86_initial_image_exact_v1(
            linux_compat_pid,
            LINUX_COMPAT_GUEST_PROGRAM,
            &bootinfo_draft,
            physical_memory_offset,
            frame_allocator,
        )
    };
    let endpoint_allocations = core::array::from_fn(|_| {
        allocate_x86_initial_endpoint_extent_exact_v1(&mut linux_compat.root, frame_allocator)
    });
    let (endpoint_plan, bootinfo_layout) =
        crate::protected_endpoint::lifecycle_service_admission_initial_pair_profile_exact_v1(
            &endpoint_allocations,
        )
        .unwrap_or_else(|| panic!("canonical x86 initial-pair lifecycle profile is invalid"));
    let entries = [
        crate::proc::ProcEntry {
            entry: linux_compat.entry,
            stack: linux_compat.stack_top,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            creation_root: linux_compat.root.root(),
            ..crate::proc::ProcEntry::new()
        },
        crate::proc::ProcEntry {
            entry: orchestrator.entry,
            stack: orchestrator.stack_top,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            creation_root: orchestrator.root.root(),
            ..crate::proc::ProcEntry::new()
        },
    ];
    let orchestrator_root = orchestrator.root.root();
    drop(allocator_guard);
    let prepared = unsafe {
        crate::proc::prepare_x86_initial_generation_pair_commit_exact_v1(
            endpoint_role_full_pids,
            [linux_compat.root, orchestrator.root],
            [linux_compat.res_claims, orchestrator.res_claims],
            entries,
            endpoint_plan,
            endpoint_allocations,
            bootinfo_layout,
            [
                crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoMetadataV1::new(
                    crate::arch::x86_64::usermode::BOOTINFO_UVA,
                    bootinfo_draft.len(),
                    physical_memory_offset,
                ),
                crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoMetadataV1::new(
                    crate::arch::x86_64::usermode::BOOTINFO_UVA,
                    bootinfo_draft.len(),
                    physical_memory_offset,
                ),
            ],
            physical_memory_offset,
            selector,
        )
    }
    .unwrap_or_else(|reject| {
        let reason = reject.reason();
        core::mem::forget(reject);
        panic!("x86 initial-pair preparation failed: {reason:?}");
    });
    let resident = match crate::proc::reserve_x86_initial_generation_pair_resident_exact_v1(
        prepared.identities(),
    ) {
        Ok(resident) => resident,
        Err(_) => {
            core::mem::forget(prepared);
            panic!("x86 initial-pair resident slot reservation failed")
        }
    };
    let installed = match crate::proc::commit_and_activate_x86_initial_generation_pair_exact_v1(
        prepared, resident,
    ) {
        crate::proc::X86InitialGenerationPairResidentInstallOutcomeV1::Published(installed) => {
            installed
        }
        crate::proc::X86InitialGenerationPairResidentInstallOutcomeV1::RolledBack(rolled_back) => {
            core::mem::forget(rolled_back);
            panic!("x86 initial-pair selector lost; retry and scalar fallback are forbidden");
        }
    };
    if installed.identities().map(|identity| identity.full_pid()) != endpoint_role_full_pids {
        panic!("x86 initial-pair publication identity drift");
    }
    let prepared_current = crate::arch::x86_64::execution::prepare_current_publication_v1(
        None,
        orchestrator_pid,
        orchestrator_root,
    )
    .unwrap_or_else(|_| panic!("x86 initial-pair boot dispatch preparation failed"));
    x86_64::instructions::interrupts::disable();
    let _current_publication = prepared_current
        .commit_for_no_return()
        .unwrap_or_else(|_| panic!("x86 initial-pair CR3 publication failed"));
    unsafe {
        enter_user_mode_after_initial_pair_resident_install_v1(entries[1].entry, entries[1].stack)
    }
}

/// ユーザモードのテスト用関数
pub fn start_user_mode_test() -> ! {
    if cfg!(feature = "include-linux-compat") {
        unsafe { start_initial_lifecycle_pair_exact_v1() }
    }

    serial_println!("[DEBUG] Starting user mode test");
    serial_println!("[BOOTDBG] user mode test entry");

    // orchestratorosが埋め込まれていない場合は警告を出して無限ループ
    if USER_PROGRAM.len() < 64 {
        serial_println!("[WARNING] orchestratoros binary not embedded, skipping user mode test");
        serial_println!(
            "[INFO] To include orchestratoros, build with --features include-displayos"
        );
        crate::stop::kernel_stop(
            abi::stop_record::StopClass::BootReject,
            crate::stop::BootStopReason::UserProgramMissing,
            &[],
        );
    }
    serial_println!(
        "[BOOTDBG] user program embedded bytes={}",
        USER_PROGRAM.len()
    );

    // ブートローダから物理メモリオフセットを取得
    let boot_info = crate::BOOT_INFO.get().expect("BOOT_INFO not initialized");
    let physical_memory_offset = VirtAddr::new(boot_info.physical_memory_offset);

    unsafe {
        let _stack_size_pages = 5;

        // ---------------- ユーザ空間分離: 子PML4を作成 ----------------
        use crate::arch::x86_64::paging::active_level_4_table;
        use x86_64::structures::paging::{OffsetPageTable, PageTable};

        // 新しいPML4を1フレーム確保
        let mut unpublished_root = {
            let mut allocator = crate::FRAME_ALLOCATOR.lock();
            crate::arch::x86_64::paging::allocate_unpublished_page_table_root_v1(
                allocator.as_mut().expect("frame allocator not initialized"),
            )
            .expect("failed to allocate frame for child PML4")
        };
        let new_pml4 = unpublished_root.frame();
        let new_pml4_phys = new_pml4.start_address().as_u64();
        let root_generation = unpublished_root.root_generation();
        let mut bootstrap_res_claims = crate::proc::X86UnpublishedResClaimBatchV1::try_new(
            ORCHESTRATOROS_PID,
            new_pml4_phys,
            root_generation,
            BOOTSTRAP_RING_RES_CLAIM_LIMIT,
        )
        .expect("failed to reserve exact bootstrap RES claim batch");
        let page_table_mutation =
            crate::arch::x86_64::paging::acquire_unpublished_page_table_mutation_authority_v1(
                &unpublished_root,
            )
            .expect("failed to acquire unpublished child page-table authority");
        let mut allocator_guard = crate::FRAME_ALLOCATOR.lock();
        let frame_allocator = allocator_guard
            .as_mut()
            .expect("frame allocator not initialized");
        let new_pml4_virt =
            crate::arch::x86_64::paging::phys_to_virt(physical_memory_offset, new_pml4_phys);
        let new_pml4_tab: &mut PageTable = &mut *new_pml4_virt.as_mut_ptr();
        for e in new_pml4_tab.iter_mut() {
            e.set_unused();
        }

        // 親のPML4から「高位半分（カーネル側）」のみ共有する
        // 低位半分（ユーザ側）はすべて未使用にして、ヌル〜低位域の混入を防ぐ
        let active = active_level_4_table(physical_memory_offset);
        for i in 0..256 {
            new_pml4_tab[i].set_unused();
        }
        for i in 256..512 {
            new_pml4_tab[i] = active[i].clone();
        }

        // 例外処理トランポリン実行中にカーネルコード（低位 0x0000_0100_0000_0000… 帯）へ
        // 命令フェッチが発生するため、最低限その PML4 エントリは低位側にも共有する。
        // index = (0x0000_0100_0000_0000 >> 39) & 0x1ff = 2
        new_pml4_tab[2] = active[2].clone();
        // カーネルスタック帯（例: 0x0000_0180_0000_0000…）も参照されるため index=3 も共有
        new_pml4_tab[3] = active[3].clone();

        // さらに、物理メモリ直接マップ（physical_memory_offset）も低位帯に存在するため、
        // その PML4 スロットも子に複製しておく。これにより #PF ハンドラの translate/dump が動く。
        let phys_off_u64 = physical_memory_offset.as_u64();
        let phys_pml4_index = ((phys_off_u64 >> 39) & 0x1ff) as usize;
        new_pml4_tab[phys_pml4_index] = active[phys_pml4_index].clone();
        serial_println!(
            "[BOOTDBG] child pml4 ready phys=0x{:x} phys_off_idx={}",
            new_pml4_phys,
            phys_pml4_index
        );
        boot_dbg!(
            "[DEBUG] Child PML4 share: kernel_low_idx=2, phys_off_idx={} (phys_off=0x{:x})",
            phys_pml4_index,
            phys_off_u64
        );

        // 子PML4を直接操作するマッパを用意（CR3は切り替えない）
        let child_pml4_ptr =
            crate::arch::x86_64::paging::phys_to_virt(physical_memory_offset, new_pml4_phys)
                .as_mut_ptr::<PageTable>();
        let mut child_mapper = OffsetPageTable::new(&mut *child_pml4_ptr, physical_memory_offset);

        // ELFを読み込む仮想アドレスのベースを決める
        let base_virt: u64 = 0x0040_0000; // プログラムは0x40_0000から
        boot_dbg!(
            "[DEBUG] Loading user program at base address: 0x{:x}",
            base_virt
        );

        // ELFローダでロードしてエントリポイントを取得
        let entry = load_elf(
            USER_PROGRAM,
            base_virt,
            physical_memory_offset,
            &page_table_mutation,
            new_pml4_phys,
            &mut child_mapper,
            &mut unpublished_root,
            frame_allocator,
        )
        .expect("[ERROR] Failed to load ELF file");
        serial_println!(
            "[BOOTDBG] load_elf ok entry=0x{:x} base=0x{:x}",
            entry.as_u64(),
            base_virt
        );

        // ユーザスタックは canonical-low の最上部付近に確保
        // 0x0000_7FFF_F000_0000 から下向きに十分なサイズを確保
        // 以前は 64 KiB (=16 pages) だったが、ページ境界直上への一時書き込みで PF が発生していたため
        // 1 MiB (=256 pages) に拡張して余裕を持たせる
        let user_stack_base: u64 = 0x7FFF_F000_0000;
        let stack_size_pages = 256; // 1 MiB

        // スタックアドレスの妥当性チェック（canonical-low 範囲かどうか）
        let stack_end = user_stack_base + (stack_size_pages * 4096) as u64;
        if (user_stack_base & 0xFFFF_8000_0000_0000u64) != 0
            || (stack_end & 0xFFFF_8000_0000_0000u64) != 0
        {
            serial_println!(
                "[ERROR] User stack range not in canonical-low: base=0x{:x}, end=0x{:x}",
                user_stack_base,
                stack_end
            );
            panic!("Invalid user stack range - not in canonical-low");
        }

        boot_dbg!("[DEBUG] User stack base: 0x{:x}", user_stack_base);
        let stack_page_start =
            Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(user_stack_base));
        let stack_page_end = stack_page_start + (stack_size_pages - 1) as u64;

        // スタックトップは先頭 + ページサイズだが、そのまま渡すと
        // プロローグの一時書き込みなどで上端境界に触れてPFを起こしやすい。
        // そこで 64KiB のヘッドルームを確保して RSP を下げて渡す（余裕拡大）。
        let mapped_top = stack_page_end.start_address().as_u64() + 4096;
        let user_rsp = (mapped_top - 0x10000) & !0xFu64; // 16B アライン保持（64KiBオフセット）
        let stack_top = VirtAddr::new_truncate(user_rsp);
        serial_println!(
            "[BOOTDBG] stack mapped base=0x{:x} top=0x{:x}",
            user_stack_base,
            user_rsp
        );

        // スタックガードページを設定（スタックオーバーフロー検出用）
        let guard_page = stack_page_start - 1;
        let guard_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let _guard_mapping = unpublished_root
            .map_construction_data_page_v1(
                frame_allocator,
                paging::UnpublishedFrameClassV1::UserData,
                &page_table_mutation,
                new_pml4_phys,
                guard_page,
                guard_flags,
                &mut child_mapper,
            )
            .expect("failed to map guard page");

        let stack_flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE; // スタックは実行不可にしておく

        boot_dbg!(
            "[DEBUG] Mapping user stack pages: base=0x{:x} pages={}",
            user_stack_base,
            stack_size_pages
        );

        for i in 0..stack_size_pages {
            let page = stack_page_start + i as u64;
            let _stack_mapping = unpublished_root
                .map_construction_data_page_v1(
                    frame_allocator,
                    paging::UnpublishedFrameClassV1::UserData,
                    &page_table_mutation,
                    new_pml4_phys,
                    page,
                    stack_flags,
                    &mut child_mapper,
                )
                .expect("failed to map user stack page");
        }

        // VGA バッファはカーネルでは公開しない。ユーザランドが Capability + exo_page_map()
        // により必要に応じてマッピングする。

        // -----------------------------------------------------------------
        // BootInfo KVA ベースを保持（cap_count 更新などで再利用）
        // BootInfo 構造体をユーザ空間に用意して引き渡す
        // -----------------------------------------------------------------
        // Use unified fixed UVA to match kernel/user ABI
        let bootinfo_addr: u64 = crate::arch::x86_64::usermode::BOOTINFO_UVA;
        let bi_page = Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(bootinfo_addr));
        let bi_init_flags =
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
        // 先頭ページは物理フレームを保持しておく（後でPTE破損時に再マップできるように）
        let _bootinfo_mapping = unpublished_root
            .map_construction_data_page_v1(
                frame_allocator,
                paging::UnpublishedFrameClassV1::BootInfoData,
                &page_table_mutation,
                new_pml4_phys,
                bi_page,
                bi_init_flags,
                &mut child_mapper,
            )
            .expect("failed to map BootInfo page");

        // BootInfo 本体を初期化（子PML4のUVAに対しては必ず物理変換してKVA経由で書く）

        // cap_count は 0 とし、後続に BootFbInfo を直接配置
        let (total_mem_bytes, low_mem_limit) = {
            let mut total = 0u64;
            let mut low_end = 0u64;
            for region in boot_info.memory_regions.iter() {
                if region.kind == MemoryRegionKind::Usable {
                    let len = region.end.saturating_sub(region.start);
                    total = total.saturating_add(len);
                    if region.start < 0x1_0000_0000 {
                        let capped_end = core::cmp::min(region.end, 0x1_0000_0000);
                        if capped_end > low_end {
                            low_end = capped_end;
                        }
                    }
                }
            }
            (total, low_end)
        };
        let dma_mem_limit = if low_mem_limit != 0 {
            low_mem_limit
        } else {
            total_mem_bytes
        };
        serial_println!(
            "[DEBUG] memory summary: total_bytes=0x{:x} low_limit=0x{:x}",
            total_mem_bytes,
            dma_mem_limit
        );

        let bi_ptr_kva =
            kva_of_addr_at(new_pml4_phys, physical_memory_offset, bootinfo_addr) as *mut u8;
        if bi_ptr_kva.is_null() {
            panic!("[ERROR] BootInfo UVA not mapped in child (init)");
        }
        boot_dbg!(
            "[DEBUG] BootInfo init: UVA=0x{:x} -> KVA={:p}",
            bootinfo_addr,
            bi_ptr_kva
        );

        // A framebuffer is projected only from an exact translated physical
        // range. No fixed-address or VGA compatibility fallback is accepted.
        let mut fb_width: u32 = 0;
        let mut fb_height: u32 = 0;
        let mut fb_pitch: u32 = 0;
        let mut fb_bpp: u32 = 0;
        let mut base_pfn: u64 = 0;
        let mut fb_page_cnt: u32 = 0;

        // カーネルが Graphics Framebuffer を初期化済みならそれを優先
        boot_dbg!("[DEBUG] Checking framebuffer logger availability...");
        if let Some(logger) = &mut *crate::drivers::framebuffer_logger::FB_LOGGER.lock() {
            boot_dbg!("[DEBUG] Framebuffer logger found, extracting info...");
            let info = logger.get_info();

            // Graphics Framebuffer 情報を BootInfo へそのまま入れる
            fb_width = info.width as u32;
            fb_height = info.height as u32;
            // stride はピクセル数なので、バイト単位のピッチに変換する
            fb_pitch = (info.stride * info.bytes_per_pixel) as u32;
            fb_bpp = (info.bytes_per_pixel as u32) * 8;

            boot_dbg!(
                "[DEBUG] FB info: {}x{}, pitch={}, bpp={}",
                fb_width,
                fb_height,
                fb_pitch,
                fb_bpp
            );

            // Compute the exact PFN/range before crossing the 28-bit ResId
            // boundary. Truncation and guessed physical addresses are denied.
            let fb_buf_ptr = logger.get_framebuffer_mut().buffer_mut().as_mut_ptr() as u64;
            boot_dbg!("[DEBUG] FB virtual address: 0x{:x}", fb_buf_ptr);

            if let Some(phys) = crate::arch::x86_64::paging::translate_addr(
                x86_64::VirtAddr::new_truncate(fb_buf_ptr),
                physical_memory_offset,
            ) {
                let phys_start = phys.as_u64();
                let len_bytes = info.byte_len;
                if let Some(exact_range) =
                    checked_bootinfo_framebuffer_pfn_range_v2(phys_start, len_bytes)
                {
                    base_pfn = u64::from(exact_range.base_pfn());
                    fb_page_cnt = exact_range.page_count();
                    serial_println!(
                        "[DEBUG] FB physical: 0x{:x}, base_pfn=0x{:x}, page_cnt={}",
                        phys_start,
                        base_pfn,
                        fb_page_cnt
                    );
                }
                if fb_page_cnt == 0 {
                    serial_println!(
                        "[WARN] framebuffer range rejected before ResId construction phys=0x{:x} len=0x{:x}",
                        phys_start,
                        len_bytes
                    );
                    fb_width = 0;
                    fb_height = 0;
                    fb_pitch = 0;
                    fb_bpp = 0;
                }
            } else {
                serial_println!(
                    "[WARN] framebuffer translation unavailable; projection remains empty"
                );
                fb_width = 0;
                fb_height = 0;
                fb_pitch = 0;
                fb_bpp = 0;
            }
        } else {
            serial_println!("[DEBUG] No framebuffer logger found; projection remains empty");
        }

        // -----------------------------------------------------------------
        // Framebuffer PFN を ResTable に登録（cap MAC v0.2 の fail-closed 前提）
        // -----------------------------------------------------------------
        if fb_page_cnt > 0 {
            for offset in 0..fb_page_cnt {
                let pfn = base_pfn
                    .checked_add(u64::from(offset))
                    .expect("validated framebuffer PFN range overflowed");
                let res = checked_pfn_res_v2(pfn)
                    .expect("validated framebuffer PFN escaped exact ResId domain");
                match RES_TABLE.claim(res, ORCHESTRATOROS_PID) {
                    Ok(()) => {}
                    Err(ClaimError::Conflict(owner)) if owner == ORCHESTRATOROS_PID => {}
                    Err(err) => {
                        serial_println!(
                            "[ERROR] framebuffer bootstrap claim failed res=0x{:08x} pfn=0x{:x} err={:?}",
                            res.0,
                            pfn,
                            err
                        );
                        panic!("framebuffer claim failed");
                    }
                }
            }
        }

        // -----------------------------------------------------------------
        // Capability 配列の準備（フレームバッファ + VirtIO など追加資源）
        // -----------------------------------------------------------------

        use core::mem::size_of;

        let cap_entry_size = size_of::<Capability>();
        let fbinfo_size = size_of::<BootFbInfo>();

        let mut extra_caps: Vec<ExtraCapEntry> = Vec::new();
        extra_caps.reserve(MAX_EXTRA_CAPS + SPAWN_RING_PAGES.saturating_mul(2));
        // Device-specific DMA pools, transport placement and service grants
        // are intentionally absent. They are OrchestratorOS policy and must be
        // created by an explicit endpoint + domain + binding transaction.
        let diag_ring_extra_offset = extra_caps.len();
        let mut diag_ring_pages = 0usize;
        let diag_ring_pfn = reserve_orchestrator_boot_pages_v2(
            &mut extra_caps,
            &mut unpublished_root,
            &mut bootstrap_res_claims,
            frame_allocator,
            Rights::R | Rights::W | Rights::D | Rights::S,
            DIAG_RING_PAGES,
        );
        if diag_ring_pfn.is_none() {
            serial_println!(
                "[WARN] Failed to reserve pages for DiagnosticsOS ring (pages={})",
                DIAG_RING_PAGES
            );
        } else {
            diag_ring_pages = DIAG_RING_PAGES;
        }

        let log_ring_extra_offset = extra_caps.len();
        let mut log_ring_pages = 0usize;
        let log_ring_pfn = reserve_orchestrator_boot_pages_v2(
            &mut extra_caps,
            &mut unpublished_root,
            &mut bootstrap_res_claims,
            frame_allocator,
            Rights::R | Rights::W | Rights::D | Rights::S,
            LOG_RING_PAGES,
        );
        if log_ring_pfn.is_none() {
            serial_println!(
                "[WARN] Failed to reserve pages for Log mesh ring (pages={})",
                LOG_RING_PAGES
            );
        } else {
            log_ring_pages = LOG_RING_PAGES;
        }
        let spawn_req_extra_offset = extra_caps.len();
        let mut spawn_req_pages = 0usize;
        let spawn_req_pfn = reserve_orchestrator_boot_pages_v2(
            &mut extra_caps,
            &mut unpublished_root,
            &mut bootstrap_res_claims,
            frame_allocator,
            Rights::R | Rights::W | Rights::D | Rights::S,
            SPAWN_RING_PAGES,
        );
        if spawn_req_pfn.is_none() {
            serial_println!(
                "[WARN] Failed to reserve pages for Spawn req ring (pages={})",
                SPAWN_RING_PAGES
            );
        } else {
            spawn_req_pages = SPAWN_RING_PAGES;
        }
        let spawn_resp_extra_offset = extra_caps.len();
        let mut spawn_resp_pages = 0usize;
        let spawn_resp_pfn = reserve_orchestrator_boot_pages_v2(
            &mut extra_caps,
            &mut unpublished_root,
            &mut bootstrap_res_claims,
            frame_allocator,
            Rights::R | Rights::W | Rights::D | Rights::S,
            SPAWN_RING_PAGES,
        );
        if spawn_resp_pfn.is_none() {
            serial_println!(
                "[WARN] Failed to reserve pages for Spawn resp ring (pages={})",
                SPAWN_RING_PAGES
            );
        } else {
            spawn_resp_pages = SPAWN_RING_PAGES;
        }
        let inventory =
            observe_pci_inventory_v2().unwrap_or_else(|error| pci_inventory_fail_stop_v2(error));
        serial_println!(
            "[K-PCI] opaque inventory only devices={} activation={:?} role=diagnostic_fallback acceptance_eligible={} release_proof=0",
            inventory.device_count,
            inventory.activation_state,
            u8::from(inventory.acceptance_eligible)
        );

        let cap_total = fb_page_cnt as usize + extra_caps.len();
        let mut boot_cap_tokens: Vec<Capability> = Vec::with_capacity(cap_total);
        for index in 0..fb_page_cnt {
            let pfn = base_pfn
                .checked_add(u64::from(index))
                .expect("validated framebuffer PFN range overflowed");
            let res = checked_pfn_res_v2(pfn)
                .expect("validated framebuffer PFN escaped exact ResId domain");
            let rights = (Rights::R | Rights::W | Rights::M | Rights::D).bits();
            boot_cap_tokens.push(Capability {
                res_id: res.0,
                rights,
                mac: cap::make_mac(res.0, rights),
            });
        }
        for entry in extra_caps.iter().copied() {
            boot_cap_tokens.push(Capability {
                res_id: entry.res.0,
                rights: entry.rights,
                mac: cap::make_mac(entry.res.0, entry.rights),
            });
        }
        if boot_cap_tokens.len() != cap_total {
            panic!("BootInfo capability projection length mismatch");
        }
        let feature_bits =
            abi::version::exo_abi_feature_words_for_arch(abi::version::EXO_ABI_ARCH_X86_64);
        let header_len =
            (size_of::<ExoAbiHeaderV1>() + feature_bits.len() * size_of::<u64>()) as u16;
        let cap_payload_len = cap_total * cap_entry_size;
        let mem_payload_len = core::mem::size_of::<u64>();
        // The record payload and its embedded total length share one canonical
        // parser-compatible empty-header value.
        let virtio_header_struct = empty_boot_virtio_header_v2();
        let virtio_payload_len = usize::try_from(virtio_header_struct.total_length)
            .expect("BootVirtio total length does not fit host usize");
        let fb_payload_len = fbinfo_size;
        let range_payload_len = core::mem::size_of::<BootCapRangeV1>();
        let spawn_ring_payload_len = core::mem::size_of::<BootSpawnRingCapsV1>();
        let acpi_rsdp_payload_len = core::mem::size_of::<BootAcpiRsdpV1>();
        let acpi_table_entry_len = core::mem::size_of::<BootAcpiTableEntryV1>();
        let acpi_rsdp_phys = boot_info.rsdp_addr;
        let acpi_tables = acpi_rsdp_phys.and_then(|rsdp| collect_acpi_table_entries(rsdp));
        let telemetry_cap_offset = if diag_ring_pages > 0 {
            fb_page_cnt.saturating_add(diag_ring_extra_offset as u32) as u32
        } else {
            0
        };
        let telemetry_cap_count = diag_ring_pages as u32;
        let log_ring_cap_offset = if log_ring_pages > 0 {
            fb_page_cnt.saturating_add(log_ring_extra_offset as u32) as u32
        } else {
            0
        };
        let log_ring_cap_count = log_ring_pages as u32;
        let spawn_ring_ready = spawn_req_pages > 0 && spawn_resp_pages > 0;
        let spawn_req_cap_offset = if spawn_ring_ready {
            fb_page_cnt.saturating_add(spawn_req_extra_offset as u32) as u32
        } else {
            0
        };
        let spawn_req_cap_count = if spawn_ring_ready {
            spawn_req_pages as u32
        } else {
            0
        };
        let spawn_resp_cap_offset = if spawn_ring_ready {
            fb_page_cnt.saturating_add(spawn_resp_extra_offset as u32) as u32
        } else {
            0
        };
        let spawn_resp_cap_count = if spawn_ring_ready {
            spawn_resp_pages as u32
        } else {
            0
        };
        let record_total_len = |payload_len: usize| -> usize {
            align_up(
                core::mem::size_of::<BootRecordHeader>() + payload_len,
                BOOTINFO_ALIGN,
            )
        };
        let mut total_size = header_len as usize;
        total_size += record_total_len(cap_payload_len);
        total_size += record_total_len(mem_payload_len);
        total_size += record_total_len(virtio_payload_len);
        total_size += record_total_len(fb_payload_len);
        if telemetry_cap_count > 0 {
            total_size += record_total_len(range_payload_len);
        }
        if log_ring_cap_count > 0 {
            total_size += record_total_len(range_payload_len);
        }
        if spawn_ring_ready {
            total_size += record_total_len(spawn_ring_payload_len);
        }
        if acpi_rsdp_phys.is_some() {
            total_size += record_total_len(acpi_rsdp_payload_len);
        }
        if let Some(tables) = acpi_tables.as_ref() {
            if !tables.is_empty() {
                total_size += record_total_len(tables.len() * acpi_table_entry_len);
            }
        }
        total_size += record_total_len(0);
        let pages_needed = ((total_size + 0xFFF) >> 12) as u64;

        // 既に 1 ページは map 済み。追加で必要なページを map
        for p in 1..pages_needed {
            let page = bi_page + p;
            let _bootinfo_extra_mapping = unpublished_root
                .map_construction_data_page_v1(
                    frame_allocator,
                    paging::UnpublishedFrameClassV1::BootInfoData,
                    &page_table_mutation,
                    new_pml4_phys,
                    page,
                    bi_init_flags,
                    &mut child_mapper,
                )
                .expect("map BootInfo extra page");
        }

        // Map sanity: verify every BootInfo page is resolvable via child page tables.
        {
            use crate::arch::x86_64::paging::translate_addr_at;
            use x86_64::{PhysAddr, VirtAddr as V};
            let phys_off = physical_memory_offset;
            for p in 0..pages_needed {
                let va = V::new_truncate(bootinfo_addr + (p << 12));
                let ok = translate_addr_at(PhysAddr::new(new_pml4_phys), va, phys_off).is_some();
                if !ok {
                    serial_println!(
                        "[ERROR] BootInfo page not mapped: p={} va=0x{:x}",
                        p,
                        va.as_u64()
                    );
                    panic!("BootInfo mapping incomplete");
                }
            }
        }

        let write_bytes_to_child = |dst_uva: u64, bytes: &[u8]| {
            use crate::arch::x86_64::paging::{
                ensure_present_leaf_at, phys_to_virt, translate_addr_at,
            };
            use x86_64::{PhysAddr, VirtAddr as V};
            let mut written = 0usize;
            while written < bytes.len() {
                let addr = dst_uva + written as u64;
                let page0 = addr & !0xfffu64;
                let off0 = (addr & 0xfffu64) as usize;
                let _ = ensure_present_leaf_at(
                    &page_table_mutation,
                    PhysAddr::new(new_pml4_phys),
                    V::new_truncate(page0),
                    physical_memory_offset,
                );
                let pa0 = match translate_addr_at(
                    PhysAddr::new(new_pml4_phys),
                    V::new_truncate(page0),
                    physical_memory_offset,
                ) {
                    Some(pa) => pa.as_u64() & !0xfffu64,
                    None => panic!("[ERROR] BootInfo write: unmapped uva=0x{:x}", page0),
                };
                let kva0 = phys_to_virt(physical_memory_offset, pa0).as_u64() as usize;
                let chunk = core::cmp::min(bytes.len() - written, 4096 - off0);
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add(written),
                    (kva0 + off0) as *mut u8,
                    chunk,
                );
                written += chunk;
            }
        };

        let zero_chunk = [0u8; 256];
        let mut cleared = 0usize;
        while cleared < total_size {
            let chunk = core::cmp::min(zero_chunk.len(), total_size - cleared);
            write_bytes_to_child(bootinfo_addr + cleared as u64, &zero_chunk[..chunk]);
            cleared += chunk;
        }

        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len,
            arch_id: abi::version::EXO_ABI_ARCH_X86_64,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv: abi::version::EXO_ABI_CALLCONV_SYSV64,
            feature_bits_len: feature_bits.len() as u16,
            reserved0: 0,
            bootinfo_len: total_size as u32,
        };
        let header_bytes = core::slice::from_raw_parts(
            (&header as *const ExoAbiHeaderV1).cast::<u8>(),
            core::mem::size_of::<ExoAbiHeaderV1>(),
        );
        write_bytes_to_child(bootinfo_addr, header_bytes);
        let feature_bytes = core::slice::from_raw_parts(
            feature_bits.as_ptr() as *const u8,
            feature_bits.len() * core::mem::size_of::<u64>(),
        );
        write_bytes_to_child(
            bootinfo_addr + core::mem::size_of::<ExoAbiHeaderV1>() as u64,
            feature_bytes,
        );

        let mut record_cursor = bootinfo_addr + header_len as u64;
        let mut write_record_header = |record_type: u16, version: u16, payload_len: usize| -> u64 {
            let header = BootRecordHeader {
                record_type,
                version,
                len: payload_len as u32,
            };
            let header_bytes = core::slice::from_raw_parts(
                (&header as *const BootRecordHeader).cast::<u8>(),
                core::mem::size_of::<BootRecordHeader>(),
            );
            write_bytes_to_child(record_cursor, header_bytes);
            let payload_uva = record_cursor + core::mem::size_of::<BootRecordHeader>() as u64;
            let advance = record_total_len(payload_len) as u64;
            record_cursor = record_cursor.wrapping_add(advance);
            payload_uva
        };

        let cap_payload_uva =
            write_record_header(BOOTREC_CAP_ARRAY, BOOTREC_VERSION_V1, cap_payload_len);
        let mem_payload_uva =
            write_record_header(BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, mem_payload_len);
        let virtio_payload_uva =
            write_record_header(BOOTREC_VIRTIO, BOOTREC_VERSION_V1, virtio_payload_len);
        let fb_payload_uva = write_record_header(BOOTREC_FB, BOOTREC_VERSION_V1, fb_payload_len);
        let telemetry_payload_uva = if telemetry_cap_count > 0 {
            Some(write_record_header(
                BOOTREC_TELEMETRY_RING_CAPS,
                BOOTREC_VERSION_V1,
                range_payload_len,
            ))
        } else {
            None
        };
        let log_ring_payload_uva = if log_ring_cap_count > 0 {
            Some(write_record_header(
                BOOTREC_LOG_RING_CAPS,
                BOOTREC_VERSION_V1,
                range_payload_len,
            ))
        } else {
            None
        };
        let spawn_ring_payload_uva = if spawn_ring_ready {
            Some(write_record_header(
                BOOTREC_SPAWN_RING_CAPS,
                BOOTREC_VERSION_V1,
                spawn_ring_payload_len,
            ))
        } else {
            None
        };
        let acpi_rsdp_payload_uva = if acpi_rsdp_phys.is_some() {
            Some(write_record_header(
                BOOTREC_ACPI_RSDP,
                BOOTREC_VERSION_V1,
                acpi_rsdp_payload_len,
            ))
        } else {
            None
        };
        let acpi_tables_payload_uva = if let Some(tables) = acpi_tables.as_ref() {
            if tables.is_empty() {
                None
            } else {
                Some(write_record_header(
                    BOOTREC_ACPI_TABLES,
                    BOOTREC_VERSION_V1,
                    tables.len() * acpi_table_entry_len,
                ))
            }
        } else {
            None
        };
        let _end_payload_uva = write_record_header(BOOTREC_END, BOOTREC_VERSION_V1, 0);

        let virtio_header_uva = virtio_payload_uva;
        let fbinfo_uva = fb_payload_uva;

        serial_println!(
            "[DEBUG] BootInfo layout: base=0x{:x} header_len={} bootinfo_len=0x{:x} caps=0x{:x} virtio=0x{:x} fb=0x{:x} pages_needed={}",
            bootinfo_addr,
            header_len,
            total_size,
            cap_payload_uva,
            virtio_payload_uva,
            fb_payload_uva,
            pages_needed
        );
        if let Some(rsdp) = acpi_rsdp_phys {
            let table_count = acpi_tables.as_ref().map(|t| t.len()).unwrap_or(0);
            serial_println!("[BOOTCHK] acpi rsdp=0x{:x} tables={}", rsdp, table_count);
        }

        // Write mem_total record
        write_bytes_to_child(mem_payload_uva, &dma_mem_limit.to_le_bytes());

        // Bootstrap ring ranges remain separate typed records owned by the
        // initial OrchestratorOS image.
        if let Some(uva) = telemetry_payload_uva {
            let range = BootCapRangeV1 {
                offset: telemetry_cap_offset,
                count: telemetry_cap_count,
            };
            let bytes = core::slice::from_raw_parts(
                (&range as *const BootCapRangeV1).cast::<u8>(),
                core::mem::size_of::<BootCapRangeV1>(),
            );
            write_bytes_to_child(uva, bytes);
        }
        if let Some(uva) = log_ring_payload_uva {
            let range = BootCapRangeV1 {
                offset: log_ring_cap_offset,
                count: log_ring_cap_count,
            };
            let bytes = core::slice::from_raw_parts(
                (&range as *const BootCapRangeV1).cast::<u8>(),
                core::mem::size_of::<BootCapRangeV1>(),
            );
            write_bytes_to_child(uva, bytes);
        }
        if let Some(uva) = spawn_ring_payload_uva {
            let caps = BootSpawnRingCapsV1 {
                req: BootCapRangeV1 {
                    offset: spawn_req_cap_offset,
                    count: spawn_req_cap_count,
                },
                resp: BootCapRangeV1 {
                    offset: spawn_resp_cap_offset,
                    count: spawn_resp_cap_count,
                },
            };
            let bytes = core::slice::from_raw_parts(
                (&caps as *const BootSpawnRingCapsV1).cast::<u8>(),
                core::mem::size_of::<BootSpawnRingCapsV1>(),
            );
            write_bytes_to_child(uva, bytes);
        }
        if let Some(uva) = acpi_rsdp_payload_uva {
            let rsdp = BootAcpiRsdpV1 {
                rsdp_phys: acpi_rsdp_phys.unwrap_or(0),
            };
            let bytes = core::slice::from_raw_parts(
                (&rsdp as *const BootAcpiRsdpV1).cast::<u8>(),
                core::mem::size_of::<BootAcpiRsdpV1>(),
            );
            write_bytes_to_child(uva, bytes);
        }
        if let Some(uva) = acpi_tables_payload_uva {
            if let Some(tables) = acpi_tables.as_ref() {
                let bytes = core::slice::from_raw_parts(
                    tables.as_ptr() as *const u8,
                    tables.len() * core::mem::size_of::<BootAcpiTableEntryV1>(),
                );
                write_bytes_to_child(uva, bytes);
            }
        }

        // Capability を連続配列として厳密に詰めて書く（ページ境界跨ぎ対応）
        {
            use crate::arch::x86_64::paging::{
                ensure_present_leaf_at, phys_to_virt, translate_addr_at,
            };
            use x86_64::{PhysAddr, VirtAddr as V};
            for idx in 0..cap_total {
                let cap_uva = cap_payload_uva + (idx as u64) * (cap_entry_size as u64);
                let page0 = cap_uva & !0xfffu64;
                let off0 = (cap_uva & 0xfffu64) as usize;
                // ensure both pages present as needed
                let _ = ensure_present_leaf_at(
                    &page_table_mutation,
                    PhysAddr::new(new_pml4_phys),
                    V::new_truncate(page0),
                    physical_memory_offset,
                );
                let pa0 = match translate_addr_at(
                    PhysAddr::new(new_pml4_phys),
                    V::new_truncate(page0),
                    physical_memory_offset,
                ) {
                    Some(pa) => pa.as_u64() & !0xfffu64,
                    None => panic!("[ERROR] cap page0 unmapped at uva=0x{:x}", page0),
                };
                let kva0 = phys_to_virt(physical_memory_offset, pa0).as_u64() as usize;
                let first_len = core::cmp::min(cap_entry_size, 4096 - off0);
                let token = boot_cap_tokens[idx];
                let res_id = ResId(token.res_id);
                let rights_bits = token.rights;
                // build bytes to write
                let mut buf = [0u8; 16];
                buf[0..4].copy_from_slice(&res_id.0.to_le_bytes());
                buf[4..8].copy_from_slice(&rights_bits.to_le_bytes());
                buf[8..16].copy_from_slice(&token.mac.to_le_bytes());
                core::ptr::copy_nonoverlapping(buf.as_ptr(), (kva0 + off0) as *mut u8, first_len);
                if first_len < cap_entry_size {
                    // write remaining into next page head
                    let page1 = page0 + 4096;
                    let _ = ensure_present_leaf_at(
                        &page_table_mutation,
                        PhysAddr::new(new_pml4_phys),
                        V::new_truncate(page1),
                        physical_memory_offset,
                    );
                    let pa1 = match translate_addr_at(
                        PhysAddr::new(new_pml4_phys),
                        V::new_truncate(page1),
                        physical_memory_offset,
                    ) {
                        Some(pa) => pa.as_u64() & !0xfffu64,
                        None => panic!("[ERROR] cap page1 unmapped at uva=0x{:x}", page1),
                    };
                    let kva1 = phys_to_virt(physical_memory_offset, pa1).as_u64() as usize;
                    let remain = cap_entry_size - first_len;
                    core::ptr::copy_nonoverlapping(
                        buf.as_ptr().add(first_len),
                        kva1 as *mut u8,
                        remain,
                    );
                }
                if idx < 3 || (idx + 3) >= cap_total || (idx >= 252 && idx <= 258) {
                    serial_println!(
                        "[DEBUG] cap[{}]: type=0x{:x} payload=0x{:x} rights=0x{:x} UVA=0x{:x} page0=0x{:x} off0=0x{:x} first_len={}",
                        idx,
                        res_id.ty(),
                        res_id.payload(),
                        rights_bits,
                        cap_uva,
                        page0,
                        off0,
                        first_len
                    );
                }
            }
        }

        let header_ptr = kva_of_addr_at(new_pml4_phys, physical_memory_offset, virtio_header_uva)
            as *mut BootVirtioHeader;
        if header_ptr.is_null() {
            panic!("[ERROR] BootVirtio header UVA not mapped in child");
        }
        core::ptr::write(header_ptr, virtio_header_struct);
        // BootFbInfo を TLV payload に配置
        let fb_last_byte = bootinfo_addr + total_size as u64;
        // 範囲検査：BootInfo領域に収まっているか
        let fbinfo_end = fbinfo_uva + core::mem::size_of::<BootFbInfo>() as u64;
        if fbinfo_end > fb_last_byte {
            serial_println!(
                "[ERROR] BootFbInfo spills out of BootInfo mapping: end=0x{:x} last=0x{:x}",
                fbinfo_end,
                fb_last_byte
            );
            panic!("BootFbInfo out of range");
        }
        let fb_range_cap = if fb_page_cnt > 0 {
            let res = checked_pfn_res_v2(base_pfn)
                .expect("validated framebuffer PFN escaped exact ResId domain");
            let rights_bits = (Rights::R | Rights::W | Rights::M | Rights::D).bits();
            BootCapability {
                res_id: res.0,
                rights: rights_bits,
                mac: cap::make_mac(res.0, rights_bits),
            }
        } else {
            BootCapability::default()
        };
        let fb_info = BootFbInfo {
            width: fb_width,
            height: fb_height,
            pitch: fb_pitch,
            bpp: fb_bpp,
            fb_range_cap,
        };
        let fb_bytes = core::slice::from_raw_parts(
            (&fb_info as *const BootFbInfo).cast::<u8>(),
            core::mem::size_of::<BootFbInfo>(),
        );
        write_bytes_to_child(fbinfo_uva, fb_bytes);

        serial_println!(
            "[DEBUG] BootFbInfo created: {}x{}, pitch={}, bpp={}, caps={}",
            fb_width,
            fb_height,
            fb_pitch,
            fb_bpp,
            cap_total
        );
        serial_println!("[BOOTDBG] BootFbInfo structure written");

        // --- 最小ユーザスタック (argv/envp/auxv) を構築 ---
        let mut final_stack_top = stack_top;
        {
            use crate::arch::x86_64::usermode::stack::build_initial_stack;
            // argc=1, argv[0]="orchestratoros" 相当、envpは空
            let argv = ["orchestratoros"];
            let env: [&str; 0] = [];
            match build_initial_stack(new_pml4_phys, physical_memory_offset, user_rsp, &argv, &env)
            {
                Ok(new_rsp) => {
                    serial_println!(
                        "[DEBUG] Built initial user stack: old_rsp=0x{:x} new_rsp=0x{:x}",
                        user_rsp,
                        new_rsp
                    );
                    final_stack_top = x86_64::VirtAddr::new_truncate(new_rsp);
                }
                Err(_) => {
                    serial_println!(
                        "[WARN] Initial user stack build failed; continuing with empty stack"
                    );
                }
            }
            serial_println!(
                "[BOOTDBG] initial user stack prepared top=0x{:x}",
                final_stack_top.as_u64()
            );
        }

        // BootInfo publication is visibility-last: finish every content write,
        // bind the exact content digest while the unpublished writer is held,
        // and consume that writer into an exact 4 KiB RO+NX leaf transition.
        drop(child_mapper);
        let bootinfo_content_digest =
            crate::arch::x86_64::paging::unpublished_bootinfo_content_digest_v1(
                &page_table_mutation,
                bootinfo_addr,
                total_size,
                physical_memory_offset,
            )
            .expect("complete unpublished BootInfo content must be digestible");
        let bootinfo_page_count =
            u32::try_from(pages_needed).expect("BootInfo page count must fit the seal receipt");
        let unpublished_root = match crate::arch::x86_64::paging::seal_unpublished_bootinfo_exact_v1(
            ORCHESTRATOROS_PID,
            unpublished_root,
            page_table_mutation,
            bootinfo_addr,
            total_size,
            bootinfo_content_digest,
            physical_memory_offset,
            frame_allocator,
        ) {
            Ok(sealed) => sealed,
            Err((error, root)) => {
                bootstrap_res_claims.rollback_all_infallible();
                if root.reclaim(frame_allocator).is_err() {
                    panic!("failed BootInfo seal also lost unpublished root reclaim custody");
                }
                panic!("failed exact unpublished BootInfo seal: {:?}", error);
            }
        };
        if !unpublished_root.matches_seal_identity_exact(
            ORCHESTRATOROS_PID,
            root_generation,
            bootinfo_addr,
            bootinfo_page_count,
        ) {
            panic!("exact BootInfo seal receipt identity mismatch");
        }
        let unpublished_generation = match crate::proc::X86UnpublishedInitialGenerationV1::try_new(
            ORCHESTRATOROS_PID,
            unpublished_root,
            bootstrap_res_claims,
        ) {
            Ok(owner) => owner,
            Err((unpublished_root, bootstrap_res_claims)) => {
                bootstrap_res_claims.rollback_all_infallible();
                if unpublished_root.reclaim(frame_allocator).is_err() {
                    panic!("invalid initial generation also lost unpublished root reclaim custody");
                }
                panic!("sealed root and bootstrap RES generation identity diverged");
            }
        };

        // ★★★ ユーザーモード切り替え前にFRAME_ALLOCATORのロックを明示的に解放 ★★★
        serial_println!("[DEBUG] Releasing FRAME_ALLOCATOR lock before switching to user mode");
        drop(allocator_guard);
        serial_println!("[DEBUG] FRAME_ALLOCATOR lock released successfully");

        // Namespace fail-closed: explicitly bind reserved service PIDs to root.
        let _ =
            crate::namespace::assign(ORCHESTRATOROS_PID, abi::namespace::NamespaceConfig::root());
        let _ = crate::namespace::assign(DISPLAYOS_PID, abi::namespace::NamespaceConfig::root());
        let _ = crate::namespace::assign(STORAGEOS_PID, abi::namespace::NamespaceConfig::root());
        let _ = crate::namespace::assign(NETWORKOS_PID, abi::namespace::NamespaceConfig::root());
        let _ =
            crate::namespace::assign(DIAGNOSTICSOS_PID, abi::namespace::NamespaceConfig::root());

        serial_println!(
            "[BOOTDBG] PCI capability publication skipped: explicit endpoint/domain/binding authority unavailable"
        );

        {
            let entry_record = crate::proc::ProcEntry {
                cr3_phys: 0,
                entry: entry.as_u64(),
                stack: final_stack_top.as_u64(),
                ..crate::proc::ProcEntry::new()
            };
            let mut tbl = crate::proc::PROC_TABLE.lock();
            if let Err((err, unpublished_generation)) = tbl
                .register_reserved_with_unpublished_generation(
                    ORCHESTRATOROS_PID,
                    entry_record,
                    unpublished_generation,
                )
            {
                drop(tbl);
                let mut allocator_guard = crate::FRAME_ALLOCATOR.lock();
                let frame_allocator = allocator_guard
                    .as_mut()
                    .expect("frame allocator not initialized");
                unpublished_generation.reclaim_infallible(frame_allocator);
                panic!(
                    "register_reserved_with_unpublished_generation failed for pid={} err={:?}",
                    ORCHESTRATOROS_PID, err
                );
            }
        }
        crate::sched::config::init_pid(ORCHESTRATOROS_PID);
        let prepared_current = crate::arch::x86_64::execution::prepare_current_publication_v1(
            None,
            ORCHESTRATOROS_PID,
            new_pml4_phys,
        )
        .expect("initial user execution must pin the exact OrchestratorOS root");

        // 子CR3へ切り替え後、ユーザモードへ移行
        // 注意: 割り込みが入ると子CR3でカーネル割り込みハンドラを実行することになり、
        //       初期化順の差で不整合が起こり得るため、ここで一時的にCLIする。
        x86_64::instructions::interrupts::disable();
        let _publication = prepared_current
            .commit_for_no_return()
            .expect("initial user execution publication must be one-way after CR3 write");
        // 以降は極力ログを控える（シリアル I/O 中断で例外が重なるのを避ける）
        // serial_println!("[DEBUG] Switched to child CR3=0x{:x}", new_cr3.start_address().as_u64());

        serial_println!(
            "[DEBUG] Switching to user mode: entry={:?}, stack={:?} bootinfo=0x{:x} (mapped_top=0x{:x}, headroom=0x{:x})",
            entry,
            final_stack_top,
            bootinfo_addr,
            mapped_top,
            mapped_top.saturating_sub(user_rsp)
        );

        super::switch_to_user_mode(entry, final_stack_top, bootinfo_addr);
    }
}

// Global for minimal proc syscalls to pass entry/stack
use core::sync::atomic::AtomicU64;
#[unsafe(no_mangle)]
pub static USER_ENTRY_STACK: AtomicU64 = AtomicU64::new(0);

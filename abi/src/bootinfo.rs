use crate::proof::Digest256;
use core::marker::PhantomData;
use core::mem::size_of;
use sha2::{Digest, Sha256};

pub const BOOTINFO_ALIGN: usize = 8;
/// Shared upper bound for one complete BootInfo blob.
///
/// The validator uses this bound before walking attacker-controlled record
/// lengths. Architecture adapters may impose a smaller allocation bound.
pub const BOOTINFO_MAX_BYTES_V1: usize = 2 * 1024 * 1024;

pub const BOOTREC_VERSION_V1: u16 = 1;

pub const BOOTREC_CAP_ARRAY: u16 = 0x0001;
pub const BOOTREC_MEM_TOTAL: u16 = 0x0002;
pub const BOOTREC_VIRTIO: u16 = 0x0003;
pub const BOOTREC_FB: u16 = 0x0004;
// 0x0005 was the raw DMA range record. It is intentionally retired: DMA
// authority is represented only by digest-bound exact pool grants.
pub const BOOTREC_INPUT_CAPS: u16 = 0x0006;
pub const BOOTREC_STORAGE_CAPS: u16 = 0x0007;
pub const BOOTREC_NET_CAPS: u16 = 0x0008;
pub const BOOTREC_TELEMETRY_RING_CAPS: u16 = 0x0009;
pub const BOOTREC_LOG_RING_CAPS: u16 = 0x000A;
pub const BOOTREC_SPAWN_RING_CAPS: u16 = 0x000B;
pub const BOOTREC_ACPI_RSDP: u16 = 0x000C;
pub const BOOTREC_ACPI_TABLES: u16 = 0x000D;
pub const BOOTREC_ROOTFS: u16 = 0x000E;
pub const BOOTREC_MOUNT_TABLE: u16 = 0x000F;
pub const BOOTREC_DTB: u16 = 0x0010;
/// Immutable exact page-capability grants. Consumer roles are deliberately
/// absent: policy partitioning belongs to the receiving libOS.
pub const BOOTREC_DMA_POOL_GRANTS: u16 = 0x0011;
/// Immutable producer-isolated SPSC endpoint projections. Minor `0x0011`
/// freezes the record layout but leaves protected-endpoint activation off.
pub const BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1: u16 = 0x0012;
/// Kernel-derived initial export projection. Never accepted in creator base
/// BootInfo; presence does not advertise an activated export producer.
pub const BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1: u16 = 0x0013;
/// Proposed target binding tokens. Data alone grants no holder authority.
pub const BOOTREC_IOMMU_BINDING_GRANTS_V2: u16 = 0x0014;
/// Immutable input window/Binding association; no mapping or IRQ authority.
pub const BOOTREC_INPUT_TRANSPORTS_V2: u16 = 0x0015;
/// Immutable split EventTx/control proposal; requires actual holder publication.
pub const BOOTREC_INPUT_LIFECYCLE_V1: u16 = 0x0016;
/// Explicit CPU-only diagnostic channels; never aliases the product log role.
pub const BOOTREC_INPUT_EVIDENCE_CHANNELS_V1: u16 = 0x0017;
/// Firmware-routed PCI INTx metadata with exact transferable IRQ tokens.
pub const BOOTREC_PCI_IRQ_GRANTS_V1: u16 = 0x0018;
/// Typed source discovery outcome; a missing/invalid route grants no IRQ.
pub const BOOTREC_PCI_IRQ_DISCOVERY_V1: u16 = 0x0019;
/// Singleton target GPU window/Binding proposal; grants no device authority.
pub const BOOTREC_GRAPHICS_TRANSPORT_V1: u16 = 0x001A;
/// Singleton target virtio-blk window/Binding proposal.
pub const BOOTREC_STORAGE_TRANSPORT_V1: u16 = 0x001B;
/// Exact shared network socket channel ranges supplied by libOS.
pub const BOOTREC_NET_SOCKET_CAPS_V1: u16 = 0x001C;
/// NetworkOS only: one Root-owned, Root-targeted wake-only EventTx token,
/// signalled after NetworkOS publishes its v1 admission doorbell. It carries
/// no data and grants nothing beyond the resident PID-domain grant.
pub const BOOTREC_NET_ADMISSION_NOTIFY_V1: u16 = 0x001D;
/// Singleton NetworkOS device window connected to its IOMMU binding.
pub const BOOTREC_NETWORK_TRANSPORT_V1: u16 = 0x001E;
/// Dedicated LinuxCompat home-volume channel, projected only to StorageOS.
pub const BOOTREC_HOME_PAGE_CAPS_V1: u16 = 0x001F;
pub const BOOTREC_END: u16 = 0x7FFF;

pub const BOOT_DMA_POOL_GRANT_SCHEMA_V1: u16 = 1;
pub const BOOT_DMA_POOL_GRANT_GENERATION_V1: u32 = 1;
pub const BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExoAbiHeaderV1 {
    pub magic: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    pub header_len: u16,
    pub arch_id: u8,
    pub endian: u8,
    pub ptr_width: u8,
    pub callconv: u8,
    pub feature_bits_len: u16, // number of u64 entries
    pub reserved0: u16,
    pub bootinfo_len: u32, // total bytes including header + TLV records
}

impl ExoAbiHeaderV1 {
    #[inline]
    pub const fn header_size() -> usize {
        size_of::<ExoAbiHeaderV1>()
    }

    #[inline]
    pub const fn feature_bits_bytes(len: u16) -> usize {
        (len as usize) * size_of::<u64>()
    }

    #[inline]
    pub fn feature_bits_ptr(&self) -> *const u64 {
        let base = (self as *const ExoAbiHeaderV1).cast::<u8>();
        unsafe { base.add(Self::header_size()) as *const u64 }
    }

    /// # Safety
    ///
    /// The caller must ensure that `self` points to a complete bootinfo blob
    /// containing at least `feature_bits_len` contiguous `u64` entries after
    /// the fixed header.
    #[inline]
    pub unsafe fn feature_bits(&self) -> &[u64] {
        unsafe {
            core::slice::from_raw_parts(self.feature_bits_ptr(), self.feature_bits_len as usize)
        }
    }

    #[inline]
    pub fn records_ptr(&self) -> *const u8 {
        let base = (self as *const ExoAbiHeaderV1).cast::<u8>();
        unsafe { base.add(self.header_len as usize) }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootRecordHeader {
    pub record_type: u16,
    pub version: u16,
    pub len: u32, // payload bytes
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootCapability {
    pub res_id: u32,
    pub rights: u32,
    pub mac: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootFbInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bpp: u32,
    pub fb_range_cap: BootCapability,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootCapRangeV1 {
    pub offset: u32,
    pub count: u32,
}

/// Header for [`BOOTREC_DMA_POOL_GRANTS`]. The record identity is derived from
/// ABI identity, grantor identity and the canonical grant digest; it is not a
/// caller-selected authority token.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootDmaPoolGrantsHeaderV1 {
    pub schema_version: u16,
    pub entry_size: u16,
    pub entry_count: u16,
    pub reserved0: u16,
    pub abi_major: u16,
    pub abi_minor: u16,
    pub arch_id: u8,
    pub reserved1: [u8; 3],
    pub grantor_pid: u32,
    pub reserved2: u32,
    pub record_identity: Digest256,
    pub canonical_digest: Digest256,
}

/// One exact, immutable page-capability grant. `grant_id` binds owner,
/// generation, range and capability digest. It intentionally carries no GPU,
/// input, network or storage policy label.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootDmaPoolGrantV1 {
    pub grant_id: Digest256,
    pub owner_pid: u32,
    pub generation: u32,
    pub offset: u32,
    pub count: u32,
    pub capability_digest: Digest256,
}

#[inline]
fn boot_dma_digest_u16(hasher: &mut Sha256, value: u16) {
    hasher.update(value.to_le_bytes());
}

#[inline]
fn boot_dma_digest_u32(hasher: &mut Sha256, value: u32) {
    hasher.update(value.to_le_bytes());
}

#[inline]
fn boot_dma_digest_u64(hasher: &mut Sha256, value: u64) {
    hasher.update(value.to_le_bytes());
}

#[inline]
fn boot_dma_finish(hasher: Sha256) -> Digest256 {
    Digest256::from_bytes(hasher.finalize().into())
}

/// Canonical digest for an ordered exact page-capability slice.
pub fn boot_dma_capability_digest(caps: &[crate::capability::CapToken]) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI-DMA-CAPS-V1\0");
    boot_dma_digest_u64(&mut hasher, caps.len() as u64);
    for cap in caps.iter().copied() {
        boot_dma_digest_u32(&mut hasher, cap.res_id);
        boot_dma_digest_u32(&mut hasher, cap.rights);
        boot_dma_digest_u64(&mut hasher, cap.mac);
    }
    boot_dma_finish(hasher)
}

pub fn boot_dma_grant_id(
    owner_pid: u32,
    generation: u32,
    offset: u32,
    count: u32,
    capability_digest: Digest256,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI-DMA-GRANT-V1\0");
    boot_dma_digest_u32(&mut hasher, owner_pid);
    boot_dma_digest_u32(&mut hasher, generation);
    boot_dma_digest_u32(&mut hasher, offset);
    boot_dma_digest_u32(&mut hasher, count);
    hasher.update(capability_digest.as_bytes());
    boot_dma_finish(hasher)
}

pub fn boot_dma_pool_canonical_digest(entries: &[BootDmaPoolGrantV1]) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI-DMA-POOLS-V1\0");
    boot_dma_digest_u64(&mut hasher, entries.len() as u64);
    for entry in entries.iter().copied() {
        hasher.update(entry.grant_id.as_bytes());
        boot_dma_digest_u32(&mut hasher, entry.owner_pid);
        boot_dma_digest_u32(&mut hasher, entry.generation);
        boot_dma_digest_u32(&mut hasher, entry.offset);
        boot_dma_digest_u32(&mut hasher, entry.count);
        hasher.update(entry.capability_digest.as_bytes());
    }
    boot_dma_finish(hasher)
}

pub fn boot_dma_pool_record_identity(
    abi_major: u16,
    abi_minor: u16,
    arch_id: u8,
    grantor_pid: u32,
    canonical_digest: Digest256,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI-DMA-RECORD-V1\0");
    boot_dma_digest_u16(&mut hasher, abi_major);
    boot_dma_digest_u16(&mut hasher, abi_minor);
    hasher.update([arch_id]);
    boot_dma_digest_u32(&mut hasher, grantor_pid);
    hasher.update(canonical_digest.as_bytes());
    boot_dma_finish(hasher)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootSpawnRingCapsV1 {
    pub req: BootCapRangeV1,
    pub resp: BootCapRangeV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootAcpiRsdpV1 {
    pub rsdp_phys: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootAcpiTableEntryV1 {
    pub signature: u32,
    pub length: u32,
    pub phys_addr: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootRootFsV1 {
    pub kind: u32,
    pub flags: u32,
    pub source_off: u32,
    pub source_len: u32,
    pub options_off: u32,
    pub options_len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootMountTableHeaderV1 {
    pub count: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootMountRecordV1 {
    pub kind: u32,
    pub flags: u32,
    pub source_off: u32,
    pub source_len: u32,
    pub target_off: u32,
    pub target_len: u32,
    pub fstype_off: u32,
    pub fstype_len: u32,
    pub options_off: u32,
    pub options_len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootDtbV1 {
    pub dtb_phys: u64,
    pub dtb_size: u32,
    pub flags: u32,
}

/// Architecture-neutral structural rejection for one exact BootInfo blob.
///
/// This vocabulary deliberately excludes feature activation, capability
/// authority, digest validity, and libOS policy. Architecture seal adapters
/// can therefore reject malformed bytes before any page-table mutation
/// without acquiring policy authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoStructuralErrorV1 {
    BlobTooShort,
    BlobTooLong,
    InvalidHeaderIdentity,
    InvalidHeaderLength,
    InvalidDeclaredLength,
    RecordHeaderTruncated,
    InvalidRecordVersion,
    InvalidRecordLength,
    NonZeroRecordPadding,
    UnknownRecordType,
    DuplicateRecord,
    InvalidPayloadShape,
    EndPayloadNotEmpty,
    EndNotTerminal,
    MissingEnd,
}

#[inline]
fn bootinfo_header_identity_is_structurally_valid_v1(header: ExoAbiHeaderV1) -> bool {
    use crate::version::*;
    let architecture_calling_convention_is_known = matches!(
        (header.arch_id, header.ptr_width, header.callconv),
        (
            EXO_ABI_ARCH_X86_64,
            EXO_ABI_PTR_WIDTH_64,
            EXO_ABI_CALLCONV_SYSV64
        ) | (
            EXO_ABI_ARCH_AARCH64,
            EXO_ABI_PTR_WIDTH_64,
            EXO_ABI_CALLCONV_AAPCS64
        ) | (
            EXO_ABI_ARCH_WASM32,
            EXO_ABI_PTR_WIDTH_32,
            EXO_ABI_CALLCONV_WASM32
        )
    );
    header.magic == crate::version::EXO_ABI_MAGIC
        && header.abi_major == crate::version::EXO_ABI_MAJOR
        && header.abi_minor == crate::version::EXO_ABI_MINOR
        && header.endian == crate::version::EXO_ABI_ENDIAN_LE
        && architecture_calling_convention_is_known
        && header.feature_bits_len as usize == crate::version::EXO_ABI_FEATURE_WORD_COUNT_V1
        && header.reserved0 == 0
}

#[inline]
fn bootinfo_record_seen_bit_v1(record_type: u16) -> Option<u32> {
    if !matches!(
        record_type,
        BOOTREC_CAP_ARRAY
            | BOOTREC_MEM_TOTAL
            | BOOTREC_VIRTIO
            | BOOTREC_FB
            | BOOTREC_INPUT_CAPS
            | BOOTREC_STORAGE_CAPS
            | BOOTREC_NET_CAPS
            | BOOTREC_TELEMETRY_RING_CAPS
            | BOOTREC_LOG_RING_CAPS
            | BOOTREC_SPAWN_RING_CAPS
            | BOOTREC_ACPI_RSDP
            | BOOTREC_ACPI_TABLES
            | BOOTREC_ROOTFS
            | BOOTREC_MOUNT_TABLE
            | BOOTREC_DTB
            | BOOTREC_DMA_POOL_GRANTS
            | BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1
            | BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1
            | BOOTREC_IOMMU_BINDING_GRANTS_V2
            | BOOTREC_INPUT_LIFECYCLE_V1
            | BOOTREC_INPUT_TRANSPORTS_V2
            | BOOTREC_GRAPHICS_TRANSPORT_V1
            | BOOTREC_STORAGE_TRANSPORT_V1
            | BOOTREC_NETWORK_TRANSPORT_V1
            | BOOTREC_INPUT_EVIDENCE_CHANNELS_V1
            | BOOTREC_PCI_IRQ_GRANTS_V1
            | BOOTREC_PCI_IRQ_DISCOVERY_V1
            | BOOTREC_NET_SOCKET_CAPS_V1
            | BOOTREC_NET_ADMISSION_NOTIFY_V1
            | BOOTREC_HOME_PAGE_CAPS_V1
    ) {
        return None;
    }
    record_type
        .checked_sub(1)
        .map(u32::from)
        .and_then(|index| 1u32.checked_shl(index))
}

fn protected_endpoint_boot_grants_shape_is_valid_v1(payload: &[u8]) -> bool {
    use crate::protected_endpoint::{
        PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1, PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
        PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1, ProducerIsolatedSpscBootGrantV1,
    };

    let entry_size = size_of::<ProducerIsolatedSpscBootGrantV1>();
    if entry_size != usize::from(PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1)
        || payload.is_empty()
        || payload.len() % entry_size != 0
        || payload.len() / entry_size > PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1
    {
        return false;
    }

    for entry_bytes in payload.chunks_exact(entry_size) {
        let entry = unsafe {
            core::ptr::read_unaligned(entry_bytes.as_ptr() as *const ProducerIsolatedSpscBootGrantV1)
        };
        if entry.version != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1
            || entry.size != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1
            || entry.flags != 0
            || entry.reserved0 != [0; 8]
        {
            return false;
        }
    }
    true
}

fn bootinfo_record_payload_shape_is_valid_v1(record_type: u16, payload: &[u8]) -> bool {
    match record_type {
        BOOTREC_CAP_ARRAY => payload.len() % size_of::<BootCapability>() == 0,
        BOOTREC_MEM_TOTAL => payload.len() == size_of::<u64>(),
        BOOTREC_VIRTIO => {
            use crate::virtio::{BootVirtioDevice, BootVirtioHeader, BootVirtioPciConfig};

            if payload.len() < size_of::<BootVirtioHeader>() {
                return false;
            }
            let header =
                unsafe { core::ptr::read_unaligned(payload.as_ptr() as *const BootVirtioHeader) };
            let Some(device_bytes) =
                usize::from(header.device_count).checked_mul(size_of::<BootVirtioDevice>())
            else {
                return false;
            };
            let Some(config_bytes) =
                usize::from(header.config_count).checked_mul(size_of::<BootVirtioPciConfig>())
            else {
                return false;
            };
            let Some(expected) = size_of::<BootVirtioHeader>()
                .checked_add(device_bytes)
                .and_then(|value| value.checked_add(config_bytes))
            else {
                return false;
            };
            expected == payload.len() && usize::try_from(header.total_length).ok() == Some(expected)
        }
        BOOTREC_NET_SOCKET_CAPS_V1 => crate::net::BootNetSocketCapsV1::decode(payload).is_some(),
        BOOTREC_NET_ADMISSION_NOTIFY_V1 => payload.len() == size_of::<BootCapability>(),
        BOOTREC_INPUT_EVIDENCE_CHANNELS_V1 => {
            crate::input_evidence::Grant::decode(payload).is_some()
        }
        BOOTREC_PCI_IRQ_GRANTS_V1 => crate::pci_irq::View::parse(payload).is_some(),
        BOOTREC_PCI_IRQ_DISCOVERY_V1 => crate::pci_irq::DiscoveryStatus::decode(payload).is_some(),
        BOOTREC_FB => payload.len() == size_of::<BootFbInfo>(),
        BOOTREC_INPUT_CAPS
        | BOOTREC_HOME_PAGE_CAPS_V1
        | BOOTREC_STORAGE_CAPS
        | BOOTREC_NET_CAPS
        | BOOTREC_TELEMETRY_RING_CAPS
        | BOOTREC_LOG_RING_CAPS => payload.len() == size_of::<BootCapRangeV1>(),
        BOOTREC_SPAWN_RING_CAPS => payload.len() == size_of::<BootSpawnRingCapsV1>(),
        BOOTREC_ACPI_RSDP => payload.len() == size_of::<BootAcpiRsdpV1>(),
        BOOTREC_ACPI_TABLES => payload.len() % size_of::<BootAcpiTableEntryV1>() == 0,
        BOOTREC_ROOTFS => payload.len() >= size_of::<BootRootFsV1>(),
        BOOTREC_MOUNT_TABLE => {
            if payload.len() < size_of::<BootMountTableHeaderV1>() {
                return false;
            }
            let header = unsafe {
                core::ptr::read_unaligned(payload.as_ptr() as *const BootMountTableHeaderV1)
            };
            usize::try_from(header.count)
                .ok()
                .and_then(|count| count.checked_mul(size_of::<BootMountRecordV1>()))
                .and_then(|bytes| size_of::<BootMountTableHeaderV1>().checked_add(bytes))
                .is_some_and(|minimum| minimum <= payload.len())
        }
        BOOTREC_DTB => payload.len() == size_of::<BootDtbV1>(),
        BOOTREC_DMA_POOL_GRANTS => {
            if payload.len() < size_of::<BootDmaPoolGrantsHeaderV1>() {
                return false;
            }
            let header = unsafe {
                core::ptr::read_unaligned(payload.as_ptr() as *const BootDmaPoolGrantsHeaderV1)
            };
            header.entry_size as usize == size_of::<BootDmaPoolGrantV1>()
                && usize::from(header.entry_count)
                    .checked_mul(size_of::<BootDmaPoolGrantV1>())
                    .and_then(|bytes| size_of::<BootDmaPoolGrantsHeaderV1>().checked_add(bytes))
                    == Some(payload.len())
        }
        BOOTREC_IOMMU_BINDING_GRANTS_V2 => {
            crate::iommu_bootinfo::BindingGrantsViewV2::parse(payload).is_ok()
        }
        BOOTREC_INPUT_TRANSPORTS_V2 => {
            crate::iommu_bootinfo::InputTransportsViewV2::parse(payload).is_ok()
        }
        BOOTREC_GRAPHICS_TRANSPORT_V1 => {
            crate::graphics_bootinfo::GraphicsTransportV1::parse(payload).is_ok()
        }
        BOOTREC_NETWORK_TRANSPORT_V1 => {
            crate::virtio_pci_bootinfo::NetworkTransportV1::parse(payload).is_ok()
        }
        BOOTREC_STORAGE_TRANSPORT_V1 => {
            crate::virtio_pci_bootinfo::StorageTransportV1::parse(payload).is_ok()
        }
        BOOTREC_INPUT_LIFECYCLE_V1 => {
            crate::input_lifecycle::InputLifecycleGrantV1::parse(payload).is_some()
        }
        BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1 => {
            protected_endpoint_boot_grants_shape_is_valid_v1(payload)
        }
        BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1 => {
            use crate::initial_image_export::*;
            if payload.len() != usize::from(INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1) {
                return false;
            }
            let grant = unsafe {
                core::ptr::read_unaligned(payload.as_ptr().cast::<InitialImageExportBootGrantV1>())
            };
            initial_image_export_boot_grant_shape_is_valid_v1(&grant)
        }
        _ => false,
    }
}

/// Canonical content commitment shared by the creator and immutable seal.
/// Length and domain separation are part of the existing seal digest profile.
/// This commits bytes only; it neither validates structure nor mints authority.
pub fn bootinfo_content_digest_v1(blob: &[u8]) -> crate::proof::Digest256 {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.bootinfo-seal.content.v1\0");
    hasher.update((blob.len() as u64).to_le_bytes());
    hasher.update(blob);
    crate::proof::Digest256::from_bytes(hasher.finalize().into())
}

/// Validate one exact BootInfo byte blob without allocation or target policy.
///
/// `blob` must contain exactly `ExoAbiHeaderV1::bootinfo_len` bytes. The walk
/// is bounded by [`BOOTINFO_MAX_BYTES_V1`], uses checked length arithmetic,
/// and returns only after a zero-length terminal [`BOOTREC_END`]. Feature-bit
/// requirements, capability ranges, grant digests, and runtime activation are
/// intentionally left to the consuming libOS or authority-owning subsystem.
pub fn validate_bootinfo_blob_structure_v1(blob: &[u8]) -> Result<(), BootInfoStructuralErrorV1> {
    if blob.len() < size_of::<ExoAbiHeaderV1>() {
        return Err(BootInfoStructuralErrorV1::BlobTooShort);
    }
    if blob.len() > BOOTINFO_MAX_BYTES_V1 {
        return Err(BootInfoStructuralErrorV1::BlobTooLong);
    }

    let header = unsafe { core::ptr::read_unaligned(blob.as_ptr() as *const ExoAbiHeaderV1) };
    if !bootinfo_header_identity_is_structurally_valid_v1(header) {
        return Err(BootInfoStructuralErrorV1::InvalidHeaderIdentity);
    }
    let expected_header_len = size_of::<ExoAbiHeaderV1>()
        .checked_add(ExoAbiHeaderV1::feature_bits_bytes(header.feature_bits_len))
        .ok_or(BootInfoStructuralErrorV1::InvalidHeaderLength)?;
    if usize::from(header.header_len) != expected_header_len
        || expected_header_len % BOOTINFO_ALIGN != 0
    {
        return Err(BootInfoStructuralErrorV1::InvalidHeaderLength);
    }
    let total_len = usize::try_from(header.bootinfo_len)
        .map_err(|_| BootInfoStructuralErrorV1::InvalidDeclaredLength)?;
    if total_len != blob.len() || total_len < expected_header_len {
        return Err(BootInfoStructuralErrorV1::InvalidDeclaredLength);
    }

    if header.arch_id == crate::version::EXO_ABI_ARCH_WASM32 {
        // Either a capability-free process or exactly the four CPU-only
        // user socket pages. The loader authenticates ownership separately.
        let word_offset = size_of::<ExoAbiHeaderV1>();
        let records = &blob[expected_header_len..];
        let record_size = size_of::<BootRecordHeader>();
        let cap_bytes = records
            .len()
            .checked_sub(2 * record_size)
            .ok_or(BootInfoStructuralErrorV1::InvalidHeaderIdentity)?;
        if records.get(..2) != Some(BOOTREC_CAP_ARRAY.to_le_bytes().as_slice())
            || records.get(4..8) != Some((cap_bytes as u32).to_le_bytes().as_slice())
            || blob.get(word_offset..expected_header_len)
                != Some(
                    crate::version::EXO_ABI_FEATURE_BOOTINFO_TLV
                        .to_le_bytes()
                        .as_slice(),
                )
        {
            return Err(BootInfoStructuralErrorV1::InvalidHeaderIdentity);
        }
        if cap_bytes != 0 {
            use crate::capability::Rights;
            let rights = (Rights::R | Rights::W | Rights::D).bits();
            if cap_bytes != crate::net::NET_XCHAN_V1_PAGES_PER_SLOT * size_of::<BootCapability>() {
                return Err(BootInfoStructuralErrorV1::InvalidHeaderIdentity);
            }
            for (i, chunk) in records[record_size..record_size + cap_bytes]
                .chunks_exact(size_of::<BootCapability>())
                .enumerate()
            {
                let cap =
                    unsafe { core::ptr::read_unaligned(chunk.as_ptr().cast::<BootCapability>()) };
                if cap.res_id != crate::net::WASM_USER_SOCKET_FIRST_PAGE_V1 + i as u32
                    || cap.rights != rights
                    || cap.mac == 0
                {
                    return Err(BootInfoStructuralErrorV1::InvalidHeaderIdentity);
                }
            }
        }
    }

    let mut cursor = expected_header_len;
    let mut seen = 0u32;
    while cursor < total_len {
        let header_end = cursor
            .checked_add(size_of::<BootRecordHeader>())
            .ok_or(BootInfoStructuralErrorV1::InvalidRecordLength)?;
        if header_end > total_len {
            return Err(BootInfoStructuralErrorV1::RecordHeaderTruncated);
        }
        let record = unsafe {
            core::ptr::read_unaligned(blob.as_ptr().add(cursor) as *const BootRecordHeader)
        };
        if record.version != BOOTREC_VERSION_V1 {
            return Err(BootInfoStructuralErrorV1::InvalidRecordVersion);
        }

        let payload_end = header_end
            .checked_add(record.len as usize)
            .ok_or(BootInfoStructuralErrorV1::InvalidRecordLength)?;
        let unaligned_len = size_of::<BootRecordHeader>()
            .checked_add(record.len as usize)
            .ok_or(BootInfoStructuralErrorV1::InvalidRecordLength)?;
        let aligned_len = unaligned_len
            .checked_add(BOOTINFO_ALIGN - 1)
            .map(|value| value & !(BOOTINFO_ALIGN - 1))
            .ok_or(BootInfoStructuralErrorV1::InvalidRecordLength)?;
        let next = cursor
            .checked_add(aligned_len)
            .ok_or(BootInfoStructuralErrorV1::InvalidRecordLength)?;
        if payload_end > total_len || next > total_len {
            return Err(BootInfoStructuralErrorV1::InvalidRecordLength);
        }
        if blob[payload_end..next].iter().any(|byte| *byte != 0) {
            return Err(BootInfoStructuralErrorV1::NonZeroRecordPadding);
        }

        let payload = &blob[header_end..payload_end];
        if record.record_type == BOOTREC_END {
            if !payload.is_empty() {
                return Err(BootInfoStructuralErrorV1::EndPayloadNotEmpty);
            }
            if next != total_len {
                return Err(BootInfoStructuralErrorV1::EndNotTerminal);
            }
            return Ok(());
        }

        let bit = bootinfo_record_seen_bit_v1(record.record_type)
            .ok_or(BootInfoStructuralErrorV1::UnknownRecordType)?;
        if seen & bit != 0 {
            return Err(BootInfoStructuralErrorV1::DuplicateRecord);
        }
        if !bootinfo_record_payload_shape_is_valid_v1(record.record_type, payload) {
            return Err(BootInfoStructuralErrorV1::InvalidPayloadShape);
        }
        seen |= bit;
        cursor = next;
    }

    Err(BootInfoStructuralErrorV1::MissingEnd)
}

#[derive(Clone, Copy, Debug)]
pub struct BootRecordView<'a> {
    /// Owned unaligned read. TLV byte buffers do not promise Rust reference
    /// alignment for the header even when record offsets are ABI-aligned.
    pub header: BootRecordHeader,
    pub payload: &'a [u8],
    pub offset: usize,
}

pub struct BootRecordIter<'a> {
    base: *const u8,
    cursor: usize,
    end: usize,
    _marker: PhantomData<&'a [u8]>,
}

impl<'a> BootRecordIter<'a> {
    /// # Safety
    /// `base` must remain valid for `total_len` bytes during iteration.
    pub unsafe fn new(base: *const u8, total_len: usize) -> Self {
        BootRecordIter {
            base,
            cursor: 0,
            end: total_len,
            _marker: PhantomData,
        }
    }
}

impl<'a> Iterator for BootRecordIter<'a> {
    type Item = BootRecordView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let hdr_size = size_of::<BootRecordHeader>();
        if self.cursor >= self.end || self.end - self.cursor < hdr_size {
            return None;
        }
        let hdr_ptr = unsafe { self.base.add(self.cursor) as *const BootRecordHeader };
        let header = unsafe { core::ptr::read_unaligned(hdr_ptr) };
        let payload_len = header.len as usize;
        let payload_off = self.cursor.checked_add(hdr_size)?;
        let payload_end = payload_off.checked_add(payload_len)?;
        if payload_end > self.end {
            return None;
        }
        let payload =
            unsafe { core::slice::from_raw_parts(self.base.add(payload_off), payload_len) };
        let unaligned_total = hdr_size.checked_add(payload_len)?;
        let total = unaligned_total.checked_add(BOOTINFO_ALIGN - 1)? & !(BOOTINFO_ALIGN - 1);
        let offset = self.cursor;
        self.cursor = self.cursor.checked_add(total)?;
        if self.cursor > self.end {
            return None;
        }
        Some(BootRecordView {
            header,
            payload,
            offset,
        })
    }
}

#[inline]
pub const fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn push_record(buf: &mut Vec<u8>, record_type: u16, version: u16, payload: &[u8]) {
        buf.extend_from_slice(&record_type.to_le_bytes());
        buf.extend_from_slice(&version.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        let aligned = align_up(buf.len(), BOOTINFO_ALIGN);
        buf.resize(aligned, 0);
    }

    fn bootinfo_blob(records: &[(u16, u16, &[u8])]) -> Vec<u8> {
        let header_len =
            size_of::<ExoAbiHeaderV1>() + crate::version::EXO_ABI_FEATURE_WORD_COUNT_V1 * 8;
        let mut blob = vec![0; header_len];
        for &(record_type, version, payload) in records {
            push_record(&mut blob, record_type, version, payload);
        }
        let header = ExoAbiHeaderV1 {
            magic: crate::version::EXO_ABI_MAGIC,
            abi_major: crate::version::EXO_ABI_MAJOR,
            abi_minor: crate::version::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("header length"),
            arch_id: crate::version::EXO_ABI_ARCH_X86_64,
            endian: crate::version::EXO_ABI_ENDIAN_LE,
            ptr_width: crate::version::EXO_ABI_PTR_WIDTH_64,
            callconv: crate::version::EXO_ABI_CALLCONV_SYSV64,
            feature_bits_len: crate::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
            reserved0: 0,
            bootinfo_len: u32::try_from(blob.len()).expect("bootinfo length"),
        };
        unsafe {
            core::ptr::write_unaligned(blob.as_mut_ptr() as *mut ExoAbiHeaderV1, header);
        }
        blob
    }

    fn rewrite_declared_len(blob: &mut [u8]) {
        let mut header =
            unsafe { core::ptr::read_unaligned(blob.as_ptr() as *const ExoAbiHeaderV1) };
        header.bootinfo_len = u32::try_from(blob.len()).expect("bootinfo length");
        unsafe {
            core::ptr::write_unaligned(blob.as_mut_ptr() as *mut ExoAbiHeaderV1, header);
        }
    }

    #[test]
    fn wasm32_bootinfo_accepts_only_instance_local_tlv_identity() {
        use crate::version::*;
        fn wasm_header(blob: &mut [u8]) {
            blob[core::mem::offset_of!(ExoAbiHeaderV1, arch_id)] = EXO_ABI_ARCH_WASM32;
            blob[core::mem::offset_of!(ExoAbiHeaderV1, ptr_width)] = EXO_ABI_PTR_WIDTH_32;
            blob[core::mem::offset_of!(ExoAbiHeaderV1, callconv)] = EXO_ABI_CALLCONV_WASM32;
            let offset = size_of::<ExoAbiHeaderV1>();
            blob[offset..offset + 8].copy_from_slice(&EXO_ABI_FEATURE_BOOTINFO_TLV.to_le_bytes());
        }
        let mut bare = bootinfo_blob(&[
            (BOOTREC_CAP_ARRAY, BOOTREC_VERSION_V1, &[]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        wasm_header(&mut bare);
        assert_eq!(validate_bootinfo_blob_structure_v1(&bare), Ok(()));
        for (offset, value) in [
            (
                core::mem::offset_of!(ExoAbiHeaderV1, ptr_width),
                EXO_ABI_PTR_WIDTH_64,
            ),
            (
                core::mem::offset_of!(ExoAbiHeaderV1, callconv),
                EXO_ABI_CALLCONV_AAPCS64,
            ),
            (size_of::<ExoAbiHeaderV1>(), 0),
        ] {
            let mut bad = bare.clone();
            bad[offset] = value;
            assert_eq!(
                validate_bootinfo_blob_structure_v1(&bad),
                Err(BootInfoStructuralErrorV1::InvalidHeaderIdentity)
            );
        }
        let mut pages = Vec::new();
        for index in 0..4u32 {
            pages.extend_from_slice(
                &(crate::net::WASM_USER_SOCKET_FIRST_PAGE_V1 + index).to_le_bytes(),
            );
            pages.extend_from_slice(
                &(crate::capability::Rights::R
                    | crate::capability::Rights::W
                    | crate::capability::Rights::D)
                    .bits()
                    .to_le_bytes(),
            );
            pages.extend_from_slice(&(u64::from(index) + 1).to_le_bytes());
        }
        let validate_pages = |pages: &[u8]| {
            let mut blob = bootinfo_blob(&[
                (BOOTREC_CAP_ARRAY, BOOTREC_VERSION_V1, pages),
                (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
            ]);
            wasm_header(&mut blob);
            validate_bootinfo_blob_structure_v1(&blob)
        };
        assert_eq!(validate_pages(&pages), Ok(()));
        for offset in [0, 4, 8, 16, 52] {
            let mut wrong = pages.clone();
            wrong[offset] ^= if offset == 8 { 1 } else { 8 };
            assert!(validate_pages(&wrong).is_err());
        }
        assert!(validate_pages(&pages[..48]).is_err());
        pages.extend_from_slice(&[0; 16]);
        assert!(validate_pages(&pages).is_err());
        let mut extra = bootinfo_blob(&[
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &[0; 8]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        wasm_header(&mut extra);
        assert!(validate_bootinfo_blob_structure_v1(&extra).is_err());
    }

    #[test]
    fn bootinfo_structural_validator_rejects_duplicate_and_unknown_records() {
        let mem_total = 64u64.to_le_bytes();
        let duplicate = bootinfo_blob(&[
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &mem_total),
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &mem_total),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&duplicate),
            Err(BootInfoStructuralErrorV1::DuplicateRecord)
        );

        let unknown = bootinfo_blob(&[
            (0x7ffe, BOOTREC_VERSION_V1, &[]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&unknown),
            Err(BootInfoStructuralErrorV1::UnknownRecordType)
        );
        let missing_transport = bootinfo_blob(&[
            (BOOTREC_INPUT_TRANSPORTS_V2, BOOTREC_VERSION_V1, &[]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&missing_transport),
            Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
        );
        let missing_lifecycle = bootinfo_blob(&[
            (BOOTREC_INPUT_LIFECYCLE_V1, BOOTREC_VERSION_V1, &[]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&missing_lifecycle),
            Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
        );
    }

    #[test]
    fn initial_export_record_has_one_exact_versioned_payload() {
        use crate::initial_image_export::*;
        // Structural fixture only; zero identities are not valid grant evidence.
        let grant = InitialImageExportBootGrantV1 {
            version: 1,
            size: 880,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            ..Default::default()
        };
        let payload = initial_image_export_grant_bytes_v1(&grant);
        let blob = |payload: &[u8]| {
            bootinfo_blob(&[
                (
                    BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
                    BOOTREC_VERSION_V1,
                    payload,
                ),
                (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
            ])
        };
        assert_eq!(validate_bootinfo_blob_structure_v1(&blob(&payload)), Ok(()));
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&blob(&payload[..879])),
            Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
        );
        let mut longer = payload.to_vec();
        longer.push(0);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&blob(&longer)),
            Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
        );
        for index in [0, 2, 4, 48, 50, 52, 54, 196, 204, 228, 280, 364] {
            let mut altered = payload;
            altered[index] ^= 1;
            assert_eq!(
                validate_bootinfo_blob_structure_v1(&blob(&altered)),
                Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
            );
        }
        let duplicate = bootinfo_blob(&[
            (
                BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
                BOOTREC_VERSION_V1,
                &payload,
            ),
            (
                BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
                BOOTREC_VERSION_V1,
                &payload,
            ),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&duplicate),
            Err(BootInfoStructuralErrorV1::DuplicateRecord)
        );
    }

    #[test]
    fn protected_endpoint_grant_record_rejects_empty_partial_unknown_or_excess_entries() {
        use crate::protected_endpoint::{
            PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as SIZE,
            PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1 as VERSION,
            PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1 as CAPACITY,
        };
        let check = |payload: &[u8]| {
            validate_bootinfo_blob_structure_v1(&bootinfo_blob(&[
                (
                    BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1,
                    BOOTREC_VERSION_V1,
                    payload,
                ),
                (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
            ]))
        };
        let mut entry = vec![0; usize::from(SIZE)];
        entry[..2].copy_from_slice(&VERSION.to_le_bytes());
        entry[2..4].copy_from_slice(&SIZE.to_le_bytes());
        assert_eq!(check(&entry), Ok(()));
        let mut unknown = entry.clone();
        unknown[..2].copy_from_slice(&(VERSION + 1).to_le_bytes());
        for payload in [
            &[][..],
            &entry[..entry.len() - 1],
            &unknown,
            &entry.repeat(CAPACITY + 1),
        ] {
            assert_eq!(
                check(payload),
                Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
            );
        }
    }

    #[test]
    fn bootinfo_structural_validator_rejects_wrong_payload_shape_and_version() {
        let wrong_shape = bootinfo_blob(&[
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &[0; 7]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&wrong_shape),
            Err(BootInfoStructuralErrorV1::InvalidPayloadShape)
        );

        let wrong_version = bootinfo_blob(&[
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1 + 1, &[0; 8]),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&wrong_version),
            Err(BootInfoStructuralErrorV1::InvalidRecordVersion)
        );
    }

    #[test]
    fn bootinfo_structural_validator_rejects_truncated_and_overlarge_record_lengths() {
        let mut truncated = bootinfo_blob(&[(BOOTREC_END, BOOTREC_VERSION_V1, &[])]);
        truncated.truncate(truncated.len() - 4);
        rewrite_declared_len(&mut truncated);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&truncated),
            Err(BootInfoStructuralErrorV1::RecordHeaderTruncated)
        );

        let mem_total = 64u64.to_le_bytes();
        let mut overlarge = bootinfo_blob(&[
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &mem_total),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        let first_record = size_of::<ExoAbiHeaderV1>()
            + crate::version::EXO_ABI_FEATURE_WORD_COUNT_V1 * size_of::<u64>();
        overlarge[first_record + 4..first_record + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&overlarge),
            Err(BootInfoStructuralErrorV1::InvalidRecordLength)
        );
    }

    #[test]
    fn bootinfo_structural_validator_rejects_nonzero_alignment_padding() {
        let rootfs_with_one_string_byte = [0u8; size_of::<BootRootFsV1>() + 1];
        let mut blob = bootinfo_blob(&[
            (
                BOOTREC_ROOTFS,
                BOOTREC_VERSION_V1,
                &rootfs_with_one_string_byte,
            ),
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
        ]);
        let first_record = size_of::<ExoAbiHeaderV1>()
            + crate::version::EXO_ABI_FEATURE_WORD_COUNT_V1 * size_of::<u64>();
        let payload_end =
            first_record + size_of::<BootRecordHeader>() + rootfs_with_one_string_byte.len();
        blob[payload_end] = 1;

        assert_eq!(
            validate_bootinfo_blob_structure_v1(&blob),
            Err(BootInfoStructuralErrorV1::NonZeroRecordPadding)
        );
    }

    #[test]
    fn bootinfo_structural_validator_requires_one_terminal_empty_end_record() {
        let mem_total = 64u64.to_le_bytes();
        let missing = bootinfo_blob(&[(BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &mem_total)]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&missing),
            Err(BootInfoStructuralErrorV1::MissingEnd)
        );

        let nonterminal = bootinfo_blob(&[
            (BOOTREC_END, BOOTREC_VERSION_V1, &[]),
            (BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, &mem_total),
        ]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&nonterminal),
            Err(BootInfoStructuralErrorV1::EndNotTerminal)
        );

        let nonempty = bootinfo_blob(&[(BOOTREC_END, BOOTREC_VERSION_V1, &[0])]);
        assert_eq!(
            validate_bootinfo_blob_structure_v1(&nonempty),
            Err(BootInfoStructuralErrorV1::EndPayloadNotEmpty)
        );
    }

    #[test]
    fn dma_grant_identity_binds_order_range_and_capability_tokens() {
        let caps = [
            crate::capability::CapToken {
                res_id: 0x10,
                rights: 0x4b,
                mac: 0x1111,
            },
            crate::capability::CapToken {
                res_id: 0x11,
                rights: 0x4b,
                mac: 0x2222,
            },
        ];
        let cap_digest = boot_dma_capability_digest(&caps);
        let grant = BootDmaPoolGrantV1 {
            grant_id: boot_dma_grant_id(2, 1, 4, 2, cap_digest),
            owner_pid: 2,
            generation: 1,
            offset: 4,
            count: 2,
            capability_digest: cap_digest,
        };
        let canonical = boot_dma_pool_canonical_digest(&[grant]);
        let identity = boot_dma_pool_record_identity(1, 16, 2, 2, canonical);
        assert!(!identity.is_zero());

        let mut reversed = caps;
        reversed.reverse();
        assert_ne!(cap_digest, boot_dma_capability_digest(&reversed));
        assert_ne!(grant.grant_id, boot_dma_grant_id(2, 1, 5, 2, cap_digest));
    }
}

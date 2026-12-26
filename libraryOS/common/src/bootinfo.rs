extern crate alloc;

pub use abi::bootinfo::BootFbInfo;

/// Canonical ABI schema used to construct and inspect BootInfo blobs.
///
/// Keeping these definitions as re-exports prevents libOS consumers and test
/// fixtures from recreating the retired fixed-layout BootInfo structure.
pub mod schema {
    pub use abi::bootinfo::{
        BOOTINFO_ALIGN, BOOTREC_CAP_ARRAY, BOOTREC_END, BOOTREC_VERSION_V1, BootRecordHeader,
        ExoAbiHeaderV1,
    };
    pub use abi::version::{
        EXO_ABI_ARCH_AARCH64, EXO_ABI_ARCH_X86_64, EXO_ABI_CALLCONV_AAPCS64,
        EXO_ABI_CALLCONV_SYSV64, EXO_ABI_ENDIAN_LE, EXO_ABI_FEATURE_WORD_COUNT_V1, EXO_ABI_MAGIC,
        EXO_ABI_MAJOR, EXO_ABI_MINOR, EXO_ABI_PTR_WIDTH_64, exo_abi_feature_word_for_arch,
    };
}

use abi::bootinfo::{
    BOOT_DMA_POOL_GRANT_SCHEMA_V1, BOOTREC_ACPI_RSDP, BOOTREC_ACPI_TABLES, BOOTREC_CAP_ARRAY,
    BOOTREC_DMA_POOL_GRANTS, BOOTREC_DTB, BOOTREC_END, BOOTREC_FB, BOOTREC_INPUT_CAPS,
    BOOTREC_LOG_RING_CAPS, BOOTREC_MEM_TOTAL, BOOTREC_MOUNT_TABLE, BOOTREC_NET_CAPS,
    BOOTREC_ROOTFS, BOOTREC_SPAWN_RING_CAPS, BOOTREC_STORAGE_CAPS, BOOTREC_TELEMETRY_RING_CAPS,
    BOOTREC_VERSION_V1, BOOTREC_VIRTIO, BootAcpiRsdpV1, BootAcpiTableEntryV1, BootCapRangeV1,
    BootDmaPoolGrantV1, BootDmaPoolGrantsHeaderV1, BootDtbV1, BootMountRecordV1,
    BootMountTableHeaderV1, BootRecordIter, BootRootFsV1, BootSpawnRingCapsV1, ExoAbiHeaderV1,
    boot_dma_capability_digest, boot_dma_grant_id, boot_dma_pool_canonical_digest,
    boot_dma_pool_record_identity,
};
use abi::virtio::{BootVirtioDevice, BootVirtioHeader, BootVirtioPciConfig};

/// Opaque view over the ABI BootInfo blob.
///
/// The explicit alignment is part of the reference-safety boundary: callers
/// must not create an aligned Rust reference from an arbitrary byte address.
/// Use [`BootInfo::from_ptr`] when converting a raw mapped address.
#[repr(C, align(8))]
pub struct BootInfo {
    _opaque: [u8; 0],
}

const _: () = assert!(
    core::mem::align_of::<BootInfo>() == abi::bootinfo::BOOTINFO_ALIGN,
    "BootInfo Rust alignment must match the ABI record alignment"
);
const _: () = assert!(
    core::mem::align_of::<BootInfo>() >= core::mem::align_of::<ExoAbiHeaderV1>()
        && core::mem::align_of::<BootInfo>() % core::mem::align_of::<ExoAbiHeaderV1>() == 0,
    "an aligned BootInfo reference must also align its in-place ABI header"
);
const _: () = assert!(
    core::mem::align_of::<BootInfo>() >= core::mem::align_of::<u64>()
        && core::mem::size_of::<ExoAbiHeaderV1>() % core::mem::align_of::<u64>() == 0,
    "the in-place ABI feature-word projection must remain u64-aligned"
);

pub struct BootRootFsInfo {
    pub kind: u32,
    pub flags: u32,
    pub source: alloc::string::String,
    pub options: alloc::string::String,
}

pub struct BootMountInfo {
    pub kind: u32,
    pub flags: u32,
    pub source: alloc::string::String,
    pub target: alloc::string::String,
    pub fstype: alloc::string::String,
    pub options: alloc::string::String,
}

#[derive(Clone, Copy)]
pub struct BootDmaPoolProvenanceV1 {
    pub record_identity: abi::proof::Digest256,
    pub canonical_digest: abi::proof::Digest256,
    pub grantor_pid: u32,
}

pub struct BootDmaPoolGrantsView<'a> {
    pub provenance: BootDmaPoolProvenanceV1,
    pub entries: &'a [BootDmaPoolGrantV1],
    pub caps: &'a [crate::cap::Capability],
}

// Borrowed from one completely validated BootInfo. No state crosses calls.
struct ValidatedBootRecords<'a> {
    header: &'a ExoAbiHeaderV1,
    caps: &'a [crate::cap::Capability],
    dma: Option<BootDmaPoolGrantsView<'a>>,
}

impl<'a> ValidatedBootRecords<'a> {
    fn cap_range(&self, range: BootCapRangeV1) -> Option<&'a [crate::cap::Capability]> {
        let start = range.offset as usize;
        self.caps
            .get(start..start.checked_add(range.count as usize)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootDmaPoolGrantError {
    MissingRecord,
    InvalidSchema,
    InvalidDigest,
    InvalidRange,
    DuplicateGrant,
    OverlappingGrant,
    StaleGeneration,
    NonContiguous,
    MissingDmaRights,
}

/// Fixed user-virtual address where the kernel exposes BootInfo (canonical-low).
/// This must match the kernel's `arch::x86_64::usermode::BOOTINFO_UVA`.
#[cfg(not(target_arch = "wasm32"))]
pub const BOOTINFO_UVA: usize = 0x2000_0100_0000;

/// Returns the ABI boot record in the current execution domain.
#[inline]
pub fn bootinfo_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        BOOTINFO_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        kagiroi_rt::wasm_window::browser_bootinfo() as usize
    }
}
const _: () = assert!(
    abi::bootinfo::BOOTINFO_ALIGN.is_power_of_two(),
    "BootInfo ABI alignment must remain a power of two"
);
#[cfg(not(target_arch = "wasm32"))]
const _: () = assert!(
    BOOTINFO_UVA % abi::bootinfo::BOOTINFO_ALIGN == 0,
    "the fixed BootInfo UVA must satisfy the ABI alignment"
);
#[cfg(not(target_arch = "wasm32"))]
const _: () = assert!(
    BOOTINFO_UVA % core::mem::align_of::<BootInfo>() == 0,
    "the fixed BootInfo UVA must support the opaque Rust projection"
);
const _: () = assert!(
    (core::mem::size_of::<ExoAbiHeaderV1>()
        + ExoAbiHeaderV1::feature_bits_bytes(abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,))
        % abi::bootinfo::BOOTINFO_ALIGN
        == 0,
    "the canonical record stream must begin at a BootInfo-aligned offset"
);

static EMPTY_CAPS: [crate::cap::Capability; 0] = [];

const EMPTY_VIRTIO_HEADER: BootVirtioHeader = BootVirtioHeader {
    total_length: 0,
    device_count: 0,
    config_count: 0,
};

const EMPTY_FB_INFO: BootFbInfo = BootFbInfo {
    width: 0,
    height: 0,
    pitch: 0,
    bpp: 0,
    fb_range_cap: abi::bootinfo::BootCapability {
        res_id: 0,
        rights: 0,
        mac: 0,
    },
};

impl BootInfo {
    /// Convert a mapped BootInfo byte address into an aligned opaque view.
    ///
    /// # Safety
    ///
    /// `ptr` must remain mapped and readable for the complete BootInfo blob
    /// for the returned lifetime. This constructor validates alignment before
    /// forming a Rust reference; blob shape is validated separately by
    /// [`Self::is_valid_tlv`].
    pub unsafe fn from_ptr<'a>(ptr: *const u8) -> Option<&'a Self> {
        if ptr.is_null() || (ptr as usize) % core::mem::align_of::<BootInfo>() != 0 {
            return None;
        }
        unsafe { ptr.cast::<BootInfo>().as_ref() }
    }

    fn raw_header(&self) -> Option<&ExoAbiHeaderV1> {
        let hdr = unsafe { &*(self as *const BootInfo as *const ExoAbiHeaderV1) };
        let fixed_len = core::mem::size_of::<ExoAbiHeaderV1>();
        let feature_len = ExoAbiHeaderV1::feature_bits_bytes(hdr.feature_bits_len);
        let expected_header_len = fixed_len.checked_add(feature_len)?;
        let total_len = usize::try_from(hdr.bootinfo_len).ok()?;
        let architecture_matches = if cfg!(target_arch = "wasm32") {
            hdr.arch_id == abi::version::EXO_ABI_ARCH_WASM32
                && hdr.callconv == abi::version::EXO_ABI_CALLCONV_WASM32
        } else if cfg!(target_arch = "aarch64") {
            hdr.arch_id == abi::version::EXO_ABI_ARCH_AARCH64
                && hdr.callconv == abi::version::EXO_ABI_CALLCONV_AAPCS64
        } else {
            hdr.arch_id == abi::version::EXO_ABI_ARCH_X86_64
                && hdr.callconv == abi::version::EXO_ABI_CALLCONV_SYSV64
        };
        if hdr.magic != abi::version::EXO_ABI_MAGIC
            || hdr.abi_major != abi::version::EXO_ABI_MAJOR
            || hdr.abi_minor != abi::version::EXO_ABI_MINOR
            || hdr.endian != abi::version::EXO_ABI_ENDIAN_LE
            || hdr.ptr_width != usize::BITS as u8
            || !architecture_matches
            || hdr.reserved0 != 0
            || hdr.feature_bits_len as usize != abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1
            || hdr.header_len as usize != expected_header_len
            || total_len < expected_header_len
            || total_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1
        {
            return None;
        }
        let features = unsafe { hdr.feature_bits() };
        let required_features = if cfg!(target_arch = "wasm32") {
            abi::version::EXO_ABI_FEATURE_BOOTINFO_TLV
        } else {
            abi::version::EXO_ABI_FEATURE_BOOTINFO_TLV
                | abi::version::EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1
        };
        if features.first().copied().unwrap_or(0) & required_features != required_features {
            return None;
        }
        Some(hdr)
    }

    fn header(&self) -> Option<&ExoAbiHeaderV1> {
        self.validated_records().map(|records| records.header)
    }

    pub fn is_valid_tlv(&self) -> bool {
        self.header().is_some()
    }

    fn validated_records(&self) -> Option<ValidatedBootRecords<'_>> {
        let hdr = self.raw_header()?;
        let total_len = hdr.bootinfo_len as usize;
        let blob =
            unsafe { core::slice::from_raw_parts(self as *const BootInfo as *const u8, total_len) };
        abi::bootinfo::validate_bootinfo_blob_structure_v1(blob).ok()?;

        let advertised = unsafe { hdr.feature_bits() }.first().copied().unwrap_or(0);
        let implemented = abi::version::exo_abi_feature_word_for_arch(hdr.arch_id);
        for (record_type, feature) in [
            (
                abi::bootinfo::BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1,
                abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1,
            ),
            (
                abi::bootinfo::BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
                abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1,
            ),
        ] {
            if self.raw_record(hdr, record_type).is_some()
                && (advertised & feature == 0 || implemented & feature == 0)
            {
                return None;
            }
        }

        let cap_bytes = self.raw_record(hdr, BOOTREC_CAP_ARRAY)?;
        let cap_count = cap_bytes.len() / core::mem::size_of::<crate::cap::Capability>();
        // The structural check above requires aligned records and whole CapTokens.
        let caps = unsafe {
            core::slice::from_raw_parts(
                cap_bytes.as_ptr().cast::<crate::cap::Capability>(),
                cap_count,
            )
        };
        if let Some(payload) = self.raw_record(hdr, abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1) {
            let Some(channels) = abi::net::BootNetSocketCapsV1::decode(payload) else {
                return None;
            };
            let cap_bytes = self.raw_record(hdr, BOOTREC_CAP_ARRAY).unwrap();
            let caps = unsafe {
                core::slice::from_raw_parts(
                    cap_bytes.as_ptr().cast::<crate::cap::Capability>(),
                    cap_count,
                )
            };
            if !channels.caps_match(caps) {
                return None;
            }
        }
        if let Some(payload) = self.raw_record(hdr, abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1) {
            let Some(view) = abi::pci_irq::View::parse(payload) else {
                return None;
            };
            if !view.caps_match(caps) {
                return None;
            }
            let Some(status) = self
                .raw_record(hdr, abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1)
                .and_then(abi::pci_irq::DiscoveryStatus::decode)
            else {
                return None;
            };
            if status.code != abi::pci_irq::DISCOVERY_READY
                || status.source_owner != view.header.source_owner
                || status.target_pid != view.header.target_pid
                || status.firmware_digest != view.header.firmware_digest
                || status.routed < u32::from(view.header.count)
            {
                return None;
            }
        }
        for record_type in [
            BOOTREC_INPUT_CAPS,
            BOOTREC_STORAGE_CAPS,
            BOOTREC_NET_CAPS,
            BOOTREC_TELEMETRY_RING_CAPS,
            BOOTREC_LOG_RING_CAPS,
        ] {
            if let Some(payload) = self.raw_record(hdr, record_type) {
                let range =
                    unsafe { core::ptr::read_unaligned(payload.as_ptr() as *const BootCapRangeV1) };
                if !cap_range_is_valid(range, cap_count) {
                    return None;
                }
            }
        }
        if let Some(payload) = self.raw_record(hdr, BOOTREC_SPAWN_RING_CAPS) {
            let ranges = unsafe {
                core::ptr::read_unaligned(payload.as_ptr() as *const BootSpawnRingCapsV1)
            };
            if !cap_range_is_valid(ranges.req, cap_count)
                || !cap_range_is_valid(ranges.resp, cap_count)
            {
                return None;
            }
        }
        let dma_view = if let Some(payload) = self.raw_record(hdr, BOOTREC_DMA_POOL_GRANTS) {
            Some(unsafe { self.validate_dma_pool_grants_payload(hdr, payload, caps) }.ok()?)
        } else {
            None
        };
        if let Some(payload) =
            self.raw_record(hdr, abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1)
        {
            let Some(grant) = abi::input_evidence::Grant::decode(payload) else {
                return None;
            };
            if !grant.valid(caps) {
                return None;
            }
            let selected = &caps
                [grant.range.offset as usize..(grant.range.offset + grant.range.count) as usize];
            // Grant::valid checked that these nonempty RAM resource IDs are consecutive.
            let input_ids = selected.first()?.res_id..=selected.last()?.res_id;
            let is_input_page = |res_id: u32| input_ids.contains(&res_id);
            for kind in [
                BOOTREC_TELEMETRY_RING_CAPS,
                BOOTREC_LOG_RING_CAPS,
                BOOTREC_INPUT_CAPS,
                BOOTREC_STORAGE_CAPS,
                BOOTREC_NET_CAPS,
            ] {
                if let Some(bytes) = self.raw_record(hdr, kind) {
                    let range = unsafe {
                        core::ptr::read_unaligned(bytes.as_ptr().cast::<BootCapRangeV1>())
                    };
                    if caps[range.offset as usize..(range.offset + range.count) as usize]
                        .iter()
                        .any(|cap| is_input_page(cap.res_id))
                    {
                        return None;
                    }
                }
            }
            if let Some(view) = dma_view.as_ref() {
                for range in view.entries {
                    // DMA payload validation also checked every PFN in this grant.
                    let pages = &caps[range.offset as usize..(range.offset + range.count) as usize];
                    if pages.first()?.res_id <= *input_ids.end()
                        && *input_ids.start() <= pages.last()?.res_id
                    {
                        return None;
                    }
                }
            }
            if let Some(bytes) = self.raw_record(hdr, BOOTREC_SPAWN_RING_CAPS) {
                let spawn = unsafe {
                    core::ptr::read_unaligned(bytes.as_ptr().cast::<BootSpawnRingCapsV1>())
                };
                for range in [spawn.req, spawn.resp] {
                    if caps[range.offset as usize..(range.offset + range.count) as usize]
                        .iter()
                        .any(|cap| is_input_page(cap.res_id))
                    {
                        return None;
                    }
                }
            }
        }
        Some(ValidatedBootRecords {
            header: hdr,
            caps,
            dma: dma_view,
        })
    }

    /// Validated projection data only. The receiver must still authenticate
    /// the actual Kernel holder when registering DMA; this view issues no lease.
    pub fn iommu_bindings_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<Option<abi::iommu_bootinfo::BindingGrantsViewV2<'_>>, crate::Error> {
        let header = self.header().ok_or(crate::Error::InvalidArgument)?;
        let Some(payload) = self.raw_record(header, abi::bootinfo::BOOTREC_IOMMU_BINDING_GRANTS_V2)
        else {
            return Ok(None);
        };
        let view = abi::iommu_bootinfo::BindingGrantsViewV2::parse(payload)
            .map_err(|_| crate::Error::InvalidArgument)?;
        if view.header.target_pid != pid || view.header.target_namespace != namespace {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(view))
    }

    pub fn iommu_binding_for_endpoint(
        &self,
        pid: u32,
        namespace: u32,
        endpoint: u32,
        purpose: u32,
    ) -> Result<abi::iommu_bootinfo::BindingGrantEntryV2, crate::Error> {
        self.iommu_bindings_for_target(pid, namespace)?
            .and_then(|view| view.for_endpoint(endpoint, purpose))
            .ok_or(crate::Error::PermissionDenied)
    }

    /// Data association only. A real complete Kernel projection and normal
    /// Binding/RAM authentication are required before any register or DMA use.
    /// Immutable firmware metadata plus exact tokens. BIND still authenticates
    /// actual CAP/RES ownership; this parser cannot grant it.
    pub fn pci_irq_grants_for_target(
        &self,
        target_pid: u32,
    ) -> Result<Option<abi::pci_irq::View<'_>>, crate::Error> {
        if !self.is_valid_tlv() {
            return Err(crate::Error::InvalidArgument);
        }
        let Some(record) = self.find_record(abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1) else {
            return Ok(None);
        };
        let view =
            abi::pci_irq::View::parse(record.payload).ok_or(crate::Error::InvalidArgument)?;
        if view.header.target_pid != target_pid {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(view))
    }
    pub fn pci_irq_discovery_for_target(
        &self,
        target_pid: u32,
    ) -> Result<Option<abi::pci_irq::DiscoveryStatus>, crate::Error> {
        if !self.is_valid_tlv() {
            return Err(crate::Error::InvalidArgument);
        }
        let Some(record) = self.find_record(abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1) else {
            return Ok(None);
        };
        let value = abi::pci_irq::DiscoveryStatus::decode(record.payload)
            .ok_or(crate::Error::InvalidArgument)?;
        if value.target_pid != target_pid {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(value))
    }
    pub fn input_transports_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<Option<abi::iommu_bootinfo::InputTransportsViewV2<'_>>, crate::Error> {
        let header = self.header().ok_or(crate::Error::InvalidArgument)?;
        let bindings = self.iommu_bindings_for_target(pid, namespace)?;
        let Some(payload) = self.raw_record(header, abi::bootinfo::BOOTREC_INPUT_TRANSPORTS_V2)
        else {
            if bindings.as_ref().is_some_and(|b| {
                b.iter()
                    .any(|e| e.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
            }) {
                return Err(crate::Error::PermissionDenied);
            }
            return Ok(None);
        };
        let view = abi::iommu_bootinfo::InputTransportsViewV2::parse(payload)
            .map_err(|_| crate::Error::InvalidArgument)?;
        if view.header.target_pid != pid
            || view.header.target_namespace != namespace
            || !bindings.as_ref().is_some_and(|b| view.matches_bindings(b))
        {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(view))
    }

    /// Singleton GPU proposal associated with exactly one DISPLAY Binding.
    /// Missing or unmatched records fail closed; this grants no holder or DMA.
    pub fn graphics_transport_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<Option<abi::graphics_bootinfo::GraphicsTransportV1>, crate::Error> {
        self.pci_transport_for_target(pid, namespace, abi::bootinfo::BOOTREC_GRAPHICS_TRANSPORT_V1)
    }

    fn storage_transport_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<Option<abi::virtio_pci_bootinfo::StorageTransportV1>, crate::Error> {
        if pid != crate::spawn_policy::STORAGEOS_PID {
            return Err(crate::Error::PermissionDenied);
        }
        self.pci_transport_for_target(pid, namespace, abi::bootinfo::BOOTREC_STORAGE_TRANSPORT_V1)
    }

    fn pci_transport_for_target<const PURPOSE: u32>(
        &self,
        pid: u32,
        namespace: u32,
        record_type: u16,
    ) -> Result<Option<abi::virtio_pci_bootinfo::PciTransportV1<PURPOSE>>, crate::Error> {
        if !self.is_valid_tlv() {
            return Err(crate::Error::InvalidArgument);
        }
        let header = self.header().ok_or(crate::Error::InvalidArgument)?;
        let bindings = self.iommu_bindings_for_target(pid, namespace)?;
        let required = bindings
            .as_ref()
            .is_some_and(|view| view.iter().any(|entry| entry.purpose == PURPOSE));
        let Some(bytes) = self.raw_record(header, record_type) else {
            return if required {
                Err(crate::Error::PermissionDenied)
            } else {
                Ok(None)
            };
        };
        let record = abi::virtio_pci_bootinfo::PciTransportV1::parse(bytes)
            .map_err(|_| crate::Error::InvalidArgument)?;
        if record.header.target_pid != pid
            || record.header.target_namespace != namespace
            || !bindings
                .as_ref()
                .is_some_and(|view| record.matches_bindings(view))
        {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(record))
    }

    /// Query the actual current-caller window once. The observer receives the
    /// original status/descriptor before translation or validation; copied
    /// results are data and never substitute for the retained service lifetime.
    pub fn graphics_transport_descriptor_for_target(
        &self,
        pid: u32,
        namespace: u32,
        observer: impl FnOnce(isize, &abi::endpoint_mmio::Descriptor),
    ) -> Result<
        (
            abi::graphics_bootinfo::GraphicsTransportEntryV1,
            abi::endpoint_mmio::Descriptor,
        ),
        crate::Error,
    > {
        let entry = self
            .graphics_transport_for_target(pid, namespace)?
            .ok_or(crate::Error::PermissionDenied)?
            .entry;
        observe_pci_window(entry, query_self_pci_window, observer)
    }

    /// A network driver may use only its own window and exact binding.
    pub(crate) fn network_transport_descriptor_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<
        Option<(
            abi::virtio_pci_bootinfo::NetworkTransportEntryV1,
            abi::endpoint_mmio::Descriptor,
        )>,
        crate::Error,
    > {
        if pid != crate::spawn_policy::NETWORKOS_PID {
            return Err(crate::Error::PermissionDenied);
        }
        self.pci_transport_for_target::<{ abi::iommu_bootinfo::PURPOSE_NETWORK }>(
            pid,
            namespace,
            abi::bootinfo::BOOTREC_NETWORK_TRANSPORT_V1,
        )?
        .map(|record| observe_pci_window(record.entry, query_self_pci_window, |_, _| {}))
        .transpose()
    }

    /// Match the StorageOS proposal to the actual current address space.
    pub fn storage_transport_descriptor_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<
        Option<(
            abi::virtio_pci_bootinfo::StorageTransportEntryV1,
            abi::endpoint_mmio::Descriptor,
        )>,
        crate::Error,
    > {
        self.storage_transport_for_target(pid, namespace)?
            .map(|record| observe_pci_window(record.entry, query_self_pci_window, |_, _| {}))
            .transpose()
    }

    /// Immutable target/binding association only. Actual EventTx grants and
    /// authenticated zero-counter baseline are still required by the service.
    pub fn input_lifecycle_for_target(
        &self,
        pid: u32,
        namespace: u32,
    ) -> Result<Option<abi::input_lifecycle::InputLifecycleGrantV1>, crate::Error> {
        let header = self.header().ok_or(crate::Error::InvalidArgument)?;
        let bindings = self.iommu_bindings_for_target(pid, namespace)?;
        let required = bindings.as_ref().is_some_and(|view| {
            view.iter()
                .any(|entry| entry.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
        });
        let Some(payload) = self.raw_record(header, abi::bootinfo::BOOTREC_INPUT_LIFECYCLE_V1)
        else {
            return if required {
                Err(crate::Error::PermissionDenied)
            } else {
                Ok(None)
            };
        };
        let record = abi::input_lifecycle::InputLifecycleGrantV1::parse(payload)
            .ok_or(crate::Error::InvalidArgument)?;
        let bindings = bindings.ok_or(crate::Error::PermissionDenied)?;
        let digest = abi::input_lifecycle::binding_set_digest(bindings.iter())
            .ok_or(crate::Error::PermissionDenied)?;
        if !record.matches_target(pid, namespace, digest)
            || record.grantor_pid != bindings.header.grantor_pid
        {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Some(record))
    }

    /// Observe one actual current-caller Kernel window and match its complete
    /// descriptor to the immutable proposal. Returns data, not a lease or DMA
    /// authorization; callers still retain their service/queue lifetime.
    pub fn input_transport_descriptor_for_target(
        &self,
        pid: u32,
        namespace: u32,
        endpoint: u32,
    ) -> Result<
        (
            abi::iommu_bootinfo::InputTransportEntryV2,
            abi::endpoint_mmio::Descriptor,
        ),
        crate::Error,
    > {
        let entry = self
            .input_transports_for_target(pid, namespace)?
            .and_then(|view| view.iter().find(|entry| entry.endpoint == endpoint))
            .ok_or(crate::Error::PermissionDenied)?;
        observe_input_window(entry, |virtual_start| {
            let mut descriptor = abi::endpoint_mmio::Descriptor::default();
            let status = unsafe {
                crate::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    abi::endpoint_mmio::QUERY_SELF_WINDOW,
                    virtual_start as usize,
                    &mut descriptor as *mut abi::endpoint_mmio::Descriptor as usize,
                )
            };
            (status, descriptor)
        })
    }

    fn raw_record<'a>(&'a self, hdr: &ExoAbiHeaderV1, record_type: u16) -> Option<&'a [u8]> {
        let base = unsafe { (self as *const BootInfo as *const u8).add(hdr.header_len as usize) };
        let len = hdr.bootinfo_len as usize - hdr.header_len as usize;
        for record in unsafe { BootRecordIter::new(base, len) } {
            if record.header.record_type == BOOTREC_END {
                return None;
            }
            if record.header.record_type == record_type {
                return Some(record.payload);
            }
        }
        None
    }

    fn record_iter(&self) -> Option<BootRecordIter<'_>> {
        let hdr = self.header()?;
        let header_len = hdr.header_len as usize;
        let total_len = (hdr.bootinfo_len as usize).checked_sub(header_len)?;
        let base = unsafe { (self as *const BootInfo as *const u8).add(header_len) };
        Some(unsafe { BootRecordIter::new(base, total_len) })
    }

    fn find_record(&self, record_type: u16) -> Option<abi::bootinfo::BootRecordView<'_>> {
        for rec in self.record_iter()? {
            if rec.header.record_type == BOOTREC_END && rec.header.len == 0 {
                break;
            }
            if rec.header.record_type != record_type {
                continue;
            }
            if rec.header.version != BOOTREC_VERSION_V1 {
                continue;
            }
            return Some(rec);
        }
        None
    }

    pub fn rootfs_info(&self) -> Option<BootRootFsInfo> {
        let rec = self.find_record(BOOTREC_ROOTFS)?;
        if rec.payload.len() < core::mem::size_of::<BootRootFsV1>() {
            return None;
        }
        let hdr = unsafe { core::ptr::read_unaligned(rec.payload.as_ptr() as *const BootRootFsV1) };
        let base = rec.payload.as_ptr() as usize;
        let total = rec.payload.len();
        let source = read_str_from_payload(base, total, hdr.source_off, hdr.source_len)?;
        let options = read_str_from_payload(base, total, hdr.options_off, hdr.options_len)?;
        Some(BootRootFsInfo {
            kind: hdr.kind,
            flags: hdr.flags,
            source,
            options,
        })
    }

    pub fn mount_table(&self) -> Option<alloc::vec::Vec<BootMountInfo>> {
        let rec = self.find_record(BOOTREC_MOUNT_TABLE)?;
        if rec.payload.len() < core::mem::size_of::<BootMountTableHeaderV1>() {
            return None;
        }
        let hdr = unsafe {
            core::ptr::read_unaligned(rec.payload.as_ptr() as *const BootMountTableHeaderV1)
        };
        let count = hdr.count as usize;
        let header_bytes = core::mem::size_of::<BootMountTableHeaderV1>();
        let record_bytes = core::mem::size_of::<BootMountRecordV1>();
        if header_bytes + count * record_bytes > rec.payload.len() {
            return None;
        }
        let base = rec.payload.as_ptr() as usize;
        let total = rec.payload.len();
        let mut out = alloc::vec::Vec::with_capacity(count);
        for i in 0..count {
            let off = header_bytes + i * record_bytes;
            let entry =
                unsafe { core::ptr::read_unaligned((base + off) as *const BootMountRecordV1) };
            let source = read_str_from_payload(base, total, entry.source_off, entry.source_len)?;
            let target = read_str_from_payload(base, total, entry.target_off, entry.target_len)?;
            let fstype = read_str_from_payload(base, total, entry.fstype_off, entry.fstype_len)?;
            let options = read_str_from_payload(base, total, entry.options_off, entry.options_len)?;
            out.push(BootMountInfo {
                kind: entry.kind,
                flags: entry.flags,
                source,
                target,
                fstype,
                options,
            });
        }
        Some(out)
    }

    pub fn abi_major(&self) -> u16 {
        self.header().map(|h| h.abi_major).unwrap_or(0)
    }

    pub fn abi_minor(&self) -> u16 {
        self.header().map(|h| h.abi_minor).unwrap_or(0)
    }

    pub fn abi_features(&self) -> Option<&[u64]> {
        let hdr = self.header()?;
        let feat_bytes = ExoAbiHeaderV1::feature_bits_bytes(hdr.feature_bits_len);
        let needed = ExoAbiHeaderV1::header_size().saturating_add(feat_bytes);
        if (hdr.header_len as usize) < needed {
            return None;
        }
        Some(unsafe { hdr.feature_bits() })
    }

    pub fn has_abi_feature(&self, bit: u64) -> bool {
        self.abi_features()
            .map(|bits| bits.iter().any(|v| (v & bit) != 0))
            .unwrap_or(false)
    }

    pub fn mem_bytes_total(&self) -> u64 {
        if let Some(rec) = self.find_record(BOOTREC_MEM_TOTAL) {
            if rec.payload.len() == core::mem::size_of::<u64>() {
                unsafe {
                    return core::ptr::read_unaligned(rec.payload.as_ptr() as *const u64);
                }
            }
        }
        0
    }

    pub fn cap_count(&self) -> u32 {
        self.validated_records()
            .map_or(0, |records| records.caps.len() as u32)
    }

    /// Returns the slice of capability entries.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that the bootinfo page and the capability array
    /// it references remain mapped and valid for the returned slice lifetime.
    pub unsafe fn cap_array(&self) -> &[crate::cap::Capability] {
        self.validated_records()
            .map_or(&EMPTY_CAPS, |records| records.caps)
    }

    /// Return the protected-endpoint grant payload only through the normal
    /// feature-aware BootInfo validation path.
    ///
    /// The disconnected Phase-5 parser tests operate on explicit byte slices;
    /// production code must not use a raw-record bypass while the feature is
    /// unadvertised.
    #[cfg(any(test, target_os = "none", target_os = "unknown"))]
    pub(crate) fn producer_isolated_spsc_grants_payload_v1(&self) -> Option<&[u8]> {
        self.find_record(abi::bootinfo::BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1)
            .map(|record| record.payload)
    }

    /// Read the initial-image export grant through the feature-aware BootInfo
    /// path and check the expected request shape, region projection, and PID.
    /// The returned copy is checked wire data, not a capability or live export
    /// owner; it does not authenticate a token or admit a host peer.
    /// Mechanism availability does not require this image to have an export:
    /// `Ok(None)` means the valid BootInfo contains no export record. Invalid
    /// BootInfo or a present but invalid/unsupported grant returns an error.
    ///
    /// # Safety
    ///
    /// The BootInfo mapping must remain readable and immutable for this call,
    /// as for [`Self::cap_array`]. For production use, the caller must retain
    /// the actual Kernel-sealed BootInfo mapping for this process.
    /// `expected_target_pid` must come from the process's actual identity and
    /// the request from its creation policy, not from this grant. The sealed
    /// grant's creation digest is checked as Kernel-authored metadata; it is
    /// not an independent origin witness. Byte validation cannot establish that
    /// origin or replace Kernel capability and live mapping checks. Event
    /// rate/burst are not separately projected by this grant.
    pub unsafe fn initial_image_export_grant_v1(
        &self,
        expected_request: &abi::initial_image_export::InitialImageExportRequestV1,
        expected_target_pid: u32,
    ) -> Result<Option<abi::initial_image_export::InitialImageExportBootGrantV1>, crate::Error>
    {
        let records = self
            .validated_records()
            .ok_or(crate::Error::InvalidArgument)?;
        let Some(payload) = self.raw_record(
            records.header,
            abi::bootinfo::BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
        ) else {
            return Ok(None);
        };
        checked_initial_image_export_grant_payload_v1(
            payload,
            records.caps,
            expected_request,
            expected_target_pid,
        )
        .map(Some)
        .ok_or(crate::Error::InvalidArgument)
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn input_caps(&self) -> &[crate::cap::Capability] {
        unsafe {
            self.cap_slice_tlv(BOOTREC_INPUT_CAPS)
                .unwrap_or(&EMPTY_CAPS)
        }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn storage_caps(&self) -> &[crate::cap::Capability] {
        unsafe {
            self.cap_slice_tlv(BOOTREC_STORAGE_CAPS)
                .unwrap_or(&EMPTY_CAPS)
        }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn home_page_caps(&self) -> &[crate::cap::Capability] {
        unsafe {
            self.cap_slice_tlv(abi::bootinfo::BOOTREC_HOME_PAGE_CAPS_V1)
                .unwrap_or(&EMPTY_CAPS)
        }
    }

    /// # Safety
    /// The caller must retain the mapped BootInfo for the returned slice.
    pub unsafe fn net_caps(&self) -> &[crate::cap::Capability] {
        unsafe { self.cap_slice_tlv(BOOTREC_NET_CAPS).unwrap_or(&EMPTY_CAPS) }
    }

    /// Reads the notification token from its dedicated BootInfo record.
    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn net_admission_notify(&self) -> Option<crate::cap::Capability> {
        let record = self.find_record(abi::bootinfo::BOOTREC_NET_ADMISSION_NOTIFY_V1)?;
        if record.payload.len() != core::mem::size_of::<abi::bootinfo::BootCapability>() {
            return None;
        }
        let token = unsafe {
            core::ptr::read_unaligned(
                record
                    .payload
                    .as_ptr()
                    .cast::<abi::bootinfo::BootCapability>(),
            )
        };
        Some(crate::cap::Capability {
            res_id: token.res_id,
            rights: token.rights,
            mac: token.mac,
        })
    }

    /// Reads socket channel geometry and checks each token against the cap array.
    ///
    /// # Safety
    /// The BootInfo mapping must remain readable as required by [`Self::cap_array`].
    pub unsafe fn net_socket_channels(&self) -> Result<Option<abi::net::BootNetSocketCapsV1>, ()> {
        let Some(record) = self.find_record(abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1) else {
            return Ok(None);
        };
        let channels = abi::net::BootNetSocketCapsV1::decode(record.payload).ok_or(())?;
        if !channels.caps_match(unsafe { self.cap_array() }) {
            return Err(());
        }
        Ok(Some(channels))
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn telemetry_ring_caps(&self) -> Option<&[crate::cap::Capability]> {
        unsafe { self.cap_slice_tlv(BOOTREC_TELEMETRY_RING_CAPS) }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn log_ring_caps(&self) -> Option<&[crate::cap::Capability]> {
        unsafe { self.cap_slice_tlv(BOOTREC_LOG_RING_CAPS) }
    }

    /// # Safety
    /// The immutable BootInfo and its cap array must remain readable. Returned
    /// data does not authenticate a CapTable holder or create CPU mapping rights.
    pub unsafe fn input_evidence_caps(
        &self,
        target_pid: u32,
        purpose: u32,
    ) -> Result<Option<(abi::input_evidence::Grant, &[crate::cap::Capability])>, ()> {
        let records = self.validated_records().ok_or(())?;
        let Some(payload) = self.raw_record(
            records.header,
            abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1,
        ) else {
            return Ok(None);
        };
        let grant = abi::input_evidence::Grant::decode(payload).ok_or(())?;
        if grant.target_pid != target_pid || grant.purpose != purpose {
            return Err(());
        }
        Ok(Some((grant, records.cap_range(grant.range).ok_or(())?)))
    }

    /// # Safety
    ///
    /// The caller must guarantee that the bootinfo record payload is readable for
    /// the duration of this call.
    pub unsafe fn spawn_ring_caps(&self) -> Option<BootSpawnRingCapsV1> {
        unsafe {
            let rec = self.find_record(BOOTREC_SPAWN_RING_CAPS)?;
            if rec.payload.len() < core::mem::size_of::<BootSpawnRingCapsV1>() {
                return None;
            }
            Some(core::ptr::read_unaligned(
                rec.payload.as_ptr() as *const BootSpawnRingCapsV1
            ))
        }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::cap_array`].
    pub unsafe fn spawn_ring_cap_slices(
        &self,
    ) -> Option<(&[crate::cap::Capability], &[crate::cap::Capability])> {
        unsafe {
            let records = self.validated_records()?;
            let payload = self.raw_record(records.header, BOOTREC_SPAWN_RING_CAPS)?;
            let caps = core::ptr::read_unaligned(payload.as_ptr().cast::<BootSpawnRingCapsV1>());
            let count = kagiroi_rt::spawn::SPAWN_RING_PAGE_COUNT as u32;
            let req_end = caps.req.offset.checked_add(caps.req.count)?;
            let resp_end = caps.resp.offset.checked_add(caps.resp.count)?;
            if caps.req.count != count || caps.resp.count != count || req_end != caps.resp.offset {
                return None;
            }
            // The typed spawn range is dedicated CPU RAM. Do not substitute a
            // framebuffer/device, telemetry/log or DMA projection with similar
            // capability bits. Actual mapping still authenticates each token.
            let overlaps = |range: BootCapRangeV1| -> bool {
                let Some(end) = range.offset.checked_add(range.count) else {
                    return true;
                };
                range.count != 0 && range.offset < resp_end && end > caps.req.offset
            };
            for kind in [
                BOOTREC_INPUT_CAPS,
                BOOTREC_STORAGE_CAPS,
                BOOTREC_NET_CAPS,
                BOOTREC_TELEMETRY_RING_CAPS,
                BOOTREC_LOG_RING_CAPS,
            ] {
                if let Some(payload) = self.raw_record(records.header, kind) {
                    let range =
                        core::ptr::read_unaligned(payload.as_ptr().cast::<BootCapRangeV1>());
                    if overlaps(range) {
                        return None;
                    }
                }
            }
            if let Some(grants) = &records.dma {
                if grants.entries.iter().any(|grant| {
                    overlaps(BootCapRangeV1 {
                        offset: grant.offset,
                        count: grant.count,
                    })
                }) {
                    return None;
                }
            }
            let req = records.cap_range(caps.req)?;
            let resp = records.cap_range(caps.resp)?;
            Some((req, resp))
        }
    }

    /// Validates and returns the immutable exact DMA pool grant inventory.
    ///
    /// The record carries resource grants only. Consumer-role assignment is a
    /// libOS policy and is intentionally absent from the ABI.
    pub unsafe fn dma_pool_grants_view(
        &self,
    ) -> core::result::Result<BootDmaPoolGrantsView<'_>, BootDmaPoolGrantError> {
        self.validated_records()
            .ok_or(BootDmaPoolGrantError::InvalidSchema)?
            .dma
            .ok_or(BootDmaPoolGrantError::MissingRecord)
    }

    unsafe fn validate_dma_pool_grants_payload<'a>(
        &'a self,
        boot_header: &ExoAbiHeaderV1,
        payload: &'a [u8],
        caps: &'a [crate::cap::Capability],
    ) -> core::result::Result<BootDmaPoolGrantsView<'a>, BootDmaPoolGrantError> {
        unsafe {
            let header_len = core::mem::size_of::<BootDmaPoolGrantsHeaderV1>();
            if payload.len() < header_len {
                return Err(BootDmaPoolGrantError::InvalidSchema);
            }
            let header =
                core::ptr::read_unaligned(payload.as_ptr() as *const BootDmaPoolGrantsHeaderV1);
            if header.schema_version != BOOT_DMA_POOL_GRANT_SCHEMA_V1
                || header.entry_size as usize != core::mem::size_of::<BootDmaPoolGrantV1>()
                || header.entry_count == 0
                || header.reserved0 != 0
                || header.reserved1 != [0; 3]
                || header.reserved2 != 0
                || header.abi_major != boot_header.abi_major
                || header.abi_minor != boot_header.abi_minor
                || header.arch_id != boot_header.arch_id
                || (header.grantor_pid != abi::bootinfo::BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1
                    && !abi::proc::exact_pid_identity_is_valid_v1(header.grantor_pid))
            {
                return Err(BootDmaPoolGrantError::InvalidSchema);
            }
            let entries_len = usize::from(header.entry_count)
                .checked_mul(core::mem::size_of::<BootDmaPoolGrantV1>())
                .ok_or(BootDmaPoolGrantError::InvalidSchema)?;
            if header_len.checked_add(entries_len) != Some(payload.len()) {
                return Err(BootDmaPoolGrantError::InvalidSchema);
            }
            let entries = core::slice::from_raw_parts(
                payload.as_ptr().add(header_len) as *const BootDmaPoolGrantV1,
                usize::from(header.entry_count),
            );
            if boot_dma_pool_canonical_digest(entries) != header.canonical_digest
                || boot_dma_pool_record_identity(
                    header.abi_major,
                    header.abi_minor,
                    header.arch_id,
                    header.grantor_pid,
                    header.canonical_digest,
                ) != header.record_identity
            {
                return Err(BootDmaPoolGrantError::InvalidDigest);
            }
            let required = crate::cap::Rights::R
                | crate::cap::Rights::W
                | crate::cap::Rights::M
                | crate::cap::Rights::D;
            for (index, entry) in entries.iter().copied().enumerate() {
                if !abi::proc::exact_pid_identity_is_valid_v1(entry.owner_pid) {
                    return Err(BootDmaPoolGrantError::InvalidSchema);
                }
                if entry.generation != abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1 {
                    return Err(BootDmaPoolGrantError::StaleGeneration);
                }
                if entry.count == 0 {
                    return Err(BootDmaPoolGrantError::InvalidRange);
                }
                let range = BootCapRangeV1 {
                    offset: entry.offset,
                    count: entry.count,
                };
                let start = usize::try_from(range.offset)
                    .map_err(|_| BootDmaPoolGrantError::InvalidRange)?;
                let count = usize::try_from(range.count)
                    .map_err(|_| BootDmaPoolGrantError::InvalidRange)?;
                let end = start
                    .checked_add(count)
                    .ok_or(BootDmaPoolGrantError::InvalidRange)?;
                let page_caps = caps
                    .get(start..end)
                    .ok_or(BootDmaPoolGrantError::InvalidRange)?;
                if boot_dma_capability_digest(page_caps) != entry.capability_digest
                    || boot_dma_grant_id(
                        entry.owner_pid,
                        entry.generation,
                        entry.offset,
                        entry.count,
                        entry.capability_digest,
                    ) != entry.grant_id
                {
                    return Err(BootDmaPoolGrantError::InvalidDigest);
                }
                let mut first_pfn = None;
                for (cap_index, cap) in page_caps.iter().copied().enumerate() {
                    let res = crate::resid::ResId(cap.res_id);
                    if res.ty() != 0
                        || !crate::cap::Rights::from_bits_truncate(cap.rights).contains(required)
                    {
                        return Err(BootDmaPoolGrantError::MissingDmaRights);
                    }
                    let pfn = u64::from(res.payload());
                    let base = *first_pfn.get_or_insert(pfn);
                    let cap_index = u64::try_from(cap_index)
                        .map_err(|_| BootDmaPoolGrantError::InvalidRange)?;
                    if base.checked_add(cap_index) != Some(pfn) {
                        return Err(BootDmaPoolGrantError::NonContiguous);
                    }
                }
                let left_end = entry
                    .offset
                    .checked_add(entry.count)
                    .ok_or(BootDmaPoolGrantError::InvalidRange)?;
                for other in entries.iter().take(index).copied() {
                    if other.grant_id == entry.grant_id {
                        return Err(BootDmaPoolGrantError::DuplicateGrant);
                    }
                    let right_end = other
                        .offset
                        .checked_add(other.count)
                        .ok_or(BootDmaPoolGrantError::InvalidRange)?;
                    if entry.offset < right_end && other.offset < left_end {
                        return Err(BootDmaPoolGrantError::OverlappingGrant);
                    }
                }
            }
            Ok(BootDmaPoolGrantsView {
                provenance: BootDmaPoolProvenanceV1 {
                    record_identity: header.record_identity,
                    canonical_digest: header.canonical_digest,
                    grantor_pid: header.grantor_pid,
                },
                entries,
                caps,
            })
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the ACPI RSDP bootinfo record, if present,
    /// is readable for the duration of this call.
    pub unsafe fn acpi_rsdp(&self) -> Option<BootAcpiRsdpV1> {
        unsafe {
            let rec = self.find_record(BOOTREC_ACPI_RSDP)?;
            if rec.payload.len() < core::mem::size_of::<BootAcpiRsdpV1>() {
                return None;
            }
            Some(core::ptr::read_unaligned(
                rec.payload.as_ptr() as *const BootAcpiRsdpV1
            ))
        }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::acpi_rsdp`].
    pub unsafe fn acpi_rsdp_phys(&self) -> Option<u64> {
        unsafe {
            self.acpi_rsdp()
                .map(|rsdp| rsdp.rsdp_phys)
                .filter(|addr| *addr != 0)
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the ACPI table record remains mapped and
    /// valid for the returned slice lifetime.
    pub unsafe fn acpi_tables(&self) -> Option<&[BootAcpiTableEntryV1]> {
        unsafe {
            let rec = self.find_record(BOOTREC_ACPI_TABLES)?;
            let entry_size = core::mem::size_of::<BootAcpiTableEntryV1>();
            if entry_size == 0 {
                return None;
            }
            let count = rec.payload.len() / entry_size;
            let ptr = rec.payload.as_ptr() as *const BootAcpiTableEntryV1;
            Some(core::slice::from_raw_parts(ptr, count))
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the DTB bootinfo record, if present, is
    /// readable for the duration of this call.
    pub unsafe fn dtb_info(&self) -> Option<BootDtbV1> {
        unsafe {
            let rec = self.find_record(BOOTREC_DTB)?;
            if rec.payload.len() < core::mem::size_of::<BootDtbV1>() {
                return None;
            }
            Some(core::ptr::read_unaligned(
                rec.payload.as_ptr() as *const BootDtbV1
            ))
        }
    }

    /// # Safety
    ///
    /// The caller must uphold the same bootinfo mapping validity requirements as
    /// [`Self::dtb_info`].
    pub unsafe fn dtb_phys(&self) -> Option<u64> {
        unsafe {
            self.dtb_info().and_then(|dtb| {
                if dtb.dtb_phys == 0 {
                    None
                } else {
                    Some(dtb.dtb_phys)
                }
            })
        }
    }

    unsafe fn cap_slice_tlv(&self, record_type: u16) -> Option<&[crate::cap::Capability]> {
        let records = self.validated_records()?;
        let payload = self.raw_record(records.header, record_type)?;
        let range = unsafe { core::ptr::read_unaligned(payload.as_ptr().cast::<BootCapRangeV1>()) };
        records.cap_range(range)
    }

    /// # Safety
    ///
    /// The caller must guarantee that the validated VIRTIO bootinfo payload
    /// remains mapped and valid for the returned reference lifetime.
    pub unsafe fn virtio_header(&self) -> &BootVirtioHeader {
        unsafe {
            if let Some(rec) = self.find_record(BOOTREC_VIRTIO) {
                if rec.payload.len() >= core::mem::size_of::<BootVirtioHeader>() {
                    return &*(rec.payload.as_ptr() as *const BootVirtioHeader);
                }
            }
            &EMPTY_VIRTIO_HEADER
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the VIRTIO device table remains mapped and
    /// valid for the returned slice lifetime.
    pub unsafe fn virtio_devices(&self) -> &[BootVirtioDevice] {
        unsafe {
            if let Some(rec) = self.find_record(BOOTREC_VIRTIO) {
                let header_size = core::mem::size_of::<BootVirtioHeader>();
                if rec.payload.len() < header_size {
                    return &[];
                }
                let header = &*(rec.payload.as_ptr() as *const BootVirtioHeader);
                let devices_ptr = rec.payload.as_ptr().add(header_size) as *const BootVirtioDevice;
                let max =
                    (rec.payload.len() - header_size) / core::mem::size_of::<BootVirtioDevice>();
                let count = core::cmp::min(header.device_count as usize, max);
                return core::slice::from_raw_parts(devices_ptr, count);
            }
            &[]
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the VIRTIO PCI config table remains mapped
    /// and valid for the returned slice lifetime.
    pub unsafe fn virtio_pci_configs(&self) -> &[BootVirtioPciConfig] {
        unsafe {
            if let Some(rec) = self.find_record(BOOTREC_VIRTIO) {
                let header_size = core::mem::size_of::<BootVirtioHeader>();
                if rec.payload.len() < header_size {
                    return &[];
                }
                let header = &*(rec.payload.as_ptr() as *const BootVirtioHeader);
                let devices_ptr = rec.payload.as_ptr().add(header_size) as *const BootVirtioDevice;
                let devices_max =
                    (rec.payload.len() - header_size) / core::mem::size_of::<BootVirtioDevice>();
                let device_count = core::cmp::min(header.device_count as usize, devices_max);
                let configs_ptr = devices_ptr.add(device_count) as *const BootVirtioPciConfig;
                let configs_bytes = rec.payload.len()
                    - header_size
                    - device_count * core::mem::size_of::<BootVirtioDevice>();
                let configs_max = configs_bytes / core::mem::size_of::<BootVirtioPciConfig>();
                let count = core::cmp::min(header.config_count as usize, configs_max);
                return core::slice::from_raw_parts(configs_ptr, count);
            }
            &[]
        }
    }

    /// # Safety
    ///
    /// The caller must guarantee that the validated framebuffer bootinfo
    /// payload remains mapped and valid for the returned reference lifetime.
    pub unsafe fn fb_info(&self) -> &BootFbInfo {
        unsafe {
            if let Some(rec) = self.find_record(BOOTREC_FB) {
                if rec.payload.len() >= core::mem::size_of::<BootFbInfo>() {
                    return &*(rec.payload.as_ptr() as *const BootFbInfo);
                }
            }
            &EMPTY_FB_INFO
        }
    }
}

fn observe_input_window(
    entry: abi::iommu_bootinfo::InputTransportEntryV2,
    query: impl FnOnce(u64) -> (isize, abi::endpoint_mmio::Descriptor),
) -> Result<
    (
        abi::iommu_bootinfo::InputTransportEntryV2,
        abi::endpoint_mmio::Descriptor,
    ),
    crate::Error,
> {
    if !entry.canonical() {
        return Err(crate::Error::InvalidArgument);
    }
    let (status, descriptor) = query(entry.virtual_start);
    if status != 0 {
        return Err(crate::Error::IOError);
    }
    if !entry.matches_descriptor(&descriptor) {
        return Err(crate::Error::PermissionDenied);
    }
    Ok((entry, descriptor))
}

fn query_self_pci_window(virtual_start: u64) -> (isize, abi::endpoint_mmio::Descriptor) {
    let mut descriptor = abi::endpoint_mmio::Descriptor::default();
    let status = unsafe {
        crate::raw_syscall3(
            abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
            abi::endpoint_mmio::QUERY_SELF_WINDOW,
            virtual_start as usize,
            &mut descriptor as *mut abi::endpoint_mmio::Descriptor as usize,
        )
    };
    (status, descriptor)
}

fn observe_pci_window<const PURPOSE: u32>(
    entry: abi::virtio_pci_bootinfo::PciTransportEntryV1<PURPOSE>,
    query: impl FnOnce(u64) -> (isize, abi::endpoint_mmio::Descriptor),
    observer: impl FnOnce(isize, &abi::endpoint_mmio::Descriptor),
) -> Result<
    (
        abi::virtio_pci_bootinfo::PciTransportEntryV1<PURPOSE>,
        abi::endpoint_mmio::Descriptor,
    ),
    crate::Error,
> {
    if !entry.canonical() {
        return Err(crate::Error::InvalidArgument);
    }
    let (status, descriptor) = query(entry.virtual_start);
    observer(status, &descriptor);
    if status != 0 {
        return Err(crate::Error::IOError);
    }
    if !entry.matches_descriptor(&descriptor) {
        return Err(crate::Error::PermissionDenied);
    }
    Ok((entry, descriptor))
}

#[cfg(test)]
mod graphics_window_tests {
    use super::*;
    use abi::graphics_bootinfo::{
        GraphicsTransportEntryV1 as Entry, GraphicsTransportV1 as Record,
    };
    use alloc::vec::Vec;
    fn entry() -> Entry {
        Entry {
            binding: abi::capability::CapToken {
                res_id: 0xf0000302,
                rights: 3,
                mac: 19,
            },
            endpoint: 40,
            endpoint_resource: 0xf0000102,
            endpoint_incarnation: 12,
            virtual_start: 0x336020000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 4096,
            notify_len: 128,
            notify_multiplier: 4,
            isr_offset: 8192,
            isr_len: 1,
            device_offset: 12288,
            device_len: 16,
        }
    }
    fn record() -> Record {
        Record::new(1, 2, 2, entry()).unwrap()
    }
    fn descriptor() -> abi::endpoint_mmio::Descriptor {
        let entry = entry();
        abi::endpoint_mmio::Descriptor {
            version: 1,
            size: 64,
            flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: 9,
            endpoint_resource: entry.endpoint_resource,
            endpoint: entry.endpoint,
            virtual_start: entry.virtual_start,
            byte_len: u64::from(entry.byte_len),
            permissions: 3,
            page_count: 4,
            endpoint_incarnation: entry.endpoint_incarnation,
            address_space_incarnation: 8,
        }
    }
    fn push_record(bytes: &mut Vec<u8>, tag: u16, payload: &[u8]) {
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes.resize((bytes.len() + 7) & !7, 0);
    }
    fn blob(bindings: Option<usize>, graphics: &[Record]) -> Vec<u64> {
        let header_len = core::mem::size_of::<ExoAbiHeaderV1>() + 8;
        let mut bytes = alloc::vec![0; header_len];
        push_record(&mut bytes, BOOTREC_CAP_ARRAY, &[]);
        if let Some(count) = bindings {
            let header = abi::iommu_bootinfo::BindingGrantsHeaderV2::new(1, 2, 2, count).unwrap();
            let mut payload = unsafe {
                core::slice::from_raw_parts(
                    (&header as *const abi::iommu_bootinfo::BindingGrantsHeaderV2).cast::<u8>(),
                    24,
                )
            }
            .to_vec();
            for n in 0..count {
                let entry = abi::iommu_bootinfo::BindingGrantEntryV2 {
                    binding: abi::capability::CapToken {
                        res_id: 0xf0000300 + n as u32,
                        rights: 3,
                        mac: 19,
                    },
                    endpoint: 24 + n as u32 * 8,
                    hardware_domain: 100 + n as u32,
                    binding_generation: 30 + n as u64,
                    purpose: if n < 2 {
                        abi::iommu_bootinfo::PURPOSE_INPUT
                    } else {
                        abi::iommu_bootinfo::PURPOSE_DISPLAY
                    },
                    reserved0: 0,
                };
                payload.extend_from_slice(unsafe {
                    core::slice::from_raw_parts(
                        (&entry as *const abi::iommu_bootinfo::BindingGrantEntryV2).cast::<u8>(),
                        40,
                    )
                });
            }
            push_record(
                &mut bytes,
                abi::bootinfo::BOOTREC_IOMMU_BINDING_GRANTS_V2,
                &payload,
            );
        }
        for record in graphics {
            push_record(
                &mut bytes,
                abi::bootinfo::BOOTREC_GRAPHICS_TRANSPORT_V1,
                &record.encode(),
            );
        }
        push_record(&mut bytes, BOOTREC_END, &[]);
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: header_len as u16,
            arch_id,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: 64,
            callconv,
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: bytes.len() as u32,
        };
        unsafe {
            core::ptr::write_unaligned(bytes.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(core::mem::size_of::<ExoAbiHeaderV1>())
                    .cast::<u64>(),
                abi::version::exo_abi_feature_word_for_arch(arch_id),
            );
        }
        bytes
            .chunks_exact(8)
            .map(|bytes| u64::from_ne_bytes(bytes.try_into().unwrap()))
            .collect()
    }
    #[test]
    fn graphics_reader_requires_singleton_display_binding_both_directions_and_exact_target() {
        // Host blobs are correlation fixtures, not Kernel seals or authority.
        let words = blob(Some(3), &[record()]);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert_eq!(
            boot.graphics_transport_for_target(2, 2).unwrap(),
            Some(record())
        );
        assert_eq!(
            boot.graphics_transport_for_target(3, 2),
            Err(crate::Error::PermissionDenied)
        );
        assert_eq!(
            boot.graphics_transport_for_target(2, 3),
            Err(crate::Error::PermissionDenied)
        );
        for (bindings, records) in [
            (Some(3), Vec::new()),
            (None, alloc::vec![record()]),
            (Some(2), alloc::vec![record()]),
            (Some(3), alloc::vec![record(), record()]),
        ] {
            let words = blob(bindings, &records);
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
            assert!(boot.graphics_transport_for_target(2, 2).is_err());
            assert!(
                boot.graphics_transport_descriptor_for_target(2, 2, |_, _| panic!(
                    "invalid record cannot query"
                ))
                .is_err()
            );
        }
        let words = blob(None, &[]);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert_eq!(boot.graphics_transport_for_target(2, 2), Ok(None));
        for mutation in 0..4 {
            let mut wrong = record();
            match mutation {
                0 => wrong.header.target_namespace = 3,
                1 => wrong.header.target_pid = 3,
                2 => wrong.entry.binding.mac += 1,
                3 => wrong.entry.endpoint = 48,
                _ => unreachable!(),
            }
            let words = blob(Some(3), &[wrong]);
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
            assert!(boot.graphics_transport_for_target(2, 2).is_err());
        }
    }
    #[test]
    fn graphics_actual_query_preserves_original_status_and_raw_descriptor_once() {
        let entry = entry();
        let descriptor = descriptor();
        for status in [
            0,
            -abi::errno::EINVAL,
            -abi::errno::ENOSYS,
            -abi::errno::EIO,
            1,
        ] {
            let mut calls = 0;
            let mut seen = None;
            let result = observe_pci_window(
                entry,
                |address| {
                    calls += 1;
                    assert_eq!(address, entry.virtual_start);
                    (status, descriptor)
                },
                |raw, output| seen = Some((raw, *output)),
            );
            assert_eq!(seen, Some((status, descriptor)));
            assert_eq!(calls, 1);
            assert_eq!(result.is_ok(), status == 0);
            if status != 0 {
                assert_eq!(result, Err(crate::Error::IOError));
            }
        }
        let mut wrong = descriptor;
        wrong.endpoint_incarnation += 1;
        let mut seen = None;
        assert_eq!(
            observe_pci_window(
                entry,
                |_| (0, wrong),
                |status, descriptor| seen = Some((status, *descriptor))
            ),
            Err(crate::Error::PermissionDenied)
        );
        assert_eq!(seen, Some((0, wrong)));
        let mut malformed = entry;
        malformed.device_len = 15;
        assert_eq!(
            observe_pci_window(
                malformed,
                |_| panic!("invalid geometry"),
                |_, _| panic!("no raw outcome")
            ),
            Err(crate::Error::InvalidArgument)
        );
    }
}

#[cfg(test)]
mod self_window_tests {
    use super::*;
    #[test]
    fn actual_window_observation_rejects_peer_stale_partial_and_unknown_without_retry() {
        let entry = abi::iommu_bootinfo::InputTransportEntryV2 {
            binding: crate::cap::Capability {
                res_id: 0xf0000012,
                rights: 3,
                mac: 9,
            },
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_incarnation: 4,
            virtual_start: 0x0000000336000000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 12288,
            notify_len: 4096,
            notify_multiplier: 4,
            isr_offset: 4096,
            isr_len: 1,
            device_offset: 8192,
            device_len: 136,
        };
        let descriptor = abi::endpoint_mmio::Descriptor {
            version: 1,
            size: 64,
            flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: 19,
            endpoint_resource: entry.endpoint_resource,
            endpoint: entry.endpoint,
            virtual_start: entry.virtual_start,
            byte_len: u64::from(entry.byte_len),
            permissions: 3,
            page_count: 4,
            endpoint_incarnation: entry.endpoint_incarnation,
            address_space_incarnation: 7,
        };
        let mut calls = 0;
        assert_eq!(
            observe_input_window(entry, |window| {
                calls += 1;
                assert_eq!(window, entry.virtual_start);
                (0, descriptor)
            })
            .unwrap()
            .1,
            descriptor
        );
        assert_eq!(calls, 1);
        for reply in [
            abi::endpoint_mmio::Descriptor {
                virtual_start: descriptor.virtual_start + 65536,
                ..descriptor
            },
            abi::endpoint_mmio::Descriptor {
                endpoint_resource: descriptor.endpoint_resource + 1,
                ..descriptor
            },
            abi::endpoint_mmio::Descriptor {
                endpoint_incarnation: descriptor.endpoint_incarnation + 1,
                ..descriptor
            },
            abi::endpoint_mmio::Descriptor {
                byte_len: 4096,
                page_count: 1,
                ..descriptor
            },
            abi::endpoint_mmio::Descriptor {
                generation: 0,
                ..descriptor
            },
        ] {
            assert_eq!(
                observe_input_window(entry, |_| (0, reply)).err(),
                Some(crate::Error::PermissionDenied)
            );
        }
        for status in [
            -abi::errno::EINVAL,
            -abi::errno::ENOSYS,
            -abi::errno::EIO,
            1,
        ] {
            let mut calls = 0;
            assert_eq!(
                observe_input_window(entry, |_| {
                    calls += 1;
                    (status, descriptor)
                })
                .err(),
                Some(crate::Error::IOError)
            );
            assert_eq!(calls, 1);
        }
        let mut bad = entry;
        bad.virtual_start += 1;
        assert_eq!(
            observe_input_window(bad, |_| panic!("invalid proposal cannot query")).err(),
            Some(crate::Error::InvalidArgument)
        );
    }
}

fn checked_initial_image_export_grant_payload_v1(
    payload: &[u8],
    caps: &[crate::cap::Capability],
    expected_request: &abi::initial_image_export::InitialImageExportRequestV1,
    expected_target_pid: u32,
) -> Option<abi::initial_image_export::InitialImageExportBootGrantV1> {
    use abi::initial_image_export::{
        INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1, InitialImageExportBootGrantV1,
        validate_initial_image_export_grant_v1,
    };
    if payload.len() != usize::from(INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1) {
        return None;
    }
    let grant = unsafe {
        core::ptr::read_unaligned(payload.as_ptr().cast::<InitialImageExportBootGrantV1>())
    };
    validate_initial_image_export_grant_v1(
        &grant,
        expected_request,
        caps,
        expected_target_pid,
        grant.creation_input_digest,
    )
    .ok()?;
    Some(grant)
}

fn cap_range_is_valid(range: BootCapRangeV1, cap_count: usize) -> bool {
    let Ok(offset) = usize::try_from(range.offset) else {
        return false;
    };
    let Ok(count) = usize::try_from(range.count) else {
        return false;
    };
    offset <= cap_count
        && offset
            .checked_add(count)
            .is_some_and(|end| end <= cap_count)
}

fn read_str_from_payload(
    base: usize,
    total: usize,
    off: u32,
    len: u32,
) -> Option<alloc::string::String> {
    if len == 0 {
        return Some(alloc::string::String::new());
    }
    let start = off as usize;
    let end = start.checked_add(len as usize)?;
    if end > total {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts((base + start) as *const u8, len as usize) };
    core::str::from_utf8(bytes)
        .ok()
        .map(alloc::string::String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::bootinfo::{
        BOOT_DMA_POOL_GRANT_GENERATION_V1, BOOT_DMA_POOL_GRANT_SCHEMA_V1,
        BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1, BOOTINFO_ALIGN, BootRecordHeader,
    };

    const fn align_record(value: usize) -> usize {
        (value + BOOTINFO_ALIGN - 1) & !(BOOTINFO_ALIGN - 1)
    }

    // Host wire fixtures only. These carry no actual Kernel seal, authenticated
    // cap, retained mapping, or host admission; positive means correlation only.
    fn initial_export_fixture() -> (
        abi::initial_image_export::InitialImageExportRequestV1,
        abi::initial_image_export::InitialImageExportBootGrantV1,
        [crate::cap::Capability; 3],
    ) {
        use abi::initial_image_export::*;
        use abi::mapping_lease::*;
        use abi::proof::Digest256;
        let mut next = 0x4000_0000;
        let request = InitialImageExportRequestV1 {
            version: 1,
            size: 256,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            regions: core::array::from_fn(|i| {
                let writer_domain = [1, 1, 2, 2, 1, 1, 3][i];
                let byte_len = if i == 0 { 524288 } else { 4096 };
                let start_va = next;
                next += byte_len;
                InitialImageExportRegionRequestV1 {
                    start_va,
                    byte_len,
                    writer_domain,
                    guest_perms: if writer_domain == 1 { 3 } else { 1 },
                    ..Default::default()
                }
            }),
            events: [InitialImageExportEventRequestV1 {
                rate: 100,
                burst: 10,
            }; 2],
            ..Default::default()
        };
        let caps = [
            crate::cap::Capability {
                res_id: 0x8000_0010,
                rights: crate::cap::Rights::R.bits(),
                mac: 11,
            },
            crate::cap::Capability {
                res_id: 0xd000_0011,
                rights: (crate::cap::Rights::R | crate::cap::Rights::W | crate::cap::Rights::S)
                    .bits(),
                mac: 12,
            },
            crate::cap::Capability {
                res_id: 0xd000_0012,
                rights: (crate::cap::Rights::R | crate::cap::Rights::W | crate::cap::Rights::S)
                    .bits(),
                mac: 13,
            },
        ];
        let expected = initial_image_creation_input_digest_v2(
            &abi::namespace::NamespaceConfig::root(),
            Digest256::from_bytes([9; 32]),
            Some(&request),
        );
        let mut grant = InitialImageExportBootGrantV1 {
            version: 1,
            size: 880,
            creator_pid: 1,
            target_full_pid: 2,
            target_root: 0x2000,
            address_revision: 3,
            address_space_incarnation: 4,
            export_generation: 5,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            projection_cap: BootCapRangeV1 {
                offset: 0,
                count: 1,
            },
            stream_eventtx: BootCapRangeV1 {
                offset: 1,
                count: 1,
            },
            ack_eventtx: BootCapRangeV1 {
                offset: 2,
                count: 1,
            },
            event_generations: [6, 7],
            creation_input_digest: expected,
            mapping_request: MappingLeaseBindRequestV1 {
                version: 1,
                header_len: 32,
                range_count: 7,
                client_request_id: 8,
                ..Default::default()
            },
            mapping_receipt: MappingLeaseReceiptV1 {
                version: 1,
                size: 96,
                lease_id: 9,
                client_request_id: 8,
                address_space_incarnation: 4,
                mapping_epoch: 10,
                range_count: 7,
                page_count: 134,
                span_count: 7,
                required_span_count: 7,
                ..Default::default()
            },
            regions: core::array::from_fn(|i| {
                let region = request.regions[i];
                let mut projection = InitialImageExportRegionProjectionV1 {
                    index: i as u16,
                    writer_domain: region.writer_domain,
                    guest_perms: region.guest_perms,
                    start_va: region.start_va,
                    byte_len: region.byte_len,
                    allocation_generation: i as u64 + 1,
                    physical_base: 0x1000_0000 + i as u64 * 0x100000,
                    page_count: (region.byte_len / 4096) as u32,
                    ..Default::default()
                };
                projection.extent_digest = initial_image_export_extent_digest_v1(&projection);
                projection
            }),
            ..Default::default()
        };
        grant.mapping_receipt.receipt_digest = mapping_lease_receipt_digest_v1(
            &grant.mapping_request,
            &initial_image_export_mapping_ranges_v1(&grant),
            &grant.mapping_receipt,
            &initial_image_export_mapping_spans_v1(&grant),
        )
        .unwrap();
        grant.export_identity_digest = initial_image_export_identity_digest_v1(&grant, &caps);
        grant.local_projection_digest =
            initial_image_export_local_projection_digest_v1(&grant, &caps);
        (request, grant, caps)
    }

    fn initial_export_blob(
        grant: &abi::initial_image_export::InitialImageExportBootGrantV1,
        caps: &[crate::cap::Capability; 3],
        advertise: bool,
    ) -> alloc::vec::Vec<u64> {
        use abi::initial_image_export::*;
        let fixed_len = core::mem::size_of::<ExoAbiHeaderV1>();
        let header_len = fixed_len + 8;
        let mut base = alloc::vec![0u8; header_len + 16];
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        // Encode fields explicitly; never copy Rust header padding into bytes.
        macro_rules! header_field {
            ($field:ident, $value:expr) => {{
                let offset = core::mem::offset_of!(ExoAbiHeaderV1, $field);
                let wire = ($value).to_le_bytes();
                base[offset..offset + wire.len()].copy_from_slice(&wire);
            }};
        }
        header_field!(magic, abi::version::EXO_ABI_MAGIC);
        header_field!(abi_major, abi::version::EXO_ABI_MAJOR);
        header_field!(abi_minor, abi::version::EXO_ABI_MINOR);
        header_field!(header_len, header_len as u16);
        header_field!(arch_id, arch_id);
        header_field!(endian, abi::version::EXO_ABI_ENDIAN_LE);
        header_field!(ptr_width, abi::version::EXO_ABI_PTR_WIDTH_64);
        header_field!(callconv, callconv);
        header_field!(feature_bits_len, 1u16);
        header_field!(bootinfo_len, base.len() as u32);
        let feature = abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1;
        let mut word = abi::version::exo_abi_feature_word_for_arch(arch_id) & !feature;
        if advertise {
            word |= feature;
        }
        base[fixed_len..header_len].copy_from_slice(&word.to_le_bytes());
        for (offset, record_type) in [
            (header_len, BOOTREC_CAP_ARRAY),
            (header_len + 8, BOOTREC_END),
        ] {
            base[offset..offset + 2].copy_from_slice(&record_type.to_le_bytes());
            base[offset + 2..offset + 4].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
        }
        let len = base.len() + INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1;
        let mut words = alloc::vec![0u64; len / 8];
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), len) };
        encode_initial_image_export_final_bootinfo_v1(&base, grant, caps, bytes).unwrap();
        words
    }

    #[test]
    fn initial_export_accessor_requires_blob_and_compiled_feature() {
        use abi::initial_image_export::initial_image_export_grant_bytes_v1;
        let (request, grant, caps) = initial_export_fixture();
        assert_eq!(
            checked_initial_image_export_grant_payload_v1(
                &initial_image_export_grant_bytes_v1(&grant),
                &caps,
                &request,
                2,
            ),
            Some(grant)
        );
        for advertise in [false, true] {
            let words = initial_export_blob(&grant, &caps, advertise);
            let bytes = unsafe {
                core::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8)
            };
            assert_eq!(
                abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes),
                Ok(())
            );
            let boot = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
            let implemented =
                abi::version::exo_abi_feature_word_for_arch(boot.raw_header().unwrap().arch_id)
                    & abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1
                    != 0;
            assert_eq!(boot.is_valid_tlv(), advertise && implemented);
            assert_eq!(
                unsafe { boot.initial_image_export_grant_v1(&request, 2) },
                if advertise && implemented {
                    Ok(Some(grant))
                } else {
                    Err(crate::Error::InvalidArgument)
                }
            );
            assert_eq!(
                unsafe { boot.initial_image_export_grant_v1(&request, 4098) },
                Err(crate::Error::InvalidArgument)
            );
        }
    }

    #[test]
    fn initial_export_accessor_distinguishes_true_absence_from_invalid_bootinfo() {
        let (request, grant, caps) = initial_export_fixture();
        for advertise in [false, true] {
            let mut words = initial_export_blob(&grant, &caps, advertise);
            let grant_offset = core::mem::size_of::<ExoAbiHeaderV1>() + 8 + 8 + 3 * 16;
            let original_len = words.len() * 8;
            let bytes = unsafe {
                core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), original_len)
            };
            assert_eq!(
                u16::from_le_bytes(bytes[grant_offset..grant_offset + 2].try_into().unwrap()),
                abi::bootinfo::BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1,
            );
            // Preserve CAP_ARRAY and END; remove only the export TLV. This
            // represents a sealed image created without an export request.
            bytes.copy_within(original_len - 8..original_len, grant_offset);
            let final_len = grant_offset + 8;
            let length_offset = core::mem::offset_of!(ExoAbiHeaderV1, bootinfo_len);
            bytes[length_offset..length_offset + 4]
                .copy_from_slice(&(final_len as u32).to_le_bytes());
            words.truncate(final_len / 8);
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast::<u8>()) }.unwrap();
            assert!(boot.is_valid_tlv());
            assert_eq!(
                unsafe { boot.initial_image_export_grant_v1(&request, 2) },
                Ok(None),
                "availability alone must not require a per-image grant",
            );

            let mut invalid = words.clone();
            let bytes = unsafe {
                core::slice::from_raw_parts_mut(invalid.as_mut_ptr().cast::<u8>(), final_len)
            };
            bytes[core::mem::offset_of!(ExoAbiHeaderV1, magic)] ^= 1;
            let boot = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
            assert!(!boot.is_valid_tlv());
            assert_eq!(
                unsafe { boot.initial_image_export_grant_v1(&request, 2) },
                Err(crate::Error::InvalidArgument),
                "invalid BootInfo must never become an absent export",
            );
        }
    }

    #[test]
    fn initial_export_checked_payload_binds_external_context_and_exact_caps() {
        use abi::initial_image_export::*;
        use abi::proof::Digest256;
        let (request, grant, caps) = initial_export_fixture();
        let bytes = initial_image_export_grant_bytes_v1(&grant);
        let checked = |payload: &[u8],
                       caps: &[crate::cap::Capability],
                       request: &InitialImageExportRequestV1,
                       pid| {
            checked_initial_image_export_grant_payload_v1(payload, caps, request, pid)
        };
        assert_eq!(checked(&bytes, &caps, &request, 2), Some(grant));
        assert_eq!(checked(&bytes[..879], &caps, &request, 2), None);
        let mut extended = bytes.to_vec();
        extended.push(0);
        assert_eq!(checked(&extended, &caps, &request, 2), None);
        assert_eq!(checked(&bytes, &caps, &request, 4098), None);
        let mut changed_request = request;
        changed_request.regions[0].guest_perms = 1;
        assert_ne!(changed_request, request);
        assert_eq!(checked(&bytes, &caps, &changed_request, 2), None);
        let mut changed_event = request;
        changed_event.events[0].rate = 0;
        assert_ne!(changed_event, request);
        assert_eq!(checked(&bytes, &caps, &changed_event, 2), None);
        assert_eq!(checked(&bytes, &caps[..2], &request, 2), None);
        for index in 0..3 {
            let mut altered = caps;
            altered[index].mac ^= 0x80;
            assert_ne!(altered, caps);
            assert_eq!(checked(&bytes, &altered, &request, 2), None);
        }
        let mut reordered = caps;
        reordered.swap(1, 2);
        assert_ne!(reordered, caps);
        assert_eq!(checked(&bytes, &reordered, &request, 2), None);
        let mutations: [fn(&mut InitialImageExportBootGrantV1); 7] = [
            |grant: &mut InitialImageExportBootGrantV1| grant.projection_cap.offset = u32::MAX,
            |grant: &mut InitialImageExportBootGrantV1| grant.ack_eventtx.offset = 1,
            |grant: &mut InitialImageExportBootGrantV1| grant.stream_eventtx.count = 2,
            |grant: &mut InitialImageExportBootGrantV1| grant.flags = 1,
            |grant: &mut InitialImageExportBootGrantV1| {
                grant.creation_input_digest = Digest256::zero()
            },
            |grant: &mut InitialImageExportBootGrantV1| {
                grant.creation_input_digest = Digest256::from_bytes([0x84; 32])
            },
            |grant: &mut InitialImageExportBootGrantV1| grant.mapping_receipt.mapping_epoch += 1,
        ];
        for mutate in mutations {
            let mut changed = grant;
            mutate(&mut changed);
            assert_ne!(changed, grant);
            assert_eq!(
                checked(
                    &initial_image_export_grant_bytes_v1(&changed),
                    &caps,
                    &request,
                    2
                ),
                None
            );
        }
    }

    #[test]
    fn initial_export_accessor_rejects_duplicate_record_and_missing_caps() {
        let (request, grant, caps) = initial_export_fixture();
        let words = initial_export_blob(&grant, &caps, true);
        let bytes =
            unsafe { core::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8) };
        let grant_offset = core::mem::size_of::<ExoAbiHeaderV1>() + 8 + 8 + 3 * 16;
        let mut duplicate = bytes[..bytes.len() - 8].to_vec();
        duplicate.extend_from_slice(&bytes[grant_offset..bytes.len() - 8]);
        duplicate.extend_from_slice(&bytes[bytes.len() - 8..]);
        let length_offset = core::mem::offset_of!(ExoAbiHeaderV1, bootinfo_len);
        let total_len = duplicate.len() as u32;
        duplicate[length_offset..length_offset + 4].copy_from_slice(&total_len.to_le_bytes());
        assert!(abi::bootinfo::validate_bootinfo_blob_structure_v1(&duplicate).is_err());
        let mut aligned = alloc::vec![0u64; duplicate.len() / 8];
        let target = unsafe {
            core::slice::from_raw_parts_mut(aligned.as_mut_ptr().cast::<u8>(), duplicate.len())
        };
        target.copy_from_slice(&duplicate);
        let boot = unsafe { BootInfo::from_ptr(target.as_ptr()) }.unwrap();
        assert_eq!(
            unsafe { boot.initial_image_export_grant_v1(&request, 2) },
            Err(crate::Error::InvalidArgument)
        );
        let mut changed = words;
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(changed.as_mut_ptr().cast::<u8>(), changed.len() * 8)
        };
        let cap_len = core::mem::size_of::<ExoAbiHeaderV1>()
            + 8
            + core::mem::offset_of!(BootRecordHeader, len);
        bytes[cap_len..cap_len + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes).is_err());
        let boot = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
        assert_eq!(
            unsafe { boot.initial_image_export_grant_v1(&request, 2) },
            Err(crate::Error::InvalidArgument)
        );
    }

    #[test]
    fn bootinfo_raw_constructor_rejects_misaligned_addresses_before_reference_creation() {
        #[repr(align(8))]
        struct AlignedBytes([u8; 16]);

        let storage = AlignedBytes([0; 16]);
        let aligned = storage.0.as_ptr();
        assert!(unsafe { BootInfo::from_ptr(aligned) }.is_some());
        let misaligned = unsafe { aligned.add(1) };
        assert!(unsafe { BootInfo::from_ptr(misaligned) }.is_none());
        assert_eq!(
            core::mem::align_of::<BootInfo>(),
            abi::bootinfo::BOOTINFO_ALIGN
        );
    }

    unsafe fn write_record<T: Copy>(
        bytes: &mut [u8],
        cursor: &mut usize,
        record_type: u16,
        value: T,
    ) {
        unsafe {
            core::ptr::write_unaligned(
                bytes.as_mut_ptr().add(*cursor).cast::<BootRecordHeader>(),
                BootRecordHeader {
                    record_type,
                    version: BOOTREC_VERSION_V1,
                    len: u32::try_from(core::mem::size_of::<T>()).expect("record payload length"),
                },
            );
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(*cursor + core::mem::size_of::<BootRecordHeader>())
                    .cast::<T>(),
                value,
            );
            *cursor +=
                align_record(core::mem::size_of::<BootRecordHeader>() + core::mem::size_of::<T>());
        }
    }

    fn malformed_record_blob(record_type: u16) -> alloc::vec::Vec<u64> {
        let header_len = core::mem::size_of::<ExoAbiHeaderV1>() + core::mem::size_of::<u64>();
        let record_len = core::mem::size_of::<BootRecordHeader>();
        let total_len = header_len + record_len * 3;
        assert_eq!(header_len % BOOTINFO_ALIGN, 0);
        assert_eq!(total_len % BOOTINFO_ALIGN, 0);

        let mut words = alloc::vec![0u64; total_len / core::mem::size_of::<u64>()];
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), total_len) };
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("header length"),
            arch_id,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv,
            feature_bits_len: abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
            reserved0: 0,
            bootinfo_len: u32::try_from(total_len).expect("bootinfo length"),
        };
        unsafe {
            core::ptr::write_unaligned(bytes.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(core::mem::size_of::<ExoAbiHeaderV1>())
                    .cast::<u64>(),
                abi::version::exo_abi_feature_word_for_arch(arch_id),
            );
            let mut cursor = header_len;
            for current_type in [BOOTREC_CAP_ARRAY, record_type, BOOTREC_END] {
                core::ptr::write_unaligned(
                    bytes.as_mut_ptr().add(cursor).cast::<BootRecordHeader>(),
                    BootRecordHeader {
                        record_type: current_type,
                        version: BOOTREC_VERSION_V1,
                        len: 0,
                    },
                );
                cursor += record_len;
            }
        }
        words
    }

    fn protected_endpoint_shape_blob(advertise_protected_endpoint: bool) -> alloc::vec::Vec<u64> {
        let header_len = core::mem::size_of::<ExoAbiHeaderV1>() + core::mem::size_of::<u64>();
        let cap_record_len = core::mem::size_of::<BootRecordHeader>();
        let grant = abi::protected_endpoint::ProducerIsolatedSpscBootGrantV1 {
            version: abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
            size: abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
            ..Default::default()
        };
        let grant_record_len =
            align_record(core::mem::size_of::<BootRecordHeader>() + core::mem::size_of_val(&grant));
        let end_record_len = core::mem::size_of::<BootRecordHeader>();
        let total_len = header_len + cap_record_len + grant_record_len + end_record_len;
        let mut words = alloc::vec![0u64; total_len / core::mem::size_of::<u64>()];
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), total_len) };
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("header length"),
            arch_id,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv,
            feature_bits_len: abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
            reserved0: 0,
            bootinfo_len: u32::try_from(total_len).expect("bootinfo length"),
        };
        let mut feature_word = abi::version::exo_abi_feature_word_for_arch(arch_id);
        if advertise_protected_endpoint {
            feature_word |= abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1;
        } else {
            feature_word &= !abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1;
        }
        unsafe {
            core::ptr::write_unaligned(bytes.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(core::mem::size_of::<ExoAbiHeaderV1>())
                    .cast::<u64>(),
                feature_word,
            );
            let mut cursor = header_len;
            core::ptr::write_unaligned(
                bytes.as_mut_ptr().add(cursor).cast::<BootRecordHeader>(),
                BootRecordHeader {
                    record_type: BOOTREC_CAP_ARRAY,
                    version: BOOTREC_VERSION_V1,
                    len: 0,
                },
            );
            cursor += cap_record_len;
            write_record(
                bytes,
                &mut cursor,
                abi::bootinfo::BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1,
                grant,
            );
            core::ptr::write_unaligned(
                bytes.as_mut_ptr().add(cursor).cast::<BootRecordHeader>(),
                BootRecordHeader {
                    record_type: BOOTREC_END,
                    version: BOOTREC_VERSION_V1,
                    len: 0,
                },
            );
            cursor += end_record_len;
            assert_eq!(cursor, total_len);
        }
        words
    }

    fn dma_grant_blob(owner_pid: u32, grantor_pid: u32) -> alloc::vec::Vec<u64> {
        dma_grant_blob_with_input(owner_pid, grantor_pid, None)
    }

    fn dma_grant_blob_with_input(
        owner_pid: u32,
        grantor_pid: u32,
        input_start: Option<u32>,
    ) -> alloc::vec::Vec<u64> {
        let header_len = core::mem::size_of::<ExoAbiHeaderV1>() + core::mem::size_of::<u64>();
        let cap = crate::cap::Capability {
            res_id: crate::resid::ResId::make(0, 0x200).0,
            rights: (crate::cap::Rights::R
                | crate::cap::Rights::W
                | crate::cap::Rights::M
                | crate::cap::Rights::D)
                .bits(),
            mac: 1,
        };
        let input_caps = input_start.map(|start| {
            let page = |i: usize| crate::cap::Capability {
                res_id: start + i as u32,
                rights: abi::input_evidence::expected_rights(abi::input_evidence::DISPLAY, i)
                    .unwrap(),
                mac: 10 + i as u64,
            };
            let caps = [cap, page(0), page(1)];
            let grant = abi::input_evidence::Grant::new(
                abi::input_evidence::DISPLAY,
                1,
                owner_pid,
                1,
                BootCapRangeV1 {
                    offset: 1,
                    count: 2,
                },
                &caps,
            )
            .unwrap();
            (caps, grant)
        });
        let capability_digest = boot_dma_capability_digest(core::slice::from_ref(&cap));
        let entry = BootDmaPoolGrantV1 {
            grant_id: boot_dma_grant_id(
                owner_pid,
                BOOT_DMA_POOL_GRANT_GENERATION_V1,
                0,
                1,
                capability_digest,
            ),
            owner_pid,
            generation: BOOT_DMA_POOL_GRANT_GENERATION_V1,
            offset: 0,
            count: 1,
            capability_digest,
        };
        let canonical_digest = boot_dma_pool_canonical_digest(core::slice::from_ref(&entry));
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        let dma_header = BootDmaPoolGrantsHeaderV1 {
            schema_version: BOOT_DMA_POOL_GRANT_SCHEMA_V1,
            entry_size: core::mem::size_of::<BootDmaPoolGrantV1>() as u16,
            entry_count: 1,
            reserved0: 0,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            arch_id,
            reserved1: [0; 3],
            grantor_pid,
            reserved2: 0,
            record_identity: boot_dma_pool_record_identity(
                abi::version::EXO_ABI_MAJOR,
                abi::version::EXO_ABI_MINOR,
                arch_id,
                grantor_pid,
                canonical_digest,
            ),
            canonical_digest,
        };
        let cap_record_len = align_record(
            core::mem::size_of::<BootRecordHeader>()
                + if input_caps.is_some() { 3 } else { 1 }
                    * core::mem::size_of::<crate::cap::Capability>(),
        );
        let dma_payload_len = core::mem::size_of::<BootDmaPoolGrantsHeaderV1>()
            + core::mem::size_of::<BootDmaPoolGrantV1>();
        let dma_record_len =
            align_record(core::mem::size_of::<BootRecordHeader>() + dma_payload_len);
        let total_len = header_len
            + cap_record_len
            + dma_record_len
            + input_caps.as_ref().map_or(0, |_| {
                align_record(
                    core::mem::size_of::<BootRecordHeader>()
                        + core::mem::size_of::<abi::input_evidence::Grant>(),
                )
            })
            + core::mem::size_of::<BootRecordHeader>();
        let mut words = alloc::vec![0u64; total_len / core::mem::size_of::<u64>()];
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), total_len) };
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("header length"),
            arch_id,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv,
            feature_bits_len: abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
            reserved0: 0,
            bootinfo_len: u32::try_from(total_len).expect("bootinfo length"),
        };
        unsafe {
            core::ptr::write_unaligned(bytes.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(core::mem::size_of::<ExoAbiHeaderV1>())
                    .cast::<u64>(),
                abi::version::exo_abi_feature_word_for_arch(arch_id),
            );
            let mut cursor = header_len;
            if let Some((caps, _)) = input_caps {
                write_record(bytes, &mut cursor, BOOTREC_CAP_ARRAY, caps);
            } else {
                write_record(bytes, &mut cursor, BOOTREC_CAP_ARRAY, cap);
            }
            core::ptr::write_unaligned(
                bytes.as_mut_ptr().add(cursor).cast::<BootRecordHeader>(),
                BootRecordHeader {
                    record_type: BOOTREC_DMA_POOL_GRANTS,
                    version: BOOTREC_VERSION_V1,
                    len: u32::try_from(dma_payload_len).expect("DMA payload length"),
                },
            );
            let payload = bytes
                .as_mut_ptr()
                .add(cursor + core::mem::size_of::<BootRecordHeader>());
            core::ptr::write_unaligned(payload.cast::<BootDmaPoolGrantsHeaderV1>(), dma_header);
            core::ptr::write_unaligned(
                payload
                    .add(core::mem::size_of::<BootDmaPoolGrantsHeaderV1>())
                    .cast::<BootDmaPoolGrantV1>(),
                entry,
            );
            cursor += dma_record_len;
            if let Some((_, grant)) = input_caps {
                write_record(
                    bytes,
                    &mut cursor,
                    abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1,
                    grant,
                );
            }
            core::ptr::write_unaligned(
                bytes.as_mut_ptr().add(cursor).cast::<BootRecordHeader>(),
                BootRecordHeader {
                    record_type: BOOTREC_END,
                    version: BOOTREC_VERSION_V1,
                    len: 0,
                },
            );
        }
        words
    }

    #[test]
    fn unknown_high_record_is_rejected_without_shift_overflow() {
        let words = malformed_record_blob(u16::MAX);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast::<u8>()) }
            .expect("u64-backed fixture is BootInfo-aligned");
        assert!(!boot.is_valid_tlv());
    }

    #[test]
    fn retired_raw_dma_record_is_rejected() {
        // 0x0005 is the intentionally retired BOOTREC_DMA_CAPS wire value.
        let words = malformed_record_blob(0x0005);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast::<u8>()) }
            .expect("u64-backed fixture is BootInfo-aligned");
        assert!(!boot.is_valid_tlv());
    }

    #[test]
    fn protected_endpoint_record_requires_active_feature_after_structural_validation() {
        assert_eq!(
            abi::version::exo_abi_feature_word_for_arch(if cfg!(target_arch = "aarch64") {
                abi::version::EXO_ABI_ARCH_AARCH64
            } else {
                abi::version::EXO_ABI_ARCH_X86_64
            }) & abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1,
            abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1
        );
        for advertised_in_blob in [false, true] {
            let words = protected_endpoint_shape_blob(advertised_in_blob);
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    words.as_ptr().cast::<u8>(),
                    words.len() * core::mem::size_of::<u64>(),
                )
            };
            assert_eq!(
                abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes),
                Ok(())
            );
            let boot = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }
                .expect("u64-backed fixture is BootInfo-aligned");
            assert_eq!(
                boot.is_valid_tlv(),
                advertised_in_blob,
                "the active implementation must still reject a record whose BootInfo feature bit is absent"
            );
        }
    }

    #[test]
    fn disjoint_input_cap_slots_still_reject_overlapping_dma_resource_ids() {
        let pid = crate::spawn_policy::DISPLAYOS_PID;
        for (start, disjoint) in [(0x1fe, true), (0x1ff, false), (0x200, false), (0x201, true)] {
            let words =
                dma_grant_blob_with_input(pid, BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1, Some(start));
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()).unwrap() };
            assert_eq!(boot.is_valid_tlv(), disjoint);
            assert_eq!(unsafe { boot.dma_pool_grants_view() }.is_ok(), disjoint);
            let evidence = unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DISPLAY) };
            if disjoint {
                assert_eq!(evidence.unwrap().unwrap().1.len(), 2);
                assert!(
                    unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DIAGNOSTICS) }
                        .is_err()
                );
            } else {
                assert!(evidence.is_err());
            }
        }
    }

    #[test]
    fn dma_projection_revalidates_the_current_blob_on_each_borrow() {
        let mut words = dma_grant_blob(
            crate::spawn_policy::DISPLAYOS_PID,
            BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1,
        );
        let mac_word = {
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()).unwrap() };
            let dma = unsafe { boot.dma_pool_grants_view() }.unwrap();
            assert_eq!(dma.entries.len(), 1);
            assert_eq!(dma.caps.len(), 1);
            (core::ptr::addr_of!(dma.caps[0].mac) as usize - words.as_ptr() as usize) / 8
        };
        words[mac_word] ^= 1;
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()).unwrap() };
        assert_eq!(
            unsafe { boot.dma_pool_grants_view() }.err(),
            Some(BootDmaPoolGrantError::InvalidSchema)
        );
        assert_eq!(boot.cap_count(), 0);
        assert!(unsafe { boot.cap_array() }.is_empty());
    }

    #[test]
    fn dma_grant_owner_must_be_a_canonical_exact_pid() {
        let valid = dma_grant_blob(
            crate::spawn_policy::DISPLAYOS_PID,
            BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1,
        );
        assert!(
            unsafe { BootInfo::from_ptr(valid.as_ptr().cast::<u8>()) }
                .expect("u64-backed fixture is BootInfo-aligned")
                .is_valid_tlv()
        );

        let invalid = dma_grant_blob(u32::MAX, BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1);
        assert!(
            !unsafe { BootInfo::from_ptr(invalid.as_ptr().cast::<u8>()) }
                .expect("u64-backed fixture is BootInfo-aligned")
                .is_valid_tlv()
        );
    }

    #[test]
    fn dma_grantor_must_be_kernel_or_a_canonical_exact_pid() {
        let invalid = dma_grant_blob(crate::spawn_policy::DISPLAYOS_PID, u32::MAX);
        assert!(
            !unsafe { BootInfo::from_ptr(invalid.as_ptr().cast::<u8>()) }
                .expect("u64-backed fixture is BootInfo-aligned")
                .is_valid_tlv()
        );
    }
}

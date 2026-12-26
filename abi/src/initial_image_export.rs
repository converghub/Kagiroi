//! Copyable initial-image export vocabulary. No type in this module is custody.
//!
//! Creation and final BootInfo sealing must retain the actual Kernel owners.
//! Digest/shape validation neither authenticates tokens nor activates a host port.

use core::mem::{align_of, offset_of, size_of};
use sha2::{Digest, Sha256};

use crate::bootinfo::BootCapRangeV1;
use crate::capability::{CapToken, Rights};
use crate::mapping_lease::{
    MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE,
    MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1, validate_mapping_lease_receipt_v1,
};
use crate::proof::Digest256;

pub const INITIAL_IMAGE_EXPORT_VERSION_V1: u16 = 1;
pub const INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1: u16 = 256;
pub const INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1: u16 = 880;
pub const INITIAL_IMAGE_EXPORT_REGION_COUNT_V1: usize = 7;
pub const INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1: usize = 2;
pub const INITIAL_IMAGE_EXPORT_CAP_COUNT_V1: usize = 3;
pub const INITIAL_IMAGE_EXPORT_MAX_PAGES_V1: u32 = 134;
pub const INITIAL_IMAGE_EXPORT_MAX_BUNDLES_V1: u16 = 1;
pub const INITIAL_IMAGE_EXPORT_NONE: u16 = 0;
pub const INITIAL_IMAGE_EXPORT_BUNDLE_V1: u16 = 1;
pub const INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1: u16 = 1;
pub const INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1: u16 = 2;
pub const INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1: u16 = 3;
/// One new TLV and three appended CAP_ARRAY entries. The base must already
/// contain exactly one CAP_ARRAY; existing offsets remain unchanged.
pub const INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1: usize = 8 + 880 + 3 * 16;

pub const INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1: usize = 128;
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1: usize = 4096;
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1: usize = 896;
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1: [u8; 8] = *b"KGIEXA01";
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1: [u8; 8] = *b"KGIEXP01";
/// An immutable description was published once; this is not run admission.
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1: u64 = 1;
pub const INITIAL_IMAGE_EXPORT_AUTHORITY_SCALAR_COUNT_V1: u16 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportRegionRequestV1 {
    pub start_va: u64,
    pub byte_len: u64,
    pub guest_perms: u32,
    pub writer_domain: u16,
    pub reserved0: u16,
    pub reserved1: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportEventRequestV1 {
    pub rate: u32,
    pub burst: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportRequestV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub region_count: u16,
    pub event_count: u16,
    pub bundle_count: u16,
    pub reserved0: u16,
    pub regions: [InitialImageExportRegionRequestV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    pub events: [InitialImageExportEventRequestV1; INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportRegionProjectionV1 {
    pub index: u16,
    pub writer_domain: u16,
    pub guest_perms: u32,
    pub start_va: u64,
    pub byte_len: u64,
    pub allocation_generation: u64,
    pub physical_base: u64,
    pub page_count: u32,
    pub reserved0: u32,
    pub extent_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportBootGrantV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub creator_pid: u32,
    pub target_full_pid: u32,
    pub target_root: u64,
    pub address_revision: u64,
    pub address_space_incarnation: u64,
    pub export_generation: u64,
    pub region_count: u16,
    pub event_count: u16,
    pub bundle_count: u16,
    pub reserved0: u16,
    pub projection_cap: BootCapRangeV1,
    pub stream_eventtx: BootCapRangeV1,
    pub ack_eventtx: BootCapRangeV1,
    pub event_generations: [u64; INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1],
    pub creation_input_digest: Digest256,
    pub export_identity_digest: Digest256,
    pub local_projection_digest: Digest256,
    pub mapping_request: MappingLeaseBindRequestV1,
    pub mapping_receipt: MappingLeaseReceiptV1,
    pub regions: [InitialImageExportRegionProjectionV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
}

/// Copied fixed-anchor fields, never a publisher or an atomic snapshot.
/// The actual Kernel owner writes the body before a release publication at
/// offset zero, once per VM, and never clears or repoints it. Readers require
/// coherent publication-before/after observations from that exact live cell.
/// An all-zero anchor is unpublished and is not accepted by the parser.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportAuthorityAnchorV1 {
    pub publication: u64,
    pub magic: [u8; 8],
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub authority_page_pa: u64,
    pub authority_page_len: u64,
    pub export_generation: u64,
    pub export_identity_digest: Digest256,
    pub authority_page_digest: Digest256,
    pub reserved: [u64; 2],
}

/// Token-free resource observation. Rights are not authenticated here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportResourceProjectionV1 {
    pub resource_id: u32,
    pub rights: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportEventProjectionV1 {
    pub resource_id: u32,
    pub rights: u32,
    pub generation: u64,
}

/// Exactly 28 observation bytes in four existing Kernel cells, not a general
/// physical-memory read list. Their widths/alignment are fixed at 8/4/8/8.
/// Actual cell ownership and same-ELF static storage must be checked externally.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportScalarCellsV1 {
    pub creation_admission_pa: u64,
    pub proc_pid_pa: u64,
    pub proc_root_pa: u64,
    pub proc_address_revision_pa: u64,
}

/// Immutable token-free description, explicitly encoded as one 4096-byte page.
/// The first 896 bytes carry these fields; every remaining byte must be zero.
/// No Rust layout, BootInfo, grant, cap range, token/MAC or local projection
/// digest is serialized. The export identity is an opaque owner commitment;
/// only the page digest can be recomputed from this description alone.
/// Publication does not mean Active. Existing admission and Proc identity must
/// be read coherently by an owner-bound reader; this type grants no authority.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageExportAuthorityPageV1 {
    pub magic: [u8; 8],
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub creator_pid: u32,
    pub target_full_pid: u32,
    pub target_root: u64,
    pub root_generation: u64,
    pub address_revision: u64,
    pub address_space_incarnation: u64,
    pub export_generation: u64,
    pub creation_input_digest: Digest256,
    pub export_identity_digest: Digest256,
    pub region_count: u16,
    pub event_count: u16,
    pub scalar_count: u16,
    pub reserved0: u16,
    pub projection: InitialImageExportResourceProjectionV1,
    pub events: [InitialImageExportEventProjectionV1; INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1],
    pub scalar_cells: InitialImageExportScalarCellsV1,
    pub mapping_request: MappingLeaseBindRequestV1,
    pub mapping_receipt: MappingLeaseReceiptV1,
    pub regions: [InitialImageExportRegionProjectionV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialImageExportErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    NonZeroReserved,
    InvalidCount,
    InvalidWriterOrPermissions,
    InvalidRange,
    OverlappingRange,
    TooManyPages,
    InvalidEventConfiguration,
    PolicyGeometryMismatch,
    InvalidIdentity,
    InputMismatch,
    InvalidCapabilityRange,
    InvalidCapability,
    InvalidMappingLease,
    DigestMismatch,
    InvalidMagic,
    Unpublished,
    InvalidPublication,
    InvalidObservationCells,
    AuthorityBindingMismatch,
}

type Validation = Result<(), InitialImageExportErrorV1>;

fn counts_are_exact(regions: u16, events: u16, bundles: u16) -> bool {
    usize::from(regions) == INITIAL_IMAGE_EXPORT_REGION_COUNT_V1
        && usize::from(events) == INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1
        && bundles == INITIAL_IMAGE_EXPORT_MAX_BUNDLES_V1
}

/// Generic writer isolation and allocation bounds. No surface-capture role/index policy.
pub fn validate_initial_image_export_request_v1(
    request: &InitialImageExportRequestV1,
) -> Validation {
    use InitialImageExportErrorV1 as E;
    if request.version != INITIAL_IMAGE_EXPORT_VERSION_V1 {
        return Err(E::UnsupportedVersion);
    }
    if request.size != INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1 {
        return Err(E::InvalidSize);
    }
    if request.flags != 0 || request.reserved0 != 0 {
        return Err(E::NonZeroReserved);
    }
    if !counts_are_exact(
        request.region_count,
        request.event_count,
        request.bundle_count,
    ) {
        return Err(E::InvalidCount);
    }
    validate_initial_image_export_region_requests_v1(&request.regions)?;
    if request
        .events
        .iter()
        .any(|event| event.rate == 0 || event.burst == 0)
    {
        return Err(E::InvalidEventConfiguration);
    }
    Ok(())
}

fn validate_initial_image_export_region_requests_v1(
    regions: &[InitialImageExportRegionRequestV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
) -> Validation {
    use InitialImageExportErrorV1 as E;
    let mut previous_end = 0;
    let mut pages = 0u64;
    let mut kernel_writers = 0;
    for region in regions {
        if region.reserved0 != 0 || region.reserved1 != 0 {
            return Err(E::NonZeroReserved);
        }
        let read = MAPPING_LEASE_PERM_READ;
        let read_write = read | MAPPING_LEASE_PERM_WRITE;
        match region.writer_domain {
            INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1
                if region.guest_perms == read || region.guest_perms == read_write => {}
            INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1 if region.guest_perms == read => {}
            INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1
                if region.guest_perms == read && region.byte_len == MAPPING_LEASE_PAGE_SIZE_V1 =>
            {
                kernel_writers += 1;
            }
            _ => return Err(E::InvalidWriterOrPermissions),
        }
        if region.start_va == 0
            || region.byte_len == 0
            || region.start_va % MAPPING_LEASE_PAGE_SIZE_V1 != 0
            || region.byte_len % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        {
            return Err(E::InvalidRange);
        }
        let end = region
            .start_va
            .checked_add(region.byte_len)
            .ok_or(E::InvalidRange)?;
        if region.start_va < previous_end {
            return Err(E::OverlappingRange);
        }
        pages = pages
            .checked_add(region.byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
            .ok_or(E::TooManyPages)?;
        if pages > u64::from(INITIAL_IMAGE_EXPORT_MAX_PAGES_V1) {
            return Err(E::TooManyPages);
        }
        previous_end = end;
    }
    if kernel_writers != 1 {
        return Err(E::InvalidWriterOrPermissions);
    }
    Ok(())
}

/// LibOS policy only. Kernel callers use the generic validator above.
pub fn validate_display_initial_image_export_request_v1(
    request: &InitialImageExportRequestV1,
) -> Validation {
    validate_initial_image_export_request_v1(request)?;
    let writers = [1, 1, 2, 2, 1, 1, 3];
    let mut next = request.regions[0].start_va;
    for (index, region) in request.regions.iter().enumerate() {
        let bytes = if index == 0 { 524288 } else { 4096 };
        let perms = if writers[index] == INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1 {
            MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE
        } else {
            MAPPING_LEASE_PERM_READ
        };
        if region.start_va != next
            || region.byte_len != bytes
            || region.writer_domain != writers[index]
            || region.guest_perms != perms
        {
            return Err(InitialImageExportErrorV1::PolicyGeometryMismatch);
        }
        next = next
            .checked_add(bytes)
            .ok_or(InitialImageExportErrorV1::InvalidRange)?;
    }
    Ok(())
}

struct Encoder<'a> {
    bytes: &'a mut [u8],
    cursor: usize,
}
impl Encoder<'_> {
    fn bytes(&mut self, value: &[u8]) {
        let end = self.cursor + value.len();
        self.bytes[self.cursor..end].copy_from_slice(value);
        self.cursor = end;
    }
    fn u16(&mut self, value: u16) {
        self.bytes(&value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }
}

pub fn initial_image_export_request_bytes_v1(request: &InitialImageExportRequestV1) -> [u8; 256] {
    let mut bytes = [0; 256];
    let mut e = Encoder {
        bytes: &mut bytes,
        cursor: 0,
    };
    e.u16(request.version);
    e.u16(request.size);
    e.u32(request.flags);
    e.u16(request.region_count);
    e.u16(request.event_count);
    e.u16(request.bundle_count);
    e.u16(request.reserved0);
    for r in &request.regions {
        e.u64(r.start_va);
        e.u64(r.byte_len);
        e.u32(r.guest_perms);
        e.u16(r.writer_domain);
        e.u16(r.reserved0);
        e.u64(r.reserved1);
    }
    for event in &request.events {
        e.u32(event.rate);
        e.u32(event.burst);
    }
    debug_assert_eq!(e.cursor, 256);
    bytes
}

fn encode_region(e: &mut Encoder<'_>, r: &InitialImageExportRegionProjectionV1) {
    e.u16(r.index);
    e.u16(r.writer_domain);
    e.u32(r.guest_perms);
    e.u64(r.start_va);
    e.u64(r.byte_len);
    e.u64(r.allocation_generation);
    e.u64(r.physical_base);
    e.u32(r.page_count);
    e.u32(r.reserved0);
    e.bytes(r.extent_digest.as_bytes());
}

fn encode_mapping_request(e: &mut Encoder<'_>, r: &MappingLeaseBindRequestV1) {
    e.u16(r.version);
    e.u16(r.header_len);
    e.u32(r.flags);
    e.u32(r.range_count);
    e.u32(r.reserved0);
    e.u64(r.client_request_id);
    e.u64(r.expected_address_space_incarnation);
}

fn encode_mapping_receipt(e: &mut Encoder<'_>, r: &MappingLeaseReceiptV1) {
    e.u16(r.version);
    e.u16(r.size);
    e.u32(r.flags);
    e.u64(r.lease_id);
    e.u64(r.client_request_id);
    e.u64(r.address_space_incarnation);
    e.u64(r.mapping_epoch);
    e.u32(r.range_count);
    e.u32(r.page_count);
    e.u32(r.span_count);
    e.u32(r.required_span_count);
    e.u64(r.reserved0);
    e.bytes(r.receipt_digest.as_bytes());
}

pub fn initial_image_export_grant_bytes_v1(grant: &InitialImageExportBootGrantV1) -> [u8; 880] {
    let mut bytes = [0; 880];
    let mut e = Encoder {
        bytes: &mut bytes,
        cursor: 0,
    };
    e.u16(grant.version);
    e.u16(grant.size);
    e.u32(grant.flags);
    e.u32(grant.creator_pid);
    e.u32(grant.target_full_pid);
    e.u64(grant.target_root);
    e.u64(grant.address_revision);
    e.u64(grant.address_space_incarnation);
    e.u64(grant.export_generation);
    e.u16(grant.region_count);
    e.u16(grant.event_count);
    e.u16(grant.bundle_count);
    e.u16(grant.reserved0);
    for range in [
        grant.projection_cap,
        grant.stream_eventtx,
        grant.ack_eventtx,
    ] {
        e.u32(range.offset);
        e.u32(range.count);
    }
    for generation in grant.event_generations {
        e.u64(generation);
    }
    e.bytes(grant.creation_input_digest.as_bytes());
    e.bytes(grant.export_identity_digest.as_bytes());
    e.bytes(grant.local_projection_digest.as_bytes());
    encode_mapping_request(&mut e, &grant.mapping_request);
    encode_mapping_receipt(&mut e, &grant.mapping_receipt);
    for region in &grant.regions {
        encode_region(&mut e, region);
    }
    debug_assert_eq!(e.cursor, 880);
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialImageExportBootInfoErrorV1 {
    MalformedBase(crate::bootinfo::BootInfoStructuralErrorV1),
    MissingCapabilityArray,
    PreexistingGrant,
    TooLarge,
    WrongOutputLength,
    InvalidGrant(InitialImageExportErrorV1),
    DuplicateCapability,
    MalformedFinal(crate::bootinfo::BootInfoStructuralErrorV1),
}

struct InitialImageExportBaseLayoutV1 {
    cap_record_offset: usize,
    cap_payload_end: usize,
    cap_count: u32,
    end_offset: usize,
    final_len: usize,
}

fn initial_image_export_base_layout_v1(
    base: &[u8],
) -> Result<InitialImageExportBaseLayoutV1, InitialImageExportBootInfoErrorV1> {
    use crate::bootinfo::*;
    use InitialImageExportBootInfoErrorV1 as E;
    validate_bootinfo_blob_structure_v1(base).map_err(E::MalformedBase)?;
    let final_len = base
        .len()
        .checked_add(INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1)
        .filter(|len| *len <= BOOTINFO_MAX_BYTES_V1)
        .ok_or(E::TooLarge)?;
    let header_len = usize::from(u16::from_le_bytes([base[8], base[9]]));
    // Structural validation above proves this complete immutable record slice.
    let records =
        unsafe { BootRecordIter::new(base.as_ptr().add(header_len), base.len() - header_len) };
    let mut cap = None;
    for record in records {
        let offset = header_len + record.offset;
        match record.header.record_type {
            BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1 => return Err(E::PreexistingGrant),
            BOOTREC_CAP_ARRAY => {
                let count = u32::try_from(record.payload.len() / size_of::<BootCapability>())
                    .map_err(|_| E::TooLarge)?;
                cap = Some((
                    offset,
                    offset + size_of::<BootRecordHeader>() + record.payload.len(),
                    count,
                ));
            }
            BOOTREC_END => {
                let (cap_record_offset, cap_payload_end, cap_count) =
                    cap.ok_or(E::MissingCapabilityArray)?;
                return Ok(InitialImageExportBaseLayoutV1 {
                    cap_record_offset,
                    cap_payload_end,
                    cap_count,
                    end_offset: offset,
                    final_len,
                });
            }
            _ => {}
        }
    }
    Err(E::MalformedBase(BootInfoStructuralErrorV1::MissingEnd))
}

/// Determine appended capability indices before computing grant digests.
/// The base must have one CAP_ARRAY, no generated export grant, and room for
/// the complete fixed increment. This observation does not authenticate caps.
pub fn initial_image_export_base_cap_count_v1(
    base: &[u8],
) -> Result<u32, InitialImageExportBootInfoErrorV1> {
    Ok(initial_image_export_base_layout_v1(base)?.cap_count)
}

/// Encode into caller-owned, exactly sized storage without changing the base.
/// Existing capability indices and every other record/padding byte are kept.
/// The caller sets the three appended ranges and seals grant digests first;
/// this function refuses to silently change their digest-bound offsets.
/// Capability MACs are copied and correlated, never authenticated here.
pub fn encode_initial_image_export_final_bootinfo_v1(
    base: &[u8],
    grant: &InitialImageExportBootGrantV1,
    tokens: &[CapToken; INITIAL_IMAGE_EXPORT_CAP_COUNT_V1],
    output: &mut [u8],
) -> Result<(), InitialImageExportBootInfoErrorV1> {
    use crate::bootinfo::*;
    use InitialImageExportBootInfoErrorV1 as E;
    let layout = initial_image_export_base_layout_v1(base)?;
    if output.len() != layout.final_len {
        return Err(E::WrongOutputLength);
    }
    if !initial_image_export_boot_grant_shape_is_valid_v1(grant) {
        return Err(E::InvalidGrant(InitialImageExportErrorV1::InvalidSize));
    }
    let cap_payload_start = layout.cap_record_offset + size_of::<BootRecordHeader>();
    for (ordinal, range) in [
        grant.projection_cap,
        grant.stream_eventtx,
        grant.ack_eventtx,
    ]
    .into_iter()
    .enumerate()
    {
        let expected_offset = layout
            .cap_count
            .checked_add(ordinal as u32)
            .ok_or(E::TooLarge)?;
        if range.count != 1 || range.offset != expected_offset {
            return Err(E::InvalidGrant(
                InitialImageExportErrorV1::InvalidCapabilityRange,
            ));
        }
        let token = tokens[ordinal];
        let (resource_type, rights) = if ordinal == 0 {
            (
                crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                Rights::R.bits(),
            )
        } else {
            (
                crate::capability::EVENT_TX_RESOURCE_TYPE_V1,
                (Rights::R | Rights::W | Rights::S).bits(),
            )
        };
        if token.res_id >> 28 != u32::from(resource_type)
            || token.res_id & 0x0fff_ffff == 0
            || token.rights != rights
            || token.mac == 0
        {
            return Err(E::InvalidGrant(
                InitialImageExportErrorV1::InvalidCapability,
            ));
        }
        if tokens[..ordinal]
            .iter()
            .any(|previous| previous.res_id == token.res_id)
            || base[cap_payload_start..layout.cap_payload_end]
                .chunks_exact(size_of::<BootCapability>())
                .any(|bytes| {
                    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == token.res_id
                })
        {
            return Err(E::DuplicateCapability);
        }
    }
    if grant.export_identity_digest != initial_image_export_identity_digest_v1(grant, tokens)
        || grant.local_projection_digest
            != initial_image_export_local_projection_digest_v1(grant, tokens)
    {
        return Err(E::InvalidGrant(InitialImageExportErrorV1::DigestMismatch));
    }

    const ADDED_CAP_BYTES: usize = INITIAL_IMAGE_EXPORT_CAP_COUNT_V1 * size_of::<BootCapability>();
    let grant_offset = layout.end_offset + ADDED_CAP_BYTES;
    let mut cursor = layout.cap_payload_end;
    output[..cursor].copy_from_slice(&base[..cursor]);
    for token in tokens {
        output[cursor..cursor + 4].copy_from_slice(&token.res_id.to_le_bytes());
        output[cursor + 4..cursor + 8].copy_from_slice(&token.rights.to_le_bytes());
        output[cursor + 8..cursor + 16].copy_from_slice(&token.mac.to_le_bytes());
        cursor += size_of::<BootCapability>();
    }
    output[cursor..grant_offset].copy_from_slice(&base[layout.cap_payload_end..layout.end_offset]);
    output[grant_offset..grant_offset + 2]
        .copy_from_slice(&BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1.to_le_bytes());
    output[grant_offset + 2..grant_offset + 4].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
    output[grant_offset + 4..grant_offset + 8]
        .copy_from_slice(&u32::from(INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1).to_le_bytes());
    let grant_payload_end = grant_offset + 8 + usize::from(INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1);
    output[grant_offset + 8..grant_payload_end]
        .copy_from_slice(&initial_image_export_grant_bytes_v1(grant));
    output[grant_payload_end..].copy_from_slice(&base[layout.end_offset..]);

    let cap_len_offset = layout.cap_record_offset + offset_of!(BootRecordHeader, len);
    let new_cap_bytes = (layout.cap_count as usize + INITIAL_IMAGE_EXPORT_CAP_COUNT_V1)
        * size_of::<BootCapability>();
    output[cap_len_offset..cap_len_offset + 4]
        .copy_from_slice(&(new_cap_bytes as u32).to_le_bytes());
    let length_offset = offset_of!(ExoAbiHeaderV1, bootinfo_len);
    output[length_offset..length_offset + 4]
        .copy_from_slice(&(layout.final_len as u32).to_le_bytes());
    validate_bootinfo_blob_structure_v1(output).map_err(E::MalformedFinal)
}

fn digest(domain: &[u8], bytes: &[u8]) -> Digest256 {
    let mut h = Sha256::new();
    h.update(domain);
    h.update(bytes);
    Digest256::from_bytes(h.finalize().into())
}

pub fn initial_image_creation_input_digest_v2(
    namespace: &crate::namespace::NamespaceConfig,
    base_bootinfo_digest: Digest256,
    initial_export: Option<&InitialImageExportRequestV1>,
) -> Digest256 {
    let mut h = Sha256::new();
    h.update(b"kagiroi.initial_image.creation_input.v2\0");
    h.update(namespace.version.to_le_bytes());
    h.update(namespace.reserved0.to_le_bytes());
    h.update(namespace.fs.raw().to_le_bytes());
    h.update(namespace.net.raw().to_le_bytes());
    h.update(namespace.pid.raw().to_le_bytes());
    h.update(base_bootinfo_digest.as_bytes());
    let (kind, request) = match initial_export {
        None => (
            INITIAL_IMAGE_EXPORT_NONE,
            InitialImageExportRequestV1::default(),
        ),
        Some(request) => (INITIAL_IMAGE_EXPORT_BUNDLE_V1, *request),
    };
    h.update(kind.to_le_bytes());
    h.update(initial_image_export_request_bytes_v1(&request));
    Digest256::from_bytes(h.finalize().into())
}

pub fn initial_image_export_extent_digest_v1(
    region: &InitialImageExportRegionProjectionV1,
) -> Digest256 {
    let mut copy = *region;
    copy.extent_digest = Digest256::zero();
    let mut bytes = [0; 80];
    encode_region(
        &mut Encoder {
            bytes: &mut bytes,
            cursor: 0,
        },
        &copy,
    );
    digest(b"kagiroi.initial_image.export_extent.v1\0", &bytes)
}

/// Token-free mechanism identity. Resource IDs/rights are observations, not
/// authenticated authority; no token MAC is placed in this digest's input.
pub fn initial_image_export_identity_digest_v1(
    grant: &InitialImageExportBootGrantV1,
    ordered_tokens: &[CapToken; INITIAL_IMAGE_EXPORT_CAP_COUNT_V1],
) -> Digest256 {
    let mut copy = *grant;
    copy.export_identity_digest = Digest256::zero();
    copy.local_projection_digest = Digest256::zero();
    let mut h = Sha256::new();
    h.update(b"kagiroi.initial_image.export_identity.v1\0");
    h.update(initial_image_export_grant_bytes_v1(&copy));
    for token in ordered_tokens {
        h.update(token.res_id.to_le_bytes());
        h.update(token.rights.to_le_bytes());
    }
    Digest256::from_bytes(h.finalize().into())
}

pub fn initial_image_export_local_projection_digest_v1(
    grant: &InitialImageExportBootGrantV1,
    ordered_tokens: &[CapToken; INITIAL_IMAGE_EXPORT_CAP_COUNT_V1],
) -> Digest256 {
    let mut copy = *grant;
    copy.local_projection_digest = Digest256::zero();
    let mut h = Sha256::new();
    h.update(b"kagiroi.initial_image.export_local_projection.v1\0");
    h.update(initial_image_export_grant_bytes_v1(&copy));
    for token in ordered_tokens {
        h.update(token.res_id.to_le_bytes());
        h.update(token.rights.to_le_bytes());
        h.update(token.mac.to_le_bytes());
    }
    Digest256::from_bytes(h.finalize().into())
}

/// Structural only, suitable for the BootInfo record walker. Does not check
/// resource ownership, digests, capability ranges or MappingLease authority.
pub fn initial_image_export_boot_grant_shape_is_valid_v1(
    grant: &InitialImageExportBootGrantV1,
) -> bool {
    grant.version == INITIAL_IMAGE_EXPORT_VERSION_V1
        && grant.size == INITIAL_IMAGE_EXPORT_BOOT_GRANT_SIZE_V1
        && grant.flags == 0
        && grant.reserved0 == 0
        && counts_are_exact(grant.region_count, grant.event_count, grant.bundle_count)
        && grant.regions.iter().all(|r| r.reserved0 == 0)
        && grant.mapping_request.flags == 0
        && grant.mapping_request.reserved0 == 0
        && grant.mapping_receipt.flags == 0
        && grant.mapping_receipt.reserved0 == 0
}

pub fn initial_image_export_mapping_ranges_v1(
    grant: &InitialImageExportBootGrantV1,
) -> [MappingLeaseRangeV1; 7] {
    mapping_ranges_from_regions_v1(&grant.regions)
}

fn mapping_ranges_from_regions_v1(
    regions: &[InitialImageExportRegionProjectionV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
) -> [MappingLeaseRangeV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1] {
    core::array::from_fn(|i| MappingLeaseRangeV1 {
        start_va: regions[i].start_va,
        byte_len: regions[i].byte_len,
        required_perms: regions[i].guest_perms,
        reserved0: 0,
    })
}

pub fn initial_image_export_mapping_spans_v1(
    grant: &InitialImageExportBootGrantV1,
) -> [MappingLeasePhysicalSpanV1; 7] {
    mapping_spans_from_regions_v1(&grant.regions)
}

fn mapping_spans_from_regions_v1(
    regions: &[InitialImageExportRegionProjectionV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
) -> [MappingLeasePhysicalSpanV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1] {
    core::array::from_fn(|i| MappingLeasePhysicalSpanV1 {
        range_index: i as u32,
        first_page_index: 0,
        physical_base: regions[i].physical_base,
        page_count: regions[i].page_count,
        actual_perms: regions[i].guest_perms,
    })
}

/// Correlates copied wire data only. A producer must separately retain the
/// exact target, CapTable, kind-3 registry, mappings and EventTx owners.
pub fn validate_initial_image_export_grant_v1(
    grant: &InitialImageExportBootGrantV1,
    request: &InitialImageExportRequestV1,
    caps: &[CapToken],
    expected_target_pid: u32,
    expected_creation_input_digest: Digest256,
) -> Validation {
    use InitialImageExportErrorV1 as E;
    validate_initial_image_export_request_v1(request)?;
    if !initial_image_export_boot_grant_shape_is_valid_v1(grant) {
        return Err(E::InvalidSize);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(grant.creator_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(grant.target_full_pid)
        || grant.creator_pid == grant.target_full_pid
        || grant.target_full_pid != expected_target_pid
        || grant.target_root == 0
        || grant.target_root % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        || grant.address_revision == 0
        || grant.address_space_incarnation == 0
        || grant.export_generation == 0
        || grant.export_generation == u64::MAX
        || grant
            .event_generations
            .iter()
            .any(|g| *g == 0 || *g == u64::MAX)
    {
        return Err(E::InvalidIdentity);
    }
    if grant.creation_input_digest.is_zero()
        || grant.creation_input_digest != expected_creation_input_digest
    {
        return Err(E::InputMismatch);
    }
    let mut tokens = [CapToken::default(); 3];
    let mut offsets = [0; 3];
    for (i, range) in [
        grant.projection_cap,
        grant.stream_eventtx,
        grant.ack_eventtx,
    ]
    .into_iter()
    .enumerate()
    {
        let end = range
            .offset
            .checked_add(range.count)
            .ok_or(E::InvalidCapabilityRange)?;
        if range.count != 1
            || u64::from(end) > caps.len() as u64
            || offsets[..i].contains(&range.offset)
        {
            return Err(E::InvalidCapabilityRange);
        }
        offsets[i] = range.offset;
        tokens[i] = caps[range.offset as usize];
        let ty = if i == 0 {
            crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        } else {
            crate::capability::EVENT_TX_RESOURCE_TYPE_V1
        };
        let rights = if i == 0 {
            Rights::R.bits()
        } else {
            (Rights::R | Rights::W | Rights::S).bits()
        };
        if tokens[i].res_id >> 28 != u32::from(ty)
            || tokens[i].res_id & 0x0fff_ffff == 0
            || tokens[i].rights != rights
            || tokens[i].mac == 0
            || tokens[..i].iter().any(|t| t.res_id == tokens[i].res_id)
        {
            return Err(E::InvalidCapability);
        }
    }
    validate_initial_image_export_region_projections_v1(&grant.regions, &request.regions)?;
    if grant.mapping_receipt.address_space_incarnation != grant.address_space_incarnation {
        return Err(E::InvalidMappingLease);
    }
    validate_mapping_lease_receipt_v1(
        &grant.mapping_request,
        &initial_image_export_mapping_ranges_v1(grant),
        &grant.mapping_receipt,
        &initial_image_export_mapping_spans_v1(grant),
    )
    .map_err(|_| E::InvalidMappingLease)?;
    if grant.export_identity_digest != initial_image_export_identity_digest_v1(grant, &tokens)
        || grant.local_projection_digest
            != initial_image_export_local_projection_digest_v1(grant, &tokens)
    {
        return Err(E::DigestMismatch);
    }
    Ok(())
}

fn validate_initial_image_export_region_projections_v1(
    regions: &[InitialImageExportRegionProjectionV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
    requests: &[InitialImageExportRegionRequestV1; INITIAL_IMAGE_EXPORT_REGION_COUNT_V1],
) -> Validation {
    use InitialImageExportErrorV1 as E;
    for (i, (region, expected)) in regions.iter().zip(requests).enumerate() {
        if usize::from(region.index) != i
            || region.writer_domain != expected.writer_domain
            || region.guest_perms != expected.guest_perms
            || region.start_va != expected.start_va
            || region.byte_len != expected.byte_len
            || region.allocation_generation == 0
            || region.allocation_generation == u64::MAX
            || region.physical_base == 0
            || region.physical_base % MAPPING_LEASE_PAGE_SIZE_V1 != 0
            || u64::from(region.page_count) != region.byte_len / MAPPING_LEASE_PAGE_SIZE_V1
        {
            return Err(E::InvalidRange);
        }
        let end = region
            .physical_base
            .checked_add(region.byte_len)
            .ok_or(E::InvalidRange)?;
        for other in &regions[..i] {
            let other_end = other
                .physical_base
                .checked_add(other.byte_len)
                .ok_or(E::InvalidRange)?;
            if region.physical_base < other_end && other.physical_base < end {
                return Err(E::OverlappingRange);
            }
        }
        if region.extent_digest != initial_image_export_extent_digest_v1(region) {
            return Err(E::DigestMismatch);
        }
    }
    Ok(())
}

/// Shape only. Neither a copied publication word nor this result establishes
/// the unique Kernel symbol, coherent live publication or backing ownership.
pub fn validate_initial_image_export_authority_anchor_v1(
    anchor: &InitialImageExportAuthorityAnchorV1,
) -> Validation {
    use InitialImageExportErrorV1 as E;
    if anchor.publication == 0 {
        return Err(E::Unpublished);
    }
    if anchor.publication != INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1 {
        return Err(E::InvalidPublication);
    }
    if anchor.magic != INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1 {
        return Err(E::InvalidMagic);
    }
    if anchor.version != INITIAL_IMAGE_EXPORT_VERSION_V1 {
        return Err(E::UnsupportedVersion);
    }
    if usize::from(anchor.size) != INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1
        || anchor.authority_page_len != INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u64
    {
        return Err(E::InvalidSize);
    }
    if anchor.flags != 0 || anchor.reserved != [0; 2] {
        return Err(E::NonZeroReserved);
    }
    if anchor.authority_page_pa == 0
        || anchor.authority_page_pa % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        || anchor
            .authority_page_pa
            .checked_add(anchor.authority_page_len)
            .is_none()
    {
        return Err(E::InvalidRange);
    }
    if !authority_generation_is_valid_v1(anchor.export_generation) {
        return Err(E::InvalidIdentity);
    }
    if anchor.export_identity_digest.is_zero() || anchor.authority_page_digest.is_zero() {
        return Err(E::DigestMismatch);
    }
    Ok(())
}

fn authority_generation_is_valid_v1(generation: u64) -> bool {
    generation != 0 && generation != u64::MAX
}

fn authority_scalar_ranges_v1(cells: &InitialImageExportScalarCellsV1) -> [(u64, u64); 4] {
    [
        (cells.creation_admission_pa, 8),
        (cells.proc_pid_pa, 4),
        (cells.proc_root_pa, 8),
        (cells.proc_address_revision_pa, 8),
    ]
}

fn authority_resource_is_valid_v1(resource_id: u32, rights: u32, event: bool) -> bool {
    let (ty, expected_rights) = if event {
        (
            crate::capability::EVENT_TX_RESOURCE_TYPE_V1,
            (Rights::R | Rights::W | Rights::S).bits(),
        )
    } else {
        (
            crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            Rights::R.bits(),
        )
    };
    resource_id >> 28 == u32::from(ty)
        && resource_id & 0x0fff_ffff != 0
        && rights == expected_rights
}

/// Validate bounded geometry and copied commitments only. Root generation,
/// address revision, MappingLease incarnation and export generation are distinct
/// identities and must each be checked against their actual owners by callers.
/// The four cells observe creation admission/address identity, not temporary
/// execution-introduction fences or the complete introduction eligibility state.
pub fn validate_initial_image_export_authority_page_v1(
    page: &InitialImageExportAuthorityPageV1,
) -> Validation {
    use InitialImageExportErrorV1 as E;
    if page.magic != INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1 {
        return Err(E::InvalidMagic);
    }
    if page.version != INITIAL_IMAGE_EXPORT_VERSION_V1 {
        return Err(E::UnsupportedVersion);
    }
    if usize::from(page.size) != INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 {
        return Err(E::InvalidSize);
    }
    if page.flags != 0 || page.reserved0 != 0 || page.regions.iter().any(|r| r.reserved0 != 0) {
        return Err(E::NonZeroReserved);
    }
    if usize::from(page.region_count) != INITIAL_IMAGE_EXPORT_REGION_COUNT_V1
        || usize::from(page.event_count) != INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1
        || page.scalar_count != INITIAL_IMAGE_EXPORT_AUTHORITY_SCALAR_COUNT_V1
    {
        return Err(E::InvalidCount);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(page.creator_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(page.target_full_pid)
        || page.creator_pid == page.target_full_pid
        || page.target_root == 0
        || page.target_root % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        || !authority_generation_is_valid_v1(page.root_generation)
        || !authority_generation_is_valid_v1(page.address_revision)
        || !authority_generation_is_valid_v1(page.address_space_incarnation)
        || !authority_generation_is_valid_v1(page.export_generation)
    {
        return Err(E::InvalidIdentity);
    }
    let root_end = page
        .target_root
        .checked_add(MAPPING_LEASE_PAGE_SIZE_V1)
        .ok_or(E::InvalidRange)?;
    if page.creation_input_digest.is_zero() || page.export_identity_digest.is_zero() {
        return Err(E::DigestMismatch);
    }
    if !authority_resource_is_valid_v1(page.projection.resource_id, page.projection.rights, false) {
        return Err(E::InvalidCapability);
    }
    for (i, event) in page.events.iter().enumerate() {
        if !authority_resource_is_valid_v1(event.resource_id, event.rights, true)
            || event.resource_id == page.projection.resource_id
            || page.events[..i]
                .iter()
                .any(|previous| previous.resource_id == event.resource_id)
        {
            return Err(E::InvalidCapability);
        }
        if !authority_generation_is_valid_v1(event.generation) {
            return Err(E::InvalidIdentity);
        }
    }
    let region_requests = core::array::from_fn(|i| InitialImageExportRegionRequestV1 {
        start_va: page.regions[i].start_va,
        byte_len: page.regions[i].byte_len,
        guest_perms: page.regions[i].guest_perms,
        writer_domain: page.regions[i].writer_domain,
        reserved0: 0,
        reserved1: 0,
    });
    validate_initial_image_export_region_requests_v1(&region_requests)?;
    validate_initial_image_export_region_projections_v1(&page.regions, &region_requests)?;
    if page.mapping_receipt.address_space_incarnation != page.address_space_incarnation {
        return Err(E::InvalidMappingLease);
    }
    validate_mapping_lease_receipt_v1(
        &page.mapping_request,
        &mapping_ranges_from_regions_v1(&page.regions),
        &page.mapping_receipt,
        &mapping_spans_from_regions_v1(&page.regions),
    )
    .map_err(|_| E::InvalidMappingLease)?;

    let cells = authority_scalar_ranges_v1(&page.scalar_cells);
    for (i, &(start, width)) in cells.iter().enumerate() {
        if start == 0 || start % width != 0 {
            return Err(E::InvalidObservationCells);
        }
        let end = start.checked_add(width).ok_or(E::InvalidObservationCells)?;
        for &(other, other_width) in &cells[..i] {
            if start < other + other_width && other < end {
                return Err(E::InvalidObservationCells);
            }
        }
        if start < root_end && page.target_root < end {
            return Err(E::InvalidObservationCells);
        }
        for region in &page.regions {
            // The shared region validator already checked this addition.
            if start < region.physical_base + region.byte_len && region.physical_base < end {
                return Err(E::InvalidObservationCells);
            }
        }
    }
    if page.regions.iter().any(|region| {
        page.target_root < region.physical_base + region.byte_len && region.physical_base < root_end
    }) {
        return Err(E::OverlappingRange);
    }
    Ok(())
}

pub fn initial_image_export_authority_anchor_bytes_v1(
    anchor: &InitialImageExportAuthorityAnchorV1,
) -> Result<[u8; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1], InitialImageExportErrorV1> {
    validate_initial_image_export_authority_anchor_v1(anchor)?;
    let mut bytes = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1];
    let mut e = Encoder {
        bytes: &mut bytes,
        cursor: 0,
    };
    e.u64(anchor.publication);
    e.bytes(&anchor.magic);
    e.u16(anchor.version);
    e.u16(anchor.size);
    e.u32(anchor.flags);
    e.u64(anchor.authority_page_pa);
    e.u64(anchor.authority_page_len);
    e.u64(anchor.export_generation);
    e.bytes(anchor.export_identity_digest.as_bytes());
    e.bytes(anchor.authority_page_digest.as_bytes());
    for reserved in anchor.reserved {
        e.u64(reserved);
    }
    debug_assert_eq!(e.cursor, INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1);
    Ok(bytes)
}

pub fn initial_image_export_authority_page_bytes_v1(
    page: &InitialImageExportAuthorityPageV1,
) -> Result<[u8; INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1], InitialImageExportErrorV1> {
    validate_initial_image_export_authority_page_v1(page)?;
    let mut bytes = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1];
    let mut e = Encoder {
        bytes: &mut bytes,
        cursor: 0,
    };
    e.bytes(&page.magic);
    e.u16(page.version);
    e.u16(page.size);
    e.u32(page.flags);
    e.u32(page.creator_pid);
    e.u32(page.target_full_pid);
    e.u64(page.target_root);
    e.u64(page.root_generation);
    e.u64(page.address_revision);
    e.u64(page.address_space_incarnation);
    e.u64(page.export_generation);
    e.bytes(page.creation_input_digest.as_bytes());
    e.bytes(page.export_identity_digest.as_bytes());
    e.u16(page.region_count);
    e.u16(page.event_count);
    e.u16(page.scalar_count);
    e.u16(page.reserved0);
    e.u32(page.projection.resource_id);
    e.u32(page.projection.rights);
    for event in page.events {
        e.u32(event.resource_id);
        e.u32(event.rights);
        e.u64(event.generation);
    }
    for (address, _) in authority_scalar_ranges_v1(&page.scalar_cells) {
        e.u64(address);
    }
    encode_mapping_request(&mut e, &page.mapping_request);
    encode_mapping_receipt(&mut e, &page.mapping_receipt);
    for region in &page.regions {
        encode_region(&mut e, region);
    }
    debug_assert_eq!(
        e.cursor,
        INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1
    );
    Ok(bytes)
}

// Used only after exact whole-wire length checks. Each fixed-layout decoder
// consumes the bounded fields below; there are no attacker-selected offsets.
struct AuthorityDecoder<'a> {
    bytes: &'a [u8],
    cursor: usize,
}
impl AuthorityDecoder<'_> {
    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut value = [0; N];
        value.copy_from_slice(&self.bytes[self.cursor..self.cursor + N]);
        self.cursor += N;
        value
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.bytes())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes())
    }
    fn digest(&mut self) -> Digest256 {
        Digest256::from_bytes(self.bytes())
    }
    fn mapping_request(&mut self) -> MappingLeaseBindRequestV1 {
        MappingLeaseBindRequestV1 {
            version: self.u16(),
            header_len: self.u16(),
            flags: self.u32(),
            range_count: self.u32(),
            reserved0: self.u32(),
            client_request_id: self.u64(),
            expected_address_space_incarnation: self.u64(),
        }
    }
    fn mapping_receipt(&mut self) -> MappingLeaseReceiptV1 {
        MappingLeaseReceiptV1 {
            version: self.u16(),
            size: self.u16(),
            flags: self.u32(),
            lease_id: self.u64(),
            client_request_id: self.u64(),
            address_space_incarnation: self.u64(),
            mapping_epoch: self.u64(),
            range_count: self.u32(),
            page_count: self.u32(),
            span_count: self.u32(),
            required_span_count: self.u32(),
            reserved0: self.u64(),
            receipt_digest: self.digest(),
        }
    }
    fn region(&mut self) -> InitialImageExportRegionProjectionV1 {
        InitialImageExportRegionProjectionV1 {
            index: self.u16(),
            writer_domain: self.u16(),
            guest_perms: self.u32(),
            start_va: self.u64(),
            byte_len: self.u64(),
            allocation_generation: self.u64(),
            physical_base: self.u64(),
            page_count: self.u32(),
            reserved0: self.u32(),
            extent_digest: self.digest(),
        }
    }
}

pub fn parse_initial_image_export_authority_anchor_v1(
    bytes: &[u8],
) -> Result<InitialImageExportAuthorityAnchorV1, InitialImageExportErrorV1> {
    if bytes.len() != INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 {
        return Err(InitialImageExportErrorV1::InvalidSize);
    }
    let mut d = AuthorityDecoder { bytes, cursor: 0 };
    let anchor = InitialImageExportAuthorityAnchorV1 {
        publication: d.u64(),
        magic: d.bytes(),
        version: d.u16(),
        size: d.u16(),
        flags: d.u32(),
        authority_page_pa: d.u64(),
        authority_page_len: d.u64(),
        export_generation: d.u64(),
        export_identity_digest: d.digest(),
        authority_page_digest: d.digest(),
        reserved: [d.u64(), d.u64()],
    };
    debug_assert_eq!(d.cursor, bytes.len());
    validate_initial_image_export_authority_anchor_v1(&anchor)?;
    Ok(anchor)
}

pub fn parse_initial_image_export_authority_page_v1(
    bytes: &[u8],
) -> Result<InitialImageExportAuthorityPageV1, InitialImageExportErrorV1> {
    if bytes.len() != INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 {
        return Err(InitialImageExportErrorV1::InvalidSize);
    }
    if bytes[INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1..]
        .iter()
        .any(|byte| *byte != 0)
    {
        return Err(InitialImageExportErrorV1::NonZeroReserved);
    }
    let mut d = AuthorityDecoder { bytes, cursor: 0 };
    let page = InitialImageExportAuthorityPageV1 {
        magic: d.bytes(),
        version: d.u16(),
        size: d.u16(),
        flags: d.u32(),
        creator_pid: d.u32(),
        target_full_pid: d.u32(),
        target_root: d.u64(),
        root_generation: d.u64(),
        address_revision: d.u64(),
        address_space_incarnation: d.u64(),
        export_generation: d.u64(),
        creation_input_digest: d.digest(),
        export_identity_digest: d.digest(),
        region_count: d.u16(),
        event_count: d.u16(),
        scalar_count: d.u16(),
        reserved0: d.u16(),
        projection: InitialImageExportResourceProjectionV1 {
            resource_id: d.u32(),
            rights: d.u32(),
        },
        events: core::array::from_fn(|_| InitialImageExportEventProjectionV1 {
            resource_id: d.u32(),
            rights: d.u32(),
            generation: d.u64(),
        }),
        scalar_cells: InitialImageExportScalarCellsV1 {
            creation_admission_pa: d.u64(),
            proc_pid_pa: d.u64(),
            proc_root_pa: d.u64(),
            proc_address_revision_pa: d.u64(),
        },
        mapping_request: d.mapping_request(),
        mapping_receipt: d.mapping_receipt(),
        regions: core::array::from_fn(|_| d.region()),
    };
    debug_assert_eq!(
        d.cursor,
        INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1
    );
    validate_initial_image_export_authority_page_v1(&page)?;
    Ok(page)
}

pub fn initial_image_export_authority_page_digest_v1(
    page: &InitialImageExportAuthorityPageV1,
) -> Result<Digest256, InitialImageExportErrorV1> {
    Ok(digest(
        b"kagiroi.initial_image.export_authority_page.v1\0",
        &initial_image_export_authority_page_bytes_v1(page)?,
    ))
}

/// Correlate copied anchor/page fields. This cannot reject an entirely copied
/// old pair by itself: live ELF/RAM/run binding and coherent actual-cell reads
/// remain mandatory. No host capability, Active state or closure is minted.
pub fn validate_initial_image_export_authority_binding_v1(
    anchor: &InitialImageExportAuthorityAnchorV1,
    page: &InitialImageExportAuthorityPageV1,
) -> Validation {
    use InitialImageExportErrorV1 as E;
    validate_initial_image_export_authority_anchor_v1(anchor)?;
    validate_initial_image_export_authority_page_v1(page)?;
    // The generic validator proves exactly one single-page Kernel writer.
    let authority_region = page
        .regions
        .iter()
        .find(|region| region.writer_domain == INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1)
        .ok_or(E::InvalidWriterOrPermissions)?;
    if anchor.authority_page_pa != authority_region.physical_base
        || anchor.authority_page_len != authority_region.byte_len
        || anchor.export_generation != page.export_generation
        || anchor.export_identity_digest != page.export_identity_digest
    {
        return Err(E::AuthorityBindingMismatch);
    }
    if anchor.authority_page_digest != initial_image_export_authority_page_digest_v1(page)? {
        return Err(E::DigestMismatch);
    }
    Ok(())
}

const _: () = {
    assert!(INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u64 == MAPPING_LEASE_PAGE_SIZE_V1);
    assert!(
        INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1
            <= INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1
    );
    assert!(
        size_of::<InitialImageExportAuthorityAnchorV1>()
            == INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1
    );
    assert!(align_of::<InitialImageExportAuthorityAnchorV1>() == 8);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, publication) == 0);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, magic) == 8);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, version) == 16);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, authority_page_pa) == 24);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, authority_page_len) == 32);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, export_generation) == 40);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, export_identity_digest) == 48);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, authority_page_digest) == 80);
    assert!(offset_of!(InitialImageExportAuthorityAnchorV1, reserved) == 112);
    assert!(size_of::<InitialImageExportResourceProjectionV1>() == 8);
    assert!(size_of::<InitialImageExportEventProjectionV1>() == 16);
    assert!(size_of::<InitialImageExportScalarCellsV1>() == 32);
    assert!(
        size_of::<InitialImageExportAuthorityPageV1>()
            == INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1
    );
    assert!(offset_of!(InitialImageExportAuthorityPageV1, creator_pid) == 16);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, target_root) == 24);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, root_generation) == 32);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, address_revision) == 40);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, address_space_incarnation) == 48);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, export_generation) == 56);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, creation_input_digest) == 64);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, export_identity_digest) == 96);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, region_count) == 128);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, projection) == 136);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, events) == 144);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, scalar_cells) == 176);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, mapping_request) == 208);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, mapping_receipt) == 240);
    assert!(offset_of!(InitialImageExportAuthorityPageV1, regions) == 336);
    assert!(size_of::<InitialImageExportRegionRequestV1>() == 32);
    assert!(align_of::<InitialImageExportRegionRequestV1>() == 8);
    assert!(offset_of!(InitialImageExportRegionRequestV1, byte_len) == 8);
    assert!(offset_of!(InitialImageExportRegionRequestV1, guest_perms) == 16);
    assert!(offset_of!(InitialImageExportRegionRequestV1, writer_domain) == 20);
    assert!(offset_of!(InitialImageExportRegionRequestV1, reserved0) == 22);
    assert!(offset_of!(InitialImageExportRegionRequestV1, reserved1) == 24);
    assert!(size_of::<InitialImageExportEventRequestV1>() == 8);
    assert!(offset_of!(InitialImageExportEventRequestV1, burst) == 4);
    assert!(size_of::<InitialImageExportRequestV1>() == 256);
    assert!(align_of::<InitialImageExportRequestV1>() == 8);
    assert!(offset_of!(InitialImageExportRequestV1, regions) == 16);
    assert!(offset_of!(InitialImageExportRequestV1, events) == 240);
    assert!(size_of::<InitialImageExportRegionProjectionV1>() == 80);
    assert!(align_of::<InitialImageExportRegionProjectionV1>() == 8);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, writer_domain) == 2);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, guest_perms) == 4);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, start_va) == 8);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, byte_len) == 16);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, allocation_generation) == 24);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, physical_base) == 32);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, page_count) == 40);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, reserved0) == 44);
    assert!(offset_of!(InitialImageExportRegionProjectionV1, extent_digest) == 48);
    assert!(size_of::<InitialImageExportBootGrantV1>() == 880);
    assert!(align_of::<InitialImageExportBootGrantV1>() == 8);
    assert!(offset_of!(InitialImageExportBootGrantV1, creator_pid) == 8);
    assert!(offset_of!(InitialImageExportBootGrantV1, target_root) == 16);
    assert!(offset_of!(InitialImageExportBootGrantV1, region_count) == 48);
    assert!(offset_of!(InitialImageExportBootGrantV1, projection_cap) == 56);
    assert!(offset_of!(InitialImageExportBootGrantV1, event_generations) == 80);
    assert!(offset_of!(InitialImageExportBootGrantV1, creation_input_digest) == 96);
    assert!(offset_of!(InitialImageExportBootGrantV1, export_identity_digest) == 128);
    assert!(offset_of!(InitialImageExportBootGrantV1, local_projection_digest) == 160);
    assert!(offset_of!(InitialImageExportBootGrantV1, mapping_request) == 192);
    assert!(offset_of!(InitialImageExportBootGrantV1, mapping_receipt) == 224);
    assert!(offset_of!(InitialImageExportBootGrantV1, regions) == 320);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping_lease::*;

    fn request() -> InitialImageExportRequestV1 {
        let mut next = 0x4000_0000;
        InitialImageExportRequestV1 {
            version: 1,
            size: 256,
            flags: 0,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            reserved0: 0,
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
        }
    }

    fn caps() -> [CapToken; 3] {
        [
            CapToken {
                res_id: 0x8000_0010,
                rights: Rights::R.bits(),
                mac: 11,
            },
            CapToken {
                res_id: 0xd000_0011,
                rights: (Rights::R | Rights::W | Rights::S).bits(),
                mac: 12,
            },
            CapToken {
                res_id: 0xd000_0012,
                rights: (Rights::R | Rights::W | Rights::S).bits(),
                mac: 13,
            },
        ]
    }

    fn grant(
        request: &InitialImageExportRequestV1,
        tokens: &[CapToken; 3],
    ) -> InitialImageExportBootGrantV1 {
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
            creation_input_digest: initial_image_creation_input_digest_v2(
                &crate::namespace::NamespaceConfig::root(),
                Digest256::from_bytes([9; 32]),
                Some(request),
            ),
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
                let r = request.regions[i];
                InitialImageExportRegionProjectionV1 {
                    index: i as u16,
                    writer_domain: r.writer_domain,
                    guest_perms: r.guest_perms,
                    start_va: r.start_va,
                    byte_len: r.byte_len,
                    allocation_generation: i as u64 + 1,
                    physical_base: 0x1000_0000 + i as u64 * 0x100000,
                    page_count: (r.byte_len / 4096) as u32,
                    ..Default::default()
                }
            }),
            ..Default::default()
        };
        reseal(&mut grant, tokens);
        grant
    }

    fn reseal(grant: &mut InitialImageExportBootGrantV1, tokens: &[CapToken; 3]) {
        for region in &mut grant.regions {
            region.extent_digest = initial_image_export_extent_digest_v1(region);
        }
        grant.mapping_receipt.receipt_digest = mapping_lease_receipt_digest_v1(
            &grant.mapping_request,
            &initial_image_export_mapping_ranges_v1(grant),
            &grant.mapping_receipt,
            &initial_image_export_mapping_spans_v1(grant),
        )
        .unwrap();
        grant.export_identity_digest = initial_image_export_identity_digest_v1(grant, tokens);
        grant.local_projection_digest =
            initial_image_export_local_projection_digest_v1(grant, tokens);
    }

    fn authority_page_from_local_fixture(
        grant: &InitialImageExportBootGrantV1,
        tokens: &[CapToken; 3],
    ) -> InitialImageExportAuthorityPageV1 {
        InitialImageExportAuthorityPageV1 {
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1,
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u16,
            creator_pid: grant.creator_pid,
            target_full_pid: grant.target_full_pid,
            target_root: grant.target_root,
            root_generation: 19,
            address_revision: grant.address_revision,
            address_space_incarnation: grant.address_space_incarnation,
            export_generation: grant.export_generation,
            creation_input_digest: grant.creation_input_digest,
            export_identity_digest: grant.export_identity_digest,
            region_count: INITIAL_IMAGE_EXPORT_REGION_COUNT_V1 as u16,
            event_count: INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1 as u16,
            scalar_count: INITIAL_IMAGE_EXPORT_AUTHORITY_SCALAR_COUNT_V1,
            projection: InitialImageExportResourceProjectionV1 {
                resource_id: tokens[0].res_id,
                rights: tokens[0].rights,
            },
            events: core::array::from_fn(|i| InitialImageExportEventProjectionV1 {
                resource_id: tokens[i + 1].res_id,
                rights: tokens[i + 1].rights,
                generation: grant.event_generations[i],
            }),
            scalar_cells: InitialImageExportScalarCellsV1 {
                creation_admission_pa: 0x3000,
                proc_pid_pa: 0x4000,
                proc_root_pa: 0x5000,
                proc_address_revision_pa: 0x6000,
            },
            mapping_request: grant.mapping_request,
            mapping_receipt: grant.mapping_receipt,
            regions: grant.regions,
            ..Default::default()
        }
    }

    fn authority_page() -> InitialImageExportAuthorityPageV1 {
        let tokens = caps();
        authority_page_from_local_fixture(&grant(&request(), &tokens), &tokens)
    }

    fn authority_anchor(
        page: &InitialImageExportAuthorityPageV1,
    ) -> InitialImageExportAuthorityAnchorV1 {
        InitialImageExportAuthorityAnchorV1 {
            publication: INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1,
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1,
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 as u16,
            authority_page_pa: page
                .regions
                .iter()
                .find(|r| r.writer_domain == INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1)
                .unwrap()
                .physical_base,
            authority_page_len: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 as u64,
            export_generation: page.export_generation,
            export_identity_digest: page.export_identity_digest,
            authority_page_digest: initial_image_export_authority_page_digest_v1(page).unwrap(),
            ..Default::default()
        }
    }

    fn reseal_authority_regions(page: &mut InitialImageExportAuthorityPageV1) {
        for region in &mut page.regions {
            region.extent_digest = initial_image_export_extent_digest_v1(region);
        }
        page.mapping_receipt.receipt_digest = mapping_lease_receipt_digest_v1(
            &page.mapping_request,
            &mapping_ranges_from_regions_v1(&page.regions),
            &page.mapping_receipt,
            &mapping_spans_from_regions_v1(&page.regions),
        )
        .unwrap();
    }

    #[test]
    fn authority_wire_rejects_truncation_extension_and_every_reserved_tail_byte() {
        let page = authority_page();
        let bytes = initial_image_export_authority_page_bytes_v1(&page).unwrap();
        for length in 0..bytes.len() {
            assert_eq!(
                parse_initial_image_export_authority_page_v1(&bytes[..length]),
                Err(InitialImageExportErrorV1::InvalidSize)
            );
        }
        let mut extended = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1 + 1];
        extended[..bytes.len()].copy_from_slice(&bytes);
        assert_eq!(
            parse_initial_image_export_authority_page_v1(&extended),
            Err(InitialImageExportErrorV1::InvalidSize)
        );
        for offset in INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_PAYLOAD_SIZE_V1..bytes.len() {
            let mut altered = bytes;
            altered[offset] = 1;
            assert_eq!(
                parse_initial_image_export_authority_page_v1(&altered),
                Err(InitialImageExportErrorV1::NonZeroReserved)
            );
        }
        let bytes =
            initial_image_export_authority_anchor_bytes_v1(&authority_anchor(&page)).unwrap();
        for length in 0..bytes.len() {
            assert_eq!(
                parse_initial_image_export_authority_anchor_v1(&bytes[..length]),
                Err(InitialImageExportErrorV1::InvalidSize)
            );
        }
        let mut extended = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1 + 1];
        extended[..bytes.len()].copy_from_slice(&bytes);
        assert_eq!(
            parse_initial_image_export_authority_anchor_v1(&extended),
            Err(InitialImageExportErrorV1::InvalidSize)
        );
    }

    #[test]
    fn authority_anchor_rejects_unpublished_unknown_version_reserved_and_malformed_shape() {
        let valid = authority_anchor(&authority_page());
        assert_eq!(
            parse_initial_image_export_authority_anchor_v1(&[0; 128]),
            Err(InitialImageExportErrorV1::Unpublished)
        );
        let mutations: [fn(&mut InitialImageExportAuthorityAnchorV1); 15] = [
            |a| a.publication = 0,
            |a| a.publication = 2,
            |a| a.magic[0] ^= 1,
            |a| a.version += 1,
            |a| a.size -= 1,
            |a| a.flags = 1,
            |a| a.authority_page_len *= 2,
            |a| a.authority_page_pa = 0,
            |a| a.authority_page_pa += 1,
            |a| a.authority_page_pa = u64::MAX & !4095,
            |a| a.export_generation = 0,
            |a| a.export_generation = u64::MAX,
            |a| a.export_identity_digest = Digest256::zero(),
            |a| a.authority_page_digest = Digest256::zero(),
            |a| a.reserved[1] = 1,
        ];
        for mutate in mutations {
            let mut altered = valid;
            mutate(&mut altered);
            assert_ne!(altered, valid);
            assert!(validate_initial_image_export_authority_anchor_v1(&altered).is_err());
            assert!(initial_image_export_authority_anchor_bytes_v1(&altered).is_err());
        }
        let bytes = initial_image_export_authority_anchor_bytes_v1(&valid).unwrap();
        for offset in [0, 8, 16, 18, 20, 112, 120] {
            let mut altered = bytes;
            altered[offset] ^= 2;
            assert!(parse_initial_image_export_authority_anchor_v1(&altered).is_err());
        }
    }

    #[test]
    fn authority_page_refuses_drift_in_each_part_it_commits() {
        use InitialImageExportErrorV1 as E;
        let valid = authority_page();
        assert_eq!(
            validate_initial_image_export_authority_page_v1(&valid),
            Ok(())
        );
        let cases: [(fn(&mut InitialImageExportAuthorityPageV1), E); 46] = [
            (|p| p.magic[0] ^= 1, E::InvalidMagic),
            (|p| p.version += 1, E::UnsupportedVersion),
            (|p| p.size -= 1, E::InvalidSize),
            (|p| p.reserved0 = 1, E::NonZeroReserved),
            (|p| p.regions[0].reserved0 = 1, E::NonZeroReserved),
            (|p| p.flags = 1, E::NonZeroReserved),
            (|p| p.region_count -= 1, E::InvalidCount),
            (|p| p.event_count -= 1, E::InvalidCount),
            (|p| p.scalar_count -= 1, E::InvalidCount),
            (|p| p.creator_pid = 0, E::InvalidIdentity),
            (|p| p.target_full_pid = 0, E::InvalidIdentity),
            (|p| p.target_root = 0, E::InvalidIdentity),
            (|p| p.address_revision = 0, E::InvalidIdentity),
            (|p| p.target_full_pid = p.creator_pid, E::InvalidIdentity),
            (|p| p.target_root += 1, E::InvalidIdentity),
            (|p| p.root_generation = 0, E::InvalidIdentity),
            (|p| p.export_generation = u64::MAX, E::InvalidIdentity),
            (|p| p.events[0].generation = 0, E::InvalidIdentity),
            (|p| p.target_root = u64::MAX & !4095, E::InvalidRange),
            (
                |p| p.export_identity_digest = Digest256::zero(),
                E::DigestMismatch,
            ),
            (
                |p| p.creation_input_digest = Digest256::zero(),
                E::DigestMismatch,
            ),
            (
                |p| p.projection.rights |= Rights::W.bits(),
                E::InvalidCapability,
            ),
            (
                |p| p.projection.resource_id &= !0x0fff_ffff,
                E::InvalidCapability,
            ),
            (|p| p.events[0].rights = 0, E::InvalidCapability),
            (
                |p| p.events[1].resource_id = p.events[0].resource_id,
                E::InvalidCapability,
            ),
            (
                |p| p.regions[6].guest_perms |= MAPPING_LEASE_PERM_WRITE,
                E::InvalidWriterOrPermissions,
            ),
            (
                |p| p.regions[2].guest_perms |= MAPPING_LEASE_PERM_WRITE,
                E::InvalidWriterOrPermissions,
            ),
            (
                |p| p.regions[1].start_va = p.regions[0].start_va,
                E::OverlappingRange,
            ),
            (|p| p.regions[0].index = 1, E::InvalidRange),
            (|p| p.regions[0].start_va = 0, E::InvalidRange),
            (|p| p.regions[0].physical_base = 0, E::InvalidRange),
            (|p| p.regions[0].allocation_generation = 0, E::InvalidRange),
            (
                |p| p.regions[0].physical_base = u64::MAX & !4095,
                E::InvalidRange,
            ),
            (
                |p| p.regions[1].physical_base = p.regions[0].physical_base,
                E::OverlappingRange,
            ),
            (
                |p| p.target_root = p.regions[0].physical_base,
                E::OverlappingRange,
            ),
            (
                |p| p.regions[0].extent_digest = Digest256::zero(),
                E::DigestMismatch,
            ),
            (|p| p.mapping_request.reserved0 = 1, E::InvalidMappingLease),
            (|p| p.mapping_receipt.reserved0 = 1, E::InvalidMappingLease),
            (
                |p| p.mapping_receipt.address_space_incarnation += 1,
                E::InvalidMappingLease,
            ),
            (
                |p| p.mapping_receipt.page_count -= 1,
                E::InvalidMappingLease,
            ),
            (|p| p.mapping_receipt.lease_id = 0, E::InvalidMappingLease),
            (
                |p| p.mapping_request.expected_address_space_incarnation = 99,
                E::InvalidMappingLease,
            ),
            (
                |p| p.scalar_cells.proc_pid_pa += 2,
                E::InvalidObservationCells,
            ),
            (
                |p| p.scalar_cells.proc_root_pa = p.scalar_cells.proc_pid_pa,
                E::InvalidObservationCells,
            ),
            (
                |p| p.scalar_cells.proc_root_pa = p.target_root,
                E::InvalidObservationCells,
            ),
            (
                |p| p.scalar_cells.proc_root_pa = p.regions[6].physical_base,
                E::InvalidObservationCells,
            ),
        ];
        for (index, (mutate, error)) in cases.into_iter().enumerate() {
            let mut altered = valid;
            mutate(&mut altered);
            assert_eq!(
                validate_initial_image_export_authority_page_v1(&altered),
                Err(error),
                "case {index}"
            );
        }
    }

    #[test]
    fn authority_binding_rejects_stale_generation_identity_cells_and_moved_page() {
        let valid = authority_page();
        let anchor = authority_anchor(&valid);
        let mutations: [fn(&mut InitialImageExportAuthorityPageV1); 12] = [
            |p| p.root_generation += 1,
            |p| p.address_revision += 1,
            |p| p.export_generation += 1,
            |p| p.target_root += 0x10000,
            |p| p.target_full_pid = 3,
            |p| p.creator_pid = 4,
            |p| p.creation_input_digest = Digest256::from_bytes([2; 32]),
            |p| p.export_identity_digest = Digest256::from_bytes([3; 32]),
            |p| p.events[0].generation += 1,
            |p| p.scalar_cells.proc_pid_pa += 4,
            |p| p.projection.resource_id += 1,
            |p| p.events[1].resource_id += 1,
        ];
        for mutate in mutations {
            let mut changed = valid;
            mutate(&mut changed);
            assert_ne!(changed, valid);
            assert_eq!(
                validate_initial_image_export_authority_page_v1(&changed),
                Ok(())
            );
            assert!(validate_initial_image_export_authority_binding_v1(&anchor, &changed).is_err());
        }
        let mut moved = valid;
        moved.regions[6].physical_base += MAPPING_LEASE_PAGE_SIZE_V1;
        reseal_authority_regions(&mut moved);
        assert_eq!(
            validate_initial_image_export_authority_page_v1(&moved),
            Ok(())
        );
        assert_eq!(
            validate_initial_image_export_authority_binding_v1(&anchor, &moved),
            Err(InitialImageExportErrorV1::AuthorityBindingMismatch)
        );
        let mut reincarnated = valid;
        reincarnated.address_space_incarnation += 1;
        reincarnated.mapping_receipt.address_space_incarnation =
            reincarnated.address_space_incarnation;
        reseal_authority_regions(&mut reincarnated);
        assert_eq!(
            validate_initial_image_export_authority_page_v1(&reincarnated),
            Ok(())
        );
        assert_eq!(
            validate_initial_image_export_authority_binding_v1(&anchor, &reincarnated),
            Err(InitialImageExportErrorV1::DigestMismatch)
        );
        let mut reallocated = valid;
        reallocated.regions[0].allocation_generation += 1;
        reseal_authority_regions(&mut reallocated);
        assert_eq!(
            validate_initial_image_export_authority_page_v1(&reallocated),
            Ok(())
        );
        assert_eq!(
            validate_initial_image_export_authority_binding_v1(&anchor, &reallocated),
            Err(InitialImageExportErrorV1::DigestMismatch)
        );
        // A fully copied old pair still correlates. Live provenance/coherence
        // cannot be supplied by a pure ABI parser or a self-consistent digest.
        assert_eq!(
            validate_initial_image_export_authority_binding_v1(&anchor, &valid),
            Ok(())
        );
    }

    #[test]
    fn request_rejects_unknown_reserved_counts_and_event_configuration() {
        let valid = request();
        let mutations: [fn(&mut InitialImageExportRequestV1); 11] = [
            |r| r.version += 1,
            |r| r.size -= 1,
            |r| r.flags = 1,
            |r| r.reserved0 = 1,
            |r| r.region_count = 8,
            |r| r.event_count = 1,
            |r| r.bundle_count = 2,
            |r| r.regions[0].reserved0 = 1,
            |r| r.regions[0].reserved1 = 1,
            |r| r.events[0].rate = 0,
            |r| r.events[1].burst = 0,
        ];
        for mutate in mutations {
            assert!(validate_initial_image_export_request_v1(&valid).is_ok());
            let mut altered = valid;
            mutate(&mut altered);
            assert_ne!(altered, valid);
            assert!(validate_initial_image_export_request_v1(&altered).is_err());
        }
    }

    #[test]
    fn request_rejects_alias_overflow_and_writer_escalation() {
        let valid = request();
        let mutations: [fn(&mut InitialImageExportRequestV1); 12] = [
            |r| r.regions[0].start_va = 0,
            |r| r.regions[0].start_va += 1,
            |r| r.regions[0].byte_len = 0,
            |r| r.regions[0].byte_len += 1,
            |r| r.regions[1].start_va = r.regions[0].start_va,
            |r| r.regions[6].start_va = u64::MAX & !4095,
            |r| r.regions[0].guest_perms = 7,
            |r| r.regions[2].guest_perms = 3,
            |r| r.regions[6].guest_perms = 3,
            |r| r.regions[0].writer_domain = 4,
            |r| r.regions[6].writer_domain = 2,
            |r| {
                r.regions[0].byte_len += 4096;
                for region in &mut r.regions[1..] {
                    region.start_va += 4096;
                }
            },
        ];
        for mutate in mutations {
            let mut altered = valid;
            mutate(&mut altered);
            assert_ne!(altered, valid);
            assert!(validate_initial_image_export_request_v1(&altered).is_err());
        }
    }

    #[test]
    fn copied_grant_correlates_exact_request_caps_and_real_lease_vocabulary() {
        let request = request();
        let caps = caps();
        let grant = grant(&request, &caps);
        assert_eq!(
            validate_initial_image_export_grant_v1(
                &grant,
                &request,
                &caps,
                2,
                grant.creation_input_digest
            ),
            Ok(())
        );
        assert!(
            validate_initial_image_export_grant_v1(
                &grant,
                &request,
                &caps,
                4098,
                grant.creation_input_digest
            )
            .is_err()
        );
        assert!(
            validate_initial_image_export_grant_v1(&grant, &request, &caps, 2, Digest256::zero())
                .is_err()
        );
        let mut altered_request = request;
        altered_request.events[0].rate += 1;
        let changed_input = initial_image_creation_input_digest_v2(
            &crate::namespace::NamespaceConfig::root(),
            Digest256::from_bytes([9; 32]),
            Some(&altered_request),
        );
        assert!(
            validate_initial_image_export_grant_v1(
                &grant,
                &altered_request,
                &caps,
                2,
                changed_input
            )
            .is_err()
        );
    }

    #[test]
    fn grant_rejects_caprange_and_token_mutations() {
        let request = request();
        let caps = caps();
        let grant = grant(&request, &caps);
        let mutations: [fn(&mut InitialImageExportBootGrantV1); 5] = [
            |g| g.projection_cap.count = 0,
            |g| g.stream_eventtx.count = 2,
            |g| g.ack_eventtx.offset = 3,
            |g| g.ack_eventtx.offset = u32::MAX,
            |g| g.ack_eventtx.offset = g.stream_eventtx.offset,
        ];
        for mutate in mutations {
            let mut changed = grant;
            mutate(&mut changed);
            reseal(&mut changed, &caps);
            assert_eq!(
                validate_initial_image_export_grant_v1(
                    &changed,
                    &request,
                    &caps,
                    2,
                    grant.creation_input_digest
                ),
                Err(InitialImageExportErrorV1::InvalidCapabilityRange)
            );
        }
        for index in 0..3 {
            for kind in 0..4 {
                let mut changed_caps = caps;
                match kind {
                    0 => changed_caps[index].mac = 0,
                    1 => changed_caps[index].rights |= Rights::D.bits(),
                    2 => changed_caps[index].res_id ^= 0x1000_0000,
                    _ => changed_caps[index].res_id &= 0xf000_0000,
                }
                let mut changed = grant;
                reseal(&mut changed, &changed_caps);
                assert_eq!(
                    validate_initial_image_export_grant_v1(
                        &changed,
                        &request,
                        &changed_caps,
                        2,
                        grant.creation_input_digest
                    ),
                    Err(InitialImageExportErrorV1::InvalidCapability)
                );
            }
        }
        let mut duplicate = caps;
        duplicate[2] = duplicate[1];
        let mut changed = grant;
        reseal(&mut changed, &duplicate);
        assert_eq!(
            validate_initial_image_export_grant_v1(
                &changed,
                &request,
                &duplicate,
                2,
                grant.creation_input_digest
            ),
            Err(InitialImageExportErrorV1::InvalidCapability)
        );
    }

    #[test]
    fn public_identity_excludes_mac_but_local_projection_binds_it() {
        let request = request();
        let caps = caps();
        let grant = grant(&request, &caps);
        let mut changed = caps;
        changed[1].mac ^= 1;
        assert_eq!(
            initial_image_export_identity_digest_v1(&grant, &changed),
            grant.export_identity_digest
        );
        assert_ne!(
            initial_image_export_local_projection_digest_v1(&grant, &changed),
            grant.local_projection_digest
        );
        assert!(
            validate_initial_image_export_grant_v1(
                &grant,
                &request,
                &changed,
                2,
                grant.creation_input_digest
            )
            .is_err()
        );
    }

    fn base_bootinfo() -> std::vec::Vec<u8> {
        use crate::bootinfo::*;
        let mut bytes = std::vec![0u8; 48];
        bytes[0..4].copy_from_slice(&crate::version::EXO_ABI_MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&crate::version::EXO_ABI_MAJOR.to_le_bytes());
        bytes[6..8].copy_from_slice(&crate::version::EXO_ABI_MINOR.to_le_bytes());
        bytes[8..10].copy_from_slice(&32u16.to_le_bytes());
        bytes[10..14].copy_from_slice(&[
            crate::version::EXO_ABI_ARCH_AARCH64,
            crate::version::EXO_ABI_ENDIAN_LE,
            crate::version::EXO_ABI_PTR_WIDTH_64,
            crate::version::EXO_ABI_CALLCONV_AAPCS64,
        ]);
        bytes[14..16].copy_from_slice(&1u16.to_le_bytes());
        bytes[20..24].copy_from_slice(&48u32.to_le_bytes());
        bytes[32..34].copy_from_slice(&BOOTREC_CAP_ARRAY.to_le_bytes());
        bytes[34..36].copy_from_slice(&1u16.to_le_bytes());
        bytes[40..42].copy_from_slice(&BOOTREC_END.to_le_bytes());
        bytes[42..44].copy_from_slice(&1u16.to_le_bytes());
        bytes
    }

    fn append_boot_record_for_test(bytes: &mut std::vec::Vec<u8>, kind: u16, payload: &[u8]) {
        bytes.extend_from_slice(&kind.to_le_bytes());
        bytes.extend_from_slice(&crate::bootinfo::BOOTREC_VERSION_V1.to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes.resize(crate::bootinfo::align_up(bytes.len(), 8), 0);
    }

    fn encoder_base_for_test(cap_count: usize, caps_first: bool) -> std::vec::Vec<u8> {
        use crate::bootinfo::*;
        let mut bytes = base_bootinfo();
        bytes.truncate(32);
        let mut payload = std::vec::Vec::new();
        for index in 0..cap_count {
            payload.extend_from_slice(&(0x1000_0001u32 + index as u32).to_le_bytes());
            payload.extend_from_slice(&Rights::R.bits().to_le_bytes());
            payload.extend_from_slice(&(index as u64 + 101).to_le_bytes());
        }
        if !caps_first {
            append_boot_record_for_test(&mut bytes, BOOTREC_MEM_TOTAL, &1234u64.to_le_bytes());
        }
        append_boot_record_for_test(&mut bytes, BOOTREC_CAP_ARRAY, &payload);
        if caps_first {
            append_boot_record_for_test(&mut bytes, BOOTREC_MEM_TOTAL, &1234u64.to_le_bytes());
        }
        let mut rootfs = std::vec![0u8; size_of::<BootRootFsV1>() + 1];
        *rootfs.last_mut().unwrap() = 0x5a;
        append_boot_record_for_test(&mut bytes, BOOTREC_ROOTFS, &rootfs);
        append_boot_record_for_test(&mut bytes, BOOTREC_END, &[]);
        let len = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&len.to_le_bytes());
        assert_eq!(validate_bootinfo_blob_structure_v1(&bytes), Ok(()));
        bytes
    }

    fn encoder_grant_for_test(
        base: &[u8],
        tokens: &[CapToken; 3],
    ) -> InitialImageExportBootGrantV1 {
        let count = initial_image_export_base_cap_count_v1(base).unwrap();
        let mut grant = grant(&request(), tokens);
        grant.projection_cap.offset = count;
        grant.stream_eventtx.offset = count + 1;
        grant.ack_eventtx.offset = count + 2;
        reseal(&mut grant, tokens);
        grant
    }

    #[test]
    fn final_bootinfo_encoder_preserves_base_caps_other_records_padding_and_end() {
        use crate::bootinfo::*;
        for (count, caps_first) in [(0, true), (2, true), (2, false)] {
            let base = encoder_base_for_test(count, caps_first);
            let snapshot = base.clone();
            let layout = initial_image_export_base_layout_v1(&base).unwrap();
            let tokens = caps();
            let grant = encoder_grant_for_test(&base, &tokens);
            let mut output = std::vec![0xa5; base.len() + INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1];
            assert_eq!(
                encode_initial_image_export_final_bootinfo_v1(&base, &grant, &tokens, &mut output),
                Ok(())
            );
            assert_eq!(base, snapshot);
            assert_eq!(validate_bootinfo_blob_structure_v1(&output), Ok(()));
            assert_eq!(&output[..20], &base[..20]);
            assert_eq!(
                &output[24..layout.cap_record_offset + 4],
                &base[24..layout.cap_record_offset + 4]
            );
            let payload_start = layout.cap_record_offset + size_of::<BootRecordHeader>();
            assert_eq!(
                &output[payload_start..layout.cap_payload_end],
                &base[payload_start..layout.cap_payload_end]
            );
            assert_eq!(
                &output[layout.cap_payload_end + 48..layout.end_offset + 48],
                &base[layout.cap_payload_end..layout.end_offset]
            );
            assert_eq!(&output[output.len() - 8..], &base[base.len() - 8..]);
            let records =
                unsafe { BootRecordIter::new(output.as_ptr().add(32), output.len() - 32) };
            let mut observed_caps = std::vec::Vec::new();
            let mut observed_grant = None;
            for record in records {
                if record.header.record_type == BOOTREC_CAP_ARRAY {
                    for bytes in record.payload.chunks_exact(16) {
                        observed_caps.push(CapToken {
                            res_id: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                            rights: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                            mac: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
                        });
                    }
                } else if record.header.record_type == BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1 {
                    observed_grant = Some(unsafe {
                        core::ptr::read_unaligned(
                            record
                                .payload
                                .as_ptr()
                                .cast::<InitialImageExportBootGrantV1>(),
                        )
                    });
                }
            }
            assert_eq!(&observed_caps[count..], &tokens);
            assert_eq!(observed_grant, Some(grant));
            assert_eq!(
                validate_initial_image_export_grant_v1(
                    &grant,
                    &request(),
                    &observed_caps,
                    grant.target_full_pid,
                    grant.creation_input_digest,
                ),
                Ok(())
            );
        }
    }

    #[test]
    fn final_bootinfo_encoder_rejects_offsets_digest_tokens_and_output_size_before_writing() {
        let base = encoder_base_for_test(2, false);
        let tokens = caps();
        let grant = encoder_grant_for_test(&base, &tokens);
        for mutation in 0..7 {
            let mut changed = grant;
            let mut changed_tokens = tokens;
            let mut output = std::vec![0xa5; base.len() + INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1];
            match mutation {
                0 => changed.projection_cap.offset -= 1,
                1 => changed.ack_eventtx.count = 2,
                2 => changed.export_identity_digest = Digest256::zero(),
                3 => changed_tokens[1].rights = Rights::R.bits(),
                4 => changed_tokens[2].res_id = changed_tokens[1].res_id,
                5 => changed_tokens[2].mac ^= 1,
                6 => {
                    output.pop();
                }
                _ => unreachable!(),
            }
            let before = output.clone();
            assert!(
                encode_initial_image_export_final_bootinfo_v1(
                    &base,
                    &changed,
                    &changed_tokens,
                    &mut output
                )
                .is_err(),
                "mutation {mutation}"
            );
            assert_eq!(output, before);
        }
        let mut colliding_base = base.clone();
        let layout = initial_image_export_base_layout_v1(&base).unwrap();
        let start = layout.cap_record_offset + 8;
        colliding_base[start..start + 4].copy_from_slice(&tokens[0].res_id.to_le_bytes());
        let mut output = std::vec![0xa5; base.len() + INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1];
        assert_eq!(
            encode_initial_image_export_final_bootinfo_v1(
                &colliding_base,
                &grant,
                &tokens,
                &mut output
            ),
            Err(InitialImageExportBootInfoErrorV1::DuplicateCapability)
        );
        assert!(output.iter().all(|byte| *byte == 0xa5));
    }

    #[test]
    fn creator_base_rejects_generated_grant_and_missing_cap_array() {
        use crate::bootinfo::*;
        use crate::proc::validate_initial_image_base_bootinfo_v2;
        let mut bytes = base_bootinfo();
        assert!(validate_initial_image_base_bootinfo_v2(&bytes, true));
        bytes.drain(32..40);
        bytes[20..24].copy_from_slice(&40u32.to_le_bytes());
        assert!(validate_initial_image_base_bootinfo_v2(&bytes, false));
        assert!(!validate_initial_image_base_bootinfo_v2(&bytes, true));
        let request = request();
        let payload = initial_image_export_grant_bytes_v1(&grant(&request, &caps()));
        bytes.truncate(32);
        bytes.extend_from_slice(&BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&880u32.to_le_bytes());
        bytes.extend_from_slice(&payload);
        bytes.extend_from_slice(&BOOTREC_END.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let len = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&len.to_le_bytes());
        assert_eq!(validate_bootinfo_blob_structure_v1(&bytes), Ok(()));
        assert!(!validate_initial_image_base_bootinfo_v2(&bytes, false));
        assert!(!validate_initial_image_base_bootinfo_v2(&bytes, true));
    }
}

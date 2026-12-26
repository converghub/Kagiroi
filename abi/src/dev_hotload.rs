//! Dev-only service hotload capsule ABI.
//!
//! V1 is intentionally narrow: one aarch64 service ELF per capsule, loaded by
//! QEMU at a fixed physical address during local development.

use sha2::{Digest, Sha256};

pub const DEV_HOTLOAD_MAGIC_BYTES: &[u8; 4] = b"KDH1";
pub const DEV_HOTLOAD_MAGIC: u32 = u32::from_le_bytes(*DEV_HOTLOAD_MAGIC_BYTES);
pub const DEV_HOTLOAD_VERSION_V1: u16 = 1;
pub const DEV_HOTLOAD_VERSION_V2: u16 = 2;
pub const DEV_HOTLOAD_ARCH_AARCH64: u16 = 1;
pub const DEV_HOTLOAD_SERVICE_DISPLAYOS: u16 = 1;
pub const DEV_HOTLOAD_SERVICE_ORCHESTRATOROS: u16 = 2;
pub const DEV_HOTLOAD_SERVICE_HELLO_WORLD: u16 = 3;
pub const DEV_HOTLOAD_IMAGE_KIND_ELF: u16 = 1;
pub const DEV_HOTLOAD_FLAG_STRICT: u32 = 1 << 0;
// Reserve the top 64 MiB of the canonical QEMU virt 2 GiB DRAM window.  The
// kernel's embedded service payloads can make its read-only PT_LOAD span more
// than 1 GiB, so a capsule below 0x8000_0000 can alias the boot image itself.
pub const DEV_HOTLOAD_AARCH64_PHYS_BASE: u64 = 0xbc00_0000;
pub const DEV_HOTLOAD_AARCH64_PHYS_END: u64 = 0xc000_0000;
pub const DEV_HOTLOAD_AARCH64_MAX_BYTES: u64 =
    DEV_HOTLOAD_AARCH64_PHYS_END - DEV_HOTLOAD_AARCH64_PHYS_BASE;
pub const DEV_HOTLOAD_HEADER_LEN: u16 = core::mem::size_of::<DevHotloadHeaderV1>() as u16;
pub const DEV_HOTLOAD_ENTRY_LEN: u16 = core::mem::size_of::<DevHotloadEntryV1>() as u16;
pub const DEV_HOTLOAD_CAPSULE_HEADER_LEN: u16 = DEV_HOTLOAD_HEADER_LEN;
pub const DEV_HOTLOAD_HEADER_V2_LEN: u16 = core::mem::size_of::<DevHotloadHeaderV2>() as u16;
pub const DEV_HOTLOAD_ENTRY_V2_LEN: u16 = core::mem::size_of::<DevHotloadEntryV2>() as u16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevHotloadHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub header_len: u16,
    pub flags: u32,
    pub arch: u16,
    pub entry_count: u16,
    pub capsule_len: u64,
    pub entries_offset: u64,
    pub entries_len: u64,
    pub reserved: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevHotloadEntryV1 {
    pub service: u16,
    pub image_kind: u16,
    pub flags: u32,
    pub offset: u64,
    pub bytes: u64,
    pub sha256: [u8; 32],
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevHotloadHeaderV2 {
    pub magic: u32,
    pub version: u16,
    pub header_len: u16,
    pub flags: u32,
    pub arch: u16,
    pub entry_count: u16,
    pub capsule_len: u64,
    pub entries_offset: u64,
    pub entries_len: u64,
    pub manifest_offset: u64,
    pub manifest_len: u64,
    pub manifest_sha256: [u8; 32],
    pub reserved: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevHotloadEntryV2 {
    pub service_id: [u8; 32],
    pub image_kind: u16,
    pub reserved0: u16,
    pub flags: u32,
    pub offset: u64,
    pub bytes: u64,
    pub elf_sha256: [u8; 32],
    pub reserved: [u64; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevHotloadError {
    TooSmall,
    BadMagic,
    BadVersion,
    BadHeaderLen,
    UnsupportedArch,
    UnsupportedService,
    UnsupportedImageKind,
    BadFlags,
    BadEntryCount,
    CapsuleLenMismatch,
    CapsuleLenTooLarge,
    InvalidEntryRange,
    InvalidElfRange,
    EmptyElf,
    BadElfMagic,
    BadSha256,
    BadManifestSha256,
    NonZeroReserved,
    InvalidManifestRange,
    InvalidPayloadSequence,
    UnknownServiceId,
    DuplicateServiceId,
    PartialMultiServiceAcceptance,
}

impl DevHotloadError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooSmall => "too_small",
            Self::BadMagic => "bad_magic",
            Self::BadVersion => "bad_version",
            Self::BadHeaderLen => "bad_header_len",
            Self::UnsupportedArch => "unsupported_arch",
            Self::UnsupportedService => "unsupported_service",
            Self::UnsupportedImageKind => "unsupported_image_kind",
            Self::BadFlags => "bad_flags",
            Self::BadEntryCount => "bad_entry_count",
            Self::CapsuleLenMismatch => "capsule_len_mismatch",
            Self::CapsuleLenTooLarge => "capsule_len_too_large",
            Self::InvalidEntryRange => "invalid_entry_range",
            Self::InvalidElfRange => "invalid_elf_range",
            Self::EmptyElf => "empty_elf",
            Self::BadElfMagic => "bad_elf_magic",
            Self::BadSha256 => "bad_sha256",
            Self::BadManifestSha256 => "bad_manifest_sha256",
            Self::NonZeroReserved => "non_zero_reserved",
            Self::InvalidManifestRange => "invalid_manifest_range",
            Self::InvalidPayloadSequence => "invalid_payload_sequence",
            Self::UnknownServiceId => "unknown_service_id",
            Self::DuplicateServiceId => "duplicate_service_id",
            Self::PartialMultiServiceAcceptance => "partial_multi_service_acceptance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevHotloadParsedCapsule<'a> {
    pub header: DevHotloadHeaderV1,
    pub entry: DevHotloadEntryV1,
    pub elf: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevHotloadParsedCapsuleV2<'a> {
    pub header: DevHotloadHeaderV2,
    pub entry_count: u16,
    pub manifest: &'a [u8],
}

#[inline]
fn read_u16(buf: &[u8], offset: usize) -> Result<u16, DevHotloadError> {
    let bytes = buf
        .get(offset..offset + 2)
        .ok_or(DevHotloadError::TooSmall)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

#[inline]
fn read_u32(buf: &[u8], offset: usize) -> Result<u32, DevHotloadError> {
    let bytes = buf
        .get(offset..offset + 4)
        .ok_or(DevHotloadError::TooSmall)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[inline]
fn read_u64(buf: &[u8], offset: usize) -> Result<u64, DevHotloadError> {
    let bytes = buf
        .get(offset..offset + 8)
        .ok_or(DevHotloadError::TooSmall)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

#[inline]
fn write_u16(out: &mut [u8], offset: usize, value: u16) -> Result<(), DevHotloadError> {
    let dst = out
        .get_mut(offset..offset + 2)
        .ok_or(DevHotloadError::TooSmall)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

#[inline]
fn write_u32(out: &mut [u8], offset: usize, value: u32) -> Result<(), DevHotloadError> {
    let dst = out
        .get_mut(offset..offset + 4)
        .ok_or(DevHotloadError::TooSmall)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

#[inline]
fn write_u64(out: &mut [u8], offset: usize, value: u64) -> Result<(), DevHotloadError> {
    let dst = out
        .get_mut(offset..offset + 8)
        .ok_or(DevHotloadError::TooSmall)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

pub fn dev_hotload_magic_from_prefix(buf: &[u8]) -> Result<u32, DevHotloadError> {
    read_u32(buf, 0)
}

pub fn parse_dev_hotload_header(buf: &[u8]) -> Result<DevHotloadHeaderV1, DevHotloadError> {
    if buf.len() < DEV_HOTLOAD_HEADER_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    let mut reserved = [0u64; 3];
    for (idx, slot) in reserved.iter_mut().enumerate() {
        *slot = read_u64(buf, 40 + idx * 8)?;
    }
    Ok(DevHotloadHeaderV1 {
        magic: read_u32(buf, 0)?,
        version: read_u16(buf, 4)?,
        header_len: read_u16(buf, 6)?,
        flags: read_u32(buf, 8)?,
        arch: read_u16(buf, 12)?,
        entry_count: read_u16(buf, 14)?,
        capsule_len: read_u64(buf, 16)?,
        entries_offset: read_u64(buf, 24)?,
        entries_len: read_u64(buf, 32)?,
        reserved,
    })
}

pub fn parse_dev_hotload_header_v2(buf: &[u8]) -> Result<DevHotloadHeaderV2, DevHotloadError> {
    if buf.len() < DEV_HOTLOAD_HEADER_V2_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    let mut manifest_sha256 = [0u8; 32];
    manifest_sha256.copy_from_slice(&buf[56..88]);
    let mut reserved = [0u64; 2];
    for (idx, slot) in reserved.iter_mut().enumerate() {
        *slot = read_u64(buf, 88 + idx * 8)?;
    }
    Ok(DevHotloadHeaderV2 {
        magic: read_u32(buf, 0)?,
        version: read_u16(buf, 4)?,
        header_len: read_u16(buf, 6)?,
        flags: read_u32(buf, 8)?,
        arch: read_u16(buf, 12)?,
        entry_count: read_u16(buf, 14)?,
        capsule_len: read_u64(buf, 16)?,
        entries_offset: read_u64(buf, 24)?,
        entries_len: read_u64(buf, 32)?,
        manifest_offset: read_u64(buf, 40)?,
        manifest_len: read_u64(buf, 48)?,
        manifest_sha256,
        reserved,
    })
}

pub fn parse_dev_hotload_entry(buf: &[u8]) -> Result<DevHotloadEntryV1, DevHotloadError> {
    if buf.len() < DEV_HOTLOAD_ENTRY_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    let mut sha = [0u8; 32];
    sha.copy_from_slice(&buf[24..56]);
    Ok(DevHotloadEntryV1 {
        service: read_u16(buf, 0)?,
        image_kind: read_u16(buf, 2)?,
        flags: read_u32(buf, 4)?,
        offset: read_u64(buf, 8)?,
        bytes: read_u64(buf, 16)?,
        sha256: sha,
        reserved: read_u64(buf, 56)?,
    })
}

pub fn parse_dev_hotload_entry_v2(buf: &[u8]) -> Result<DevHotloadEntryV2, DevHotloadError> {
    if buf.len() < DEV_HOTLOAD_ENTRY_V2_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    let mut service_id = [0u8; 32];
    service_id.copy_from_slice(&buf[0..32]);
    let mut elf_sha256 = [0u8; 32];
    elf_sha256.copy_from_slice(&buf[56..88]);
    let mut reserved = [0u64; 2];
    for (idx, slot) in reserved.iter_mut().enumerate() {
        *slot = read_u64(buf, 88 + idx * 8)?;
    }
    Ok(DevHotloadEntryV2 {
        service_id,
        image_kind: read_u16(buf, 32)?,
        reserved0: read_u16(buf, 34)?,
        flags: read_u32(buf, 36)?,
        offset: read_u64(buf, 40)?,
        bytes: read_u64(buf, 48)?,
        elf_sha256,
        reserved,
    })
}

pub fn write_dev_hotload_header(
    header: &DevHotloadHeaderV1,
    out: &mut [u8],
) -> Result<(), DevHotloadError> {
    if out.len() < DEV_HOTLOAD_HEADER_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    out[..DEV_HOTLOAD_HEADER_LEN as usize].fill(0);
    write_u32(out, 0, header.magic)?;
    write_u16(out, 4, header.version)?;
    write_u16(out, 6, header.header_len)?;
    write_u32(out, 8, header.flags)?;
    write_u16(out, 12, header.arch)?;
    write_u16(out, 14, header.entry_count)?;
    write_u64(out, 16, header.capsule_len)?;
    write_u64(out, 24, header.entries_offset)?;
    write_u64(out, 32, header.entries_len)?;
    for (idx, value) in header.reserved.iter().copied().enumerate() {
        write_u64(out, 40 + idx * 8, value)?;
    }
    Ok(())
}

pub fn write_dev_hotload_header_v2(
    header: &DevHotloadHeaderV2,
    out: &mut [u8],
) -> Result<(), DevHotloadError> {
    if out.len() < DEV_HOTLOAD_HEADER_V2_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    out[..DEV_HOTLOAD_HEADER_V2_LEN as usize].fill(0);
    write_u32(out, 0, header.magic)?;
    write_u16(out, 4, header.version)?;
    write_u16(out, 6, header.header_len)?;
    write_u32(out, 8, header.flags)?;
    write_u16(out, 12, header.arch)?;
    write_u16(out, 14, header.entry_count)?;
    write_u64(out, 16, header.capsule_len)?;
    write_u64(out, 24, header.entries_offset)?;
    write_u64(out, 32, header.entries_len)?;
    write_u64(out, 40, header.manifest_offset)?;
    write_u64(out, 48, header.manifest_len)?;
    out[56..88].copy_from_slice(&header.manifest_sha256);
    for (idx, value) in header.reserved.iter().copied().enumerate() {
        write_u64(out, 88 + idx * 8, value)?;
    }
    Ok(())
}

pub fn write_dev_hotload_entry(
    entry: &DevHotloadEntryV1,
    out: &mut [u8],
) -> Result<(), DevHotloadError> {
    if out.len() < DEV_HOTLOAD_ENTRY_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    out[..DEV_HOTLOAD_ENTRY_LEN as usize].fill(0);
    write_u16(out, 0, entry.service)?;
    write_u16(out, 2, entry.image_kind)?;
    write_u32(out, 4, entry.flags)?;
    write_u64(out, 8, entry.offset)?;
    write_u64(out, 16, entry.bytes)?;
    out[24..56].copy_from_slice(&entry.sha256);
    write_u64(out, 56, entry.reserved)?;
    Ok(())
}

pub fn write_dev_hotload_entry_v2(
    entry: &DevHotloadEntryV2,
    out: &mut [u8],
) -> Result<(), DevHotloadError> {
    if out.len() < DEV_HOTLOAD_ENTRY_V2_LEN as usize {
        return Err(DevHotloadError::TooSmall);
    }
    out[..DEV_HOTLOAD_ENTRY_V2_LEN as usize].fill(0);
    out[0..32].copy_from_slice(&entry.service_id);
    write_u16(out, 32, entry.image_kind)?;
    write_u16(out, 34, entry.reserved0)?;
    write_u32(out, 36, entry.flags)?;
    write_u64(out, 40, entry.offset)?;
    write_u64(out, 48, entry.bytes)?;
    out[56..88].copy_from_slice(&entry.elf_sha256);
    for (idx, value) in entry.reserved.iter().copied().enumerate() {
        write_u64(out, 88 + idx * 8, value)?;
    }
    Ok(())
}

pub fn parse_dev_hotload_capsule<'a>(
    buf: &'a [u8],
    expected_arch: u16,
    expected_service: u16,
    expected_elf_sha256: Option<&[u8; 32]>,
) -> Result<DevHotloadParsedCapsule<'a>, DevHotloadError> {
    let header = parse_dev_hotload_header(buf)?;
    if header.magic != DEV_HOTLOAD_MAGIC {
        return Err(DevHotloadError::BadMagic);
    }
    if header.version != DEV_HOTLOAD_VERSION_V1 {
        return Err(DevHotloadError::BadVersion);
    }
    if header.header_len != DEV_HOTLOAD_HEADER_LEN {
        return Err(DevHotloadError::BadHeaderLen);
    }
    if header.arch != expected_arch {
        return Err(DevHotloadError::UnsupportedArch);
    }
    if header.flags & !DEV_HOTLOAD_FLAG_STRICT != 0 || header.flags & DEV_HOTLOAD_FLAG_STRICT == 0 {
        return Err(DevHotloadError::BadFlags);
    }
    if header.entry_count == 0 {
        return Err(DevHotloadError::BadEntryCount);
    }
    if header.reserved.iter().any(|value| *value != 0) {
        return Err(DevHotloadError::NonZeroReserved);
    }
    if header.capsule_len > DEV_HOTLOAD_AARCH64_MAX_BYTES {
        return Err(DevHotloadError::CapsuleLenTooLarge);
    }
    if header.capsule_len as usize != buf.len() {
        return Err(DevHotloadError::CapsuleLenMismatch);
    }

    let entries_start = header.entries_offset as usize;
    let entries_len = header.entries_len as usize;
    let Some(entries_end) = entries_start.checked_add(entries_len) else {
        return Err(DevHotloadError::InvalidEntryRange);
    };
    let expected_entries_len = DEV_HOTLOAD_ENTRY_LEN as usize * header.entry_count as usize;
    if header.entries_offset < header.header_len as u64
        || entries_len != expected_entries_len
        || entries_end > buf.len()
    {
        return Err(DevHotloadError::InvalidEntryRange);
    }
    let mut selected = None;
    for index in 0..header.entry_count as usize {
        let entry_start = entries_start + index * DEV_HOTLOAD_ENTRY_LEN as usize;
        let entry_end = entry_start + DEV_HOTLOAD_ENTRY_LEN as usize;
        let entry = parse_dev_hotload_entry(&buf[entry_start..entry_end])?;
        if entry.image_kind != DEV_HOTLOAD_IMAGE_KIND_ELF {
            return Err(DevHotloadError::UnsupportedImageKind);
        }
        if entry.flags != 0 || entry.reserved != 0 {
            return Err(DevHotloadError::NonZeroReserved);
        }
        if entry.bytes == 0 {
            return Err(DevHotloadError::EmptyElf);
        }
        let elf_start = entry.offset as usize;
        let elf_len = entry.bytes as usize;
        let Some(elf_end) = elf_start.checked_add(elf_len) else {
            return Err(DevHotloadError::InvalidElfRange);
        };
        if entry.offset < entries_end as u64 || elf_end > buf.len() {
            return Err(DevHotloadError::InvalidElfRange);
        }
        let elf = &buf[elf_start..elf_end];
        if elf.get(0..4) != Some(b"\x7fELF") {
            return Err(DevHotloadError::BadElfMagic);
        }
        if entry.service == expected_service {
            if selected.is_some() {
                return Err(DevHotloadError::BadEntryCount);
            }
            if let Some(expected) = expected_elf_sha256 {
                if &entry.sha256 != expected {
                    return Err(DevHotloadError::BadSha256);
                }
            }
            selected = Some((entry, elf));
        }
    }
    let Some((entry, elf)) = selected else {
        return Err(DevHotloadError::UnsupportedService);
    };
    Ok(DevHotloadParsedCapsule { header, entry, elf })
}

pub fn parse_dev_hotload_capsule_v2<'a>(
    buf: &'a [u8],
    expected_arch: u16,
    expected_service_ids: &[[u8; 32]],
    expected_manifest_sha256: Option<&[u8; 32]>,
) -> Result<DevHotloadParsedCapsuleV2<'a>, DevHotloadError> {
    let header = parse_dev_hotload_header_v2(buf)?;
    if header.magic != DEV_HOTLOAD_MAGIC {
        return Err(DevHotloadError::BadMagic);
    }
    if header.version != DEV_HOTLOAD_VERSION_V2 {
        return Err(DevHotloadError::BadVersion);
    }
    if header.header_len != DEV_HOTLOAD_HEADER_V2_LEN {
        return Err(DevHotloadError::BadHeaderLen);
    }
    if header.arch != expected_arch {
        return Err(DevHotloadError::UnsupportedArch);
    }
    if header.flags & !DEV_HOTLOAD_FLAG_STRICT != 0 || header.flags & DEV_HOTLOAD_FLAG_STRICT == 0 {
        return Err(DevHotloadError::BadFlags);
    }
    if header.entry_count == 0 {
        return Err(DevHotloadError::BadEntryCount);
    }
    if header.entry_count as usize != expected_service_ids.len() {
        return Err(DevHotloadError::PartialMultiServiceAcceptance);
    }
    if header.reserved.iter().any(|value| *value != 0) {
        return Err(DevHotloadError::NonZeroReserved);
    }
    if header.capsule_len > DEV_HOTLOAD_AARCH64_MAX_BYTES {
        return Err(DevHotloadError::CapsuleLenTooLarge);
    }
    if header.capsule_len as usize != buf.len() {
        return Err(DevHotloadError::CapsuleLenMismatch);
    }

    let entries_start = header.entries_offset as usize;
    let entries_len = header.entries_len as usize;
    let Some(entries_end) = entries_start.checked_add(entries_len) else {
        return Err(DevHotloadError::InvalidEntryRange);
    };
    let expected_entries_len = DEV_HOTLOAD_ENTRY_V2_LEN as usize * header.entry_count as usize;
    if header.entries_offset != header.header_len as u64
        || entries_len != expected_entries_len
        || entries_end > buf.len()
    {
        return Err(DevHotloadError::InvalidEntryRange);
    }

    let manifest_start = header.manifest_offset as usize;
    let manifest_len = header.manifest_len as usize;
    let Some(manifest_end) = manifest_start.checked_add(manifest_len) else {
        return Err(DevHotloadError::InvalidManifestRange);
    };
    if manifest_len == 0 || manifest_start != entries_end || manifest_end > buf.len() {
        return Err(DevHotloadError::InvalidManifestRange);
    }
    let manifest = &buf[manifest_start..manifest_end];
    let actual_manifest_sha256 = sha256_array(manifest);
    if header.manifest_sha256 != actual_manifest_sha256 {
        return Err(DevHotloadError::BadManifestSha256);
    }
    if let Some(expected) = expected_manifest_sha256 {
        if expected != &header.manifest_sha256 {
            return Err(DevHotloadError::BadManifestSha256);
        }
    }

    let mut next_payload_offset = manifest_end as u64;
    for index in 0..header.entry_count as usize {
        let entry_start = entries_start + index * DEV_HOTLOAD_ENTRY_V2_LEN as usize;
        let entry_end = entry_start + DEV_HOTLOAD_ENTRY_V2_LEN as usize;
        let entry = parse_dev_hotload_entry_v2(&buf[entry_start..entry_end])?;
        if entry.image_kind != DEV_HOTLOAD_IMAGE_KIND_ELF {
            return Err(DevHotloadError::UnsupportedImageKind);
        }
        if entry.flags != 0
            || entry.reserved0 != 0
            || entry.reserved.iter().any(|value| *value != 0)
        {
            return Err(DevHotloadError::NonZeroReserved);
        }
        if entry.bytes == 0 {
            return Err(DevHotloadError::EmptyElf);
        }
        if !service_id_in_expected(&entry.service_id, expected_service_ids) {
            return Err(DevHotloadError::UnknownServiceId);
        }
        for previous_index in 0..index {
            let previous_start = entries_start + previous_index * DEV_HOTLOAD_ENTRY_V2_LEN as usize;
            let previous_end = previous_start + DEV_HOTLOAD_ENTRY_V2_LEN as usize;
            let previous = parse_dev_hotload_entry_v2(&buf[previous_start..previous_end])?;
            if previous.service_id == entry.service_id {
                return Err(DevHotloadError::DuplicateServiceId);
            }
        }
        if entry.offset != next_payload_offset {
            return Err(DevHotloadError::InvalidPayloadSequence);
        }
        let elf_start = entry.offset as usize;
        let elf_len = entry.bytes as usize;
        let Some(elf_end) = elf_start.checked_add(elf_len) else {
            return Err(DevHotloadError::InvalidElfRange);
        };
        if elf_end > buf.len() {
            return Err(DevHotloadError::InvalidElfRange);
        }
        let elf = &buf[elf_start..elf_end];
        if elf.get(0..4) != Some(b"\x7fELF") {
            return Err(DevHotloadError::BadElfMagic);
        }
        if entry.elf_sha256 != sha256_array(elf) {
            return Err(DevHotloadError::BadSha256);
        }
        next_payload_offset = elf_end as u64;
    }
    if next_payload_offset != header.capsule_len {
        return Err(DevHotloadError::InvalidPayloadSequence);
    }

    Ok(DevHotloadParsedCapsuleV2 {
        header,
        entry_count: header.entry_count,
        manifest,
    })
}

#[inline]
fn service_id_in_expected(service_id: &[u8; 32], expected_service_ids: &[[u8; 32]]) -> bool {
    expected_service_ids
        .iter()
        .any(|expected| expected == service_id)
}

#[inline]
fn sha256_array(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{vec, vec::Vec};

    fn sample_capsule(
        service: u16,
        sha: [u8; 32],
    ) -> [u8; DEV_HOTLOAD_HEADER_LEN as usize + DEV_HOTLOAD_ENTRY_LEN as usize + 8] {
        let mut capsule =
            [0u8; DEV_HOTLOAD_HEADER_LEN as usize + DEV_HOTLOAD_ENTRY_LEN as usize + 8];
        let elf_offset = DEV_HOTLOAD_HEADER_LEN as u64 + DEV_HOTLOAD_ENTRY_LEN as u64;
        let header = DevHotloadHeaderV1 {
            magic: DEV_HOTLOAD_MAGIC,
            version: DEV_HOTLOAD_VERSION_V1,
            header_len: DEV_HOTLOAD_HEADER_LEN,
            flags: DEV_HOTLOAD_FLAG_STRICT,
            arch: DEV_HOTLOAD_ARCH_AARCH64,
            entry_count: 1,
            capsule_len: capsule.len() as u64,
            entries_offset: DEV_HOTLOAD_HEADER_LEN as u64,
            entries_len: DEV_HOTLOAD_ENTRY_LEN as u64,
            ..DevHotloadHeaderV1::default()
        };
        let entry = DevHotloadEntryV1 {
            service,
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: elf_offset,
            bytes: 8,
            sha256: sha,
            ..DevHotloadEntryV1::default()
        };
        write_dev_hotload_header(&header, &mut capsule[..DEV_HOTLOAD_HEADER_LEN as usize])
            .expect("write header");
        write_dev_hotload_entry(
            &entry,
            &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize..elf_offset as usize],
        )
        .expect("write entry");
        capsule[elf_offset as usize..].copy_from_slice(b"\x7fELFdemo");
        capsule
    }

    fn sample_multi_capsule() -> Vec<u8> {
        let elf_a = b"\x7fELFdisplay";
        let elf_b = b"\x7fELForchestrator";
        let entry_count = 2usize;
        let entries_len = DEV_HOTLOAD_ENTRY_LEN as usize * entry_count;
        let elf_a_offset = DEV_HOTLOAD_HEADER_LEN as usize + entries_len;
        let elf_b_offset = elf_a_offset + elf_a.len();
        let mut capsule = vec![0u8; elf_b_offset + elf_b.len()];
        let header = DevHotloadHeaderV1 {
            magic: DEV_HOTLOAD_MAGIC,
            version: DEV_HOTLOAD_VERSION_V1,
            header_len: DEV_HOTLOAD_HEADER_LEN,
            flags: DEV_HOTLOAD_FLAG_STRICT,
            arch: DEV_HOTLOAD_ARCH_AARCH64,
            entry_count: entry_count as u16,
            capsule_len: capsule.len() as u64,
            entries_offset: DEV_HOTLOAD_HEADER_LEN as u64,
            entries_len: entries_len as u64,
            ..DevHotloadHeaderV1::default()
        };
        let entry_a = DevHotloadEntryV1 {
            service: DEV_HOTLOAD_SERVICE_DISPLAYOS,
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: elf_a_offset as u64,
            bytes: elf_a.len() as u64,
            sha256: [1u8; 32],
            ..DevHotloadEntryV1::default()
        };
        let entry_b = DevHotloadEntryV1 {
            service: DEV_HOTLOAD_SERVICE_ORCHESTRATOROS,
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: elf_b_offset as u64,
            bytes: elf_b.len() as u64,
            sha256: [2u8; 32],
            ..DevHotloadEntryV1::default()
        };
        write_dev_hotload_header(&header, &mut capsule[..DEV_HOTLOAD_HEADER_LEN as usize])
            .expect("write header");
        write_dev_hotload_entry(
            &entry_a,
            &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize
                ..DEV_HOTLOAD_HEADER_LEN as usize + DEV_HOTLOAD_ENTRY_LEN as usize],
        )
        .expect("write entry a");
        write_dev_hotload_entry(
            &entry_b,
            &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize + DEV_HOTLOAD_ENTRY_LEN as usize
                ..DEV_HOTLOAD_HEADER_LEN as usize + entries_len],
        )
        .expect("write entry b");
        capsule[elf_a_offset..elf_b_offset].copy_from_slice(elf_a);
        capsule[elf_b_offset..].copy_from_slice(elf_b);
        capsule
    }

    fn sample_v2_capsule() -> (Vec<u8>, [[u8; 32]; 2], [u8; 32]) {
        let service_ids = [[11u8; 32], [22u8; 32]];
        let manifest = br#"{"schema":"kagiroi.dev-hotload.manifest.v2","release_proof":false}"#;
        let manifest_sha = sha256_array(manifest);
        let elf_a = b"\x7fELFdisplay-v2";
        let elf_b = b"\x7fELForchestrator-v2";
        let entry_count = 2usize;
        let entries_len = DEV_HOTLOAD_ENTRY_V2_LEN as usize * entry_count;
        let manifest_offset = DEV_HOTLOAD_HEADER_V2_LEN as usize + entries_len;
        let elf_a_offset = manifest_offset + manifest.len();
        let elf_b_offset = elf_a_offset + elf_a.len();
        let mut capsule = vec![0u8; elf_b_offset + elf_b.len()];
        let header = DevHotloadHeaderV2 {
            magic: DEV_HOTLOAD_MAGIC,
            version: DEV_HOTLOAD_VERSION_V2,
            header_len: DEV_HOTLOAD_HEADER_V2_LEN,
            flags: DEV_HOTLOAD_FLAG_STRICT,
            arch: DEV_HOTLOAD_ARCH_AARCH64,
            entry_count: entry_count as u16,
            capsule_len: capsule.len() as u64,
            entries_offset: DEV_HOTLOAD_HEADER_V2_LEN as u64,
            entries_len: entries_len as u64,
            manifest_offset: manifest_offset as u64,
            manifest_len: manifest.len() as u64,
            manifest_sha256: manifest_sha,
            ..DevHotloadHeaderV2::default()
        };
        let entry_a = DevHotloadEntryV2 {
            service_id: service_ids[0],
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: elf_a_offset as u64,
            bytes: elf_a.len() as u64,
            elf_sha256: sha256_array(elf_a),
            ..DevHotloadEntryV2::default()
        };
        let entry_b = DevHotloadEntryV2 {
            service_id: service_ids[1],
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: elf_b_offset as u64,
            bytes: elf_b.len() as u64,
            elf_sha256: sha256_array(elf_b),
            ..DevHotloadEntryV2::default()
        };
        write_dev_hotload_header_v2(&header, &mut capsule[..DEV_HOTLOAD_HEADER_V2_LEN as usize])
            .expect("write v2 header");
        write_dev_hotload_entry_v2(
            &entry_a,
            &mut capsule[DEV_HOTLOAD_HEADER_V2_LEN as usize
                ..DEV_HOTLOAD_HEADER_V2_LEN as usize + DEV_HOTLOAD_ENTRY_V2_LEN as usize],
        )
        .expect("write v2 entry a");
        write_dev_hotload_entry_v2(
            &entry_b,
            &mut capsule[DEV_HOTLOAD_HEADER_V2_LEN as usize + DEV_HOTLOAD_ENTRY_V2_LEN as usize
                ..DEV_HOTLOAD_HEADER_V2_LEN as usize + entries_len],
        )
        .expect("write v2 entry b");
        capsule[manifest_offset..elf_a_offset].copy_from_slice(manifest);
        capsule[elf_a_offset..elf_b_offset].copy_from_slice(elf_a);
        capsule[elf_b_offset..].copy_from_slice(elf_b);
        (capsule, service_ids, manifest_sha)
    }

    #[test]
    fn parses_expected_service_from_multi_service_capsule() {
        let capsule = sample_multi_capsule();

        let parsed = parse_dev_hotload_capsule(
            &capsule,
            DEV_HOTLOAD_ARCH_AARCH64,
            DEV_HOTLOAD_SERVICE_ORCHESTRATOROS,
            Some(&[2u8; 32]),
        )
        .expect("multi-service capsule");

        assert_eq!(parsed.header.entry_count, 2);
        assert_eq!(parsed.entry.service, DEV_HOTLOAD_SERVICE_ORCHESTRATOROS);
        assert_eq!(parsed.elf, b"\x7fELForchestrator");
    }

    #[test]
    fn rejects_bad_magic() {
        let mut capsule = sample_capsule(DEV_HOTLOAD_SERVICE_DISPLAYOS, [1u8; 32]);
        capsule[0] = 0;

        assert_eq!(
            parse_dev_hotload_capsule(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                DEV_HOTLOAD_SERVICE_DISPLAYOS,
                None
            ),
            Err(DevHotloadError::BadMagic)
        );
    }

    #[test]
    fn rejects_missing_strict_flag() {
        let mut capsule = sample_capsule(DEV_HOTLOAD_SERVICE_DISPLAYOS, [1u8; 32]);
        capsule[8] = 0;

        assert_eq!(
            parse_dev_hotload_capsule(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                DEV_HOTLOAD_SERVICE_DISPLAYOS,
                None
            ),
            Err(DevHotloadError::BadFlags)
        );
    }

    #[test]
    fn rejects_sha_mismatch() {
        let capsule = sample_capsule(DEV_HOTLOAD_SERVICE_DISPLAYOS, [1u8; 32]);
        let expected = [2u8; 32];

        assert_eq!(
            parse_dev_hotload_capsule(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                DEV_HOTLOAD_SERVICE_DISPLAYOS,
                Some(&expected)
            ),
            Err(DevHotloadError::BadSha256)
        );
    }

    #[test]
    fn rejects_unexpected_service() {
        let capsule = sample_capsule(DEV_HOTLOAD_SERVICE_ORCHESTRATOROS, [1u8; 32]);

        assert_eq!(
            parse_dev_hotload_capsule(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                DEV_HOTLOAD_SERVICE_DISPLAYOS,
                None
            ),
            Err(DevHotloadError::UnsupportedService)
        );
    }

    #[test]
    fn parses_valid_v2_multi_service_capsule() {
        let (capsule, service_ids, manifest_sha) = sample_v2_capsule();

        let parsed = parse_dev_hotload_capsule_v2(
            &capsule,
            DEV_HOTLOAD_ARCH_AARCH64,
            &service_ids,
            Some(&manifest_sha),
        )
        .expect("valid v2 capsule");

        assert_eq!(parsed.header.version, DEV_HOTLOAD_VERSION_V2);
        assert_eq!(parsed.entry_count, 2);
        assert_eq!(
            parsed.manifest,
            br#"{"schema":"kagiroi.dev-hotload.manifest.v2","release_proof":false}"#
        );
    }

    #[test]
    fn rejects_v2_manifest_digest_mismatch() {
        let (mut capsule, service_ids, manifest_sha) = sample_v2_capsule();
        let manifest_offset = parse_dev_hotload_header_v2(&capsule)
            .expect("header")
            .manifest_offset as usize;
        capsule[manifest_offset] ^= 0x01;

        assert_eq!(
            parse_dev_hotload_capsule_v2(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                &service_ids,
                Some(&manifest_sha)
            ),
            Err(DevHotloadError::BadManifestSha256)
        );
    }

    #[test]
    fn rejects_v2_unknown_service_id() {
        let (capsule, _, manifest_sha) = sample_v2_capsule();
        let expected = [[99u8; 32], [22u8; 32]];

        assert_eq!(
            parse_dev_hotload_capsule_v2(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                &expected,
                Some(&manifest_sha)
            ),
            Err(DevHotloadError::UnknownServiceId)
        );
    }

    #[test]
    fn rejects_v2_payload_sequence_error() {
        let (mut capsule, service_ids, manifest_sha) = sample_v2_capsule();
        let entry_offset = DEV_HOTLOAD_HEADER_V2_LEN as usize;
        let mut entry = parse_dev_hotload_entry_v2(
            &capsule[entry_offset..entry_offset + DEV_HOTLOAD_ENTRY_V2_LEN as usize],
        )
        .expect("entry");
        entry.offset += 1;
        write_dev_hotload_entry_v2(
            &entry,
            &mut capsule[entry_offset..entry_offset + DEV_HOTLOAD_ENTRY_V2_LEN as usize],
        )
        .expect("rewrite entry");

        assert_eq!(
            parse_dev_hotload_capsule_v2(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                &service_ids,
                Some(&manifest_sha)
            ),
            Err(DevHotloadError::InvalidPayloadSequence)
        );
    }

    #[test]
    fn rejects_v2_unsupported_image_kind() {
        let (mut capsule, service_ids, manifest_sha) = sample_v2_capsule();
        let entry_offset = DEV_HOTLOAD_HEADER_V2_LEN as usize;
        let mut entry = parse_dev_hotload_entry_v2(
            &capsule[entry_offset..entry_offset + DEV_HOTLOAD_ENTRY_V2_LEN as usize],
        )
        .expect("entry");
        entry.image_kind = 99;
        write_dev_hotload_entry_v2(
            &entry,
            &mut capsule[entry_offset..entry_offset + DEV_HOTLOAD_ENTRY_V2_LEN as usize],
        )
        .expect("rewrite entry");

        assert_eq!(
            parse_dev_hotload_capsule_v2(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                &service_ids,
                Some(&manifest_sha)
            ),
            Err(DevHotloadError::UnsupportedImageKind)
        );
    }

    #[test]
    fn rejects_v2_partial_multi_service_acceptance() {
        let (capsule, service_ids, manifest_sha) = sample_v2_capsule();

        assert_eq!(
            parse_dev_hotload_capsule_v2(
                &capsule,
                DEV_HOTLOAD_ARCH_AARCH64,
                &service_ids[..1],
                Some(&manifest_sha)
            ),
            Err(DevHotloadError::PartialMultiServiceAcceptance)
        );
    }
}

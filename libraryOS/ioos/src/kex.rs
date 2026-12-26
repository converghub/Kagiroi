extern crate alloc;
pub mod load_receipt;
use abi::spawn::{
    IntegrityPolicy, KEX_CAP_BIND_OPTIONAL, KEX_CAP_BIND_REQUIRED, KEX_CAP_POLICY_STRICT,
    KEX_MAGIC, KEX_SEG_KIND_BSS, KEX_SEG_KIND_CODE, KEX_SEG_KIND_DATA, KEX_SEG_KIND_RODATA,
    KEX_SEG_KIND_TLS, KEX_SEG_PERM_R, KEX_SEG_PERM_W, KEX_SEG_PERM_X, KEX_SIG_LEN_ML_DSA_87,
    KEX_VERSION_V1, KexArch, KexCapManifestEntry, KexHashDescV1, KexHeaderV1, KexSegmentDesc,
};
use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_compat_rt as lc_kex;
use libos_common::cap::Perm;
use libos_common::{Error, Result};
use sha2::Digest;

use crate::proc::ProcCap;

const PAGE_SIZE: usize = 4096;
const CANONICAL_LOW_END: u64 = 0x0000_8000_0000_0000;
const HASH_ALG_SHA256: u16 = 1;
const KEX_SEG_PERM_MASK: u8 = KEX_SEG_PERM_R | KEX_SEG_PERM_W | KEX_SEG_PERM_X;

#[cfg(target_arch = "x86_64")]
const EXPECTED_ARCH: KexArch = KexArch::X86_64;
#[cfg(target_arch = "aarch64")]
const EXPECTED_ARCH: KexArch = KexArch::AARCH64;

// Segment-mapped native KEX images cannot enter a Wasm instance.
fn accepts_segment_arch(arch: KexArch) -> bool {
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        arch == EXPECTED_ARCH
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = arch;
        false
    }
}

pub struct KexView<'a> {
    // A receipt belongs to this one immutable borrow, never to an address,
    // digest, PID or filename. Keep every input to the check private. The
    // verification key is selected at build time and fixed for this binary.
    header: KexHeaderV1,
    verified_v2: AtomicBool,
    bytes: &'a [u8],
    seg_table_off: usize,
    seg_count: usize,
    cap_manifest_off: usize,
    cap_count: usize,
    str_table_off: usize,
    str_table_len: usize,
    hash_desc: Option<KexHashDescV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KexError {
    BadHeader,
    BadArch,
    BadSegment,
    BadRange,
    BadHash,
    BadSignature,
    BadEntry,
    UnsupportedIntegrity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KexSegmentDiagnostic {
    pub index: usize,
    pub detail: &'static str,
    pub segment: KexSegmentDesc,
}

pub struct KexSegmentIter<'a> {
    bytes: &'a [u8],
    off: usize,
    idx: usize,
    count: usize,
}

pub struct KexCapManifestIter<'a> {
    bytes: &'a [u8],
    off: usize,
    idx: usize,
    count: usize,
}

impl<'a> Iterator for KexSegmentIter<'a> {
    type Item = KexSegmentDesc;

    fn next(&mut self) -> Option<Self::Item> {
        if self.idx >= self.count {
            return None;
        }
        let off = self.off + (self.idx * core::mem::size_of::<KexSegmentDesc>());
        self.idx += 1;
        read_unaligned::<KexSegmentDesc>(self.bytes, off).ok()
    }
}

impl<'a> Iterator for KexCapManifestIter<'a> {
    type Item = KexCapManifestEntry;

    fn next(&mut self) -> Option<Self::Item> {
        if self.idx >= self.count {
            return None;
        }
        let off = self.off + (self.idx * core::mem::size_of::<KexCapManifestEntry>());
        self.idx += 1;
        read_unaligned::<KexCapManifestEntry>(self.bytes, off).ok()
    }
}

impl<'a> KexView<'a> {
    pub fn header(&self) -> &KexHeaderV1 {
        &self.header
    }

    // No additional state is published. Concurrent cold callers can
    // independently check the same immutable data; repeating work is safe.
    fn has_verified_signature(&self) -> bool {
        self.header.version == abi::spawn::KEX_VERSION_V2
            && self.verified_v2.load(Ordering::Relaxed)
    }

    /// Return the image digest only after verifying the embedded KEX hash.
    /// Spawn integrity binds this digest, not a hash of the whole signed file.
    pub fn verified_image_digest(&self) -> core::result::Result<[u8; 32], KexError> {
        verify_integrity(self, IntegrityPolicy::REQUIRE_HASH, None)?;
        let desc = self.hash_desc.ok_or(KexError::BadHash)?;
        self.bytes[desc.digest_off as usize..][..32]
            .try_into()
            .map_err(|_| KexError::BadHash)
    }

    pub fn segments(&self) -> KexSegmentIter<'_> {
        KexSegmentIter {
            bytes: self.bytes,
            off: self.seg_table_off,
            idx: 0,
            count: self.seg_count,
        }
    }

    pub fn cap_manifest_entries(&self) -> KexCapManifestIter<'_> {
        KexCapManifestIter {
            bytes: self.bytes,
            off: self.cap_manifest_off,
            idx: 0,
            count: self.cap_count,
        }
    }

    pub fn cap_name(&self, entry: &KexCapManifestEntry) -> core::result::Result<&str, KexError> {
        if self.cap_count == 0 || self.str_table_len == 0 {
            return Err(KexError::BadHeader);
        }
        let name_off = entry.name_off as usize;
        if name_off >= self.str_table_len {
            return Err(KexError::BadRange);
        }
        let start = self
            .str_table_off
            .checked_add(name_off)
            .ok_or(KexError::BadRange)?;
        let end = self
            .str_table_off
            .checked_add(self.str_table_len)
            .ok_or(KexError::BadRange)?;
        if end > self.bytes.len() || start >= end {
            return Err(KexError::BadRange);
        }
        let slice = &self.bytes[start..end];
        let nul_pos = slice
            .iter()
            .position(|b| *b == 0)
            .ok_or(KexError::BadRange)?;
        let name_bytes = &slice[..nul_pos];
        core::str::from_utf8(name_bytes).map_err(|_| KexError::BadHeader)
    }
}

fn read_unaligned<T: Copy>(bytes: &[u8], off: usize) -> core::result::Result<T, KexError> {
    if off
        .checked_add(core::mem::size_of::<T>())
        .is_none_or(|end| end > bytes.len())
    {
        return Err(KexError::BadRange);
    }
    let ptr = unsafe { bytes.as_ptr().add(off) as *const T };
    Ok(unsafe { core::ptr::read_unaligned(ptr) })
}

fn ranges_overlap(a_off: usize, a_len: usize, b_off: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a_off.saturating_add(a_len);
    let b_end = b_off.saturating_add(b_len);
    a_off < b_end && b_off < a_end
}

pub fn parse_kex(bytes: &[u8]) -> core::result::Result<KexView<'_>, KexError> {
    parse_for_arch(bytes, accepts_segment_arch)
}

/// Read-only inspection cannot return a loadable view, confer a capability or
/// choose a signing key. The native parser above still rejects both on Wasm.
#[cfg(any(target_arch = "wasm32", test))]
pub fn inspect_development_kex(bytes: &[u8]) -> core::result::Result<(), KexError> {
    if abi::spawn::kex_external_signing() {
        return Err(KexError::BadSignature);
    }
    let view = parse_for_arch(bytes, |arch| {
        matches!(arch, KexArch::X86_64 | KexArch::AARCH64)
    })?;
    if view.header.version != abi::spawn::KEX_VERSION_V2 {
        return Err(KexError::BadSignature);
    }
    // The development encoder emits the fixed header, with four trailing
    // zero bytes. Never accept an unknown extension as a verified v2 image.
    if view.header.header_len != 104
        || view.header.tls_desc.reserved != 0
        || bytes.get(100..104) != Some(&[0u8; 4][..])
    {
        return Err(KexError::BadHeader);
    }
    verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH_AND_SIG, None)
}

fn parse_for_arch(
    bytes: &[u8],
    accepts_arch: impl FnOnce(KexArch) -> bool,
) -> core::result::Result<KexView<'_>, KexError> {
    if bytes.len() < core::mem::size_of::<KexHeaderV1>() {
        return Err(KexError::BadHeader);
    }
    let header = read_unaligned::<KexHeaderV1>(bytes, 0)?;
    if header.magic != KEX_MAGIC
        || !matches!(header.version, KEX_VERSION_V1 | abi::spawn::KEX_VERSION_V2)
    {
        return Err(KexError::BadHeader);
    }
    if !accepts_arch(header.arch) {
        return Err(KexError::BadArch);
    }
    if header.flags != 0
        || header.reserved0 != 0
        || header.reserved1 != 0
        || header.reserved2 != 0
        || header.reserved3 != 0
    {
        return Err(KexError::BadHeader);
    }
    if header.header_len < core::mem::size_of::<KexHeaderV1>() as u32 {
        return Err(KexError::BadHeader);
    }
    if header.header_len as usize > bytes.len() {
        return Err(KexError::BadRange);
    }
    if header.seg_count == 0 {
        return Err(KexError::BadHeader);
    }
    if header.import_table_off != 0 || header.import_count != 0 {
        return Err(KexError::BadHeader);
    }

    let seg_count = header.seg_count as usize;
    let seg_table_off = header.seg_table_off as usize;
    if seg_table_off < header.header_len as usize {
        return Err(KexError::BadHeader);
    }
    let seg_bytes = seg_count
        .checked_mul(core::mem::size_of::<KexSegmentDesc>())
        .ok_or(KexError::BadRange)?;
    let seg_end = seg_table_off
        .checked_add(seg_bytes)
        .ok_or(KexError::BadRange)?;
    if seg_end > bytes.len() {
        return Err(KexError::BadRange);
    }
    if !seg_table_off.is_multiple_of(core::mem::align_of::<KexSegmentDesc>()) {
        return Err(KexError::BadHeader);
    }
    let seg_table_end = seg_end;

    let cap_count = header.cap_count as usize;
    let cap_manifest_off = header.cap_manifest_off as usize;
    let cap_manifest_len = cap_count
        .checked_mul(core::mem::size_of::<KexCapManifestEntry>())
        .ok_or(KexError::BadRange)?;
    let cap_manifest_end = if cap_count == 0 {
        0usize
    } else {
        cap_manifest_off
            .checked_add(cap_manifest_len)
            .ok_or(KexError::BadRange)?
    };
    if cap_count == 0 {
        if header.cap_manifest_off != 0 {
            return Err(KexError::BadHeader);
        }
    } else {
        if cap_manifest_off < header.header_len as usize {
            return Err(KexError::BadHeader);
        }
        if !cap_manifest_off.is_multiple_of(8) {
            return Err(KexError::BadHeader);
        }
        if cap_manifest_end > bytes.len() {
            return Err(KexError::BadRange);
        }
        if cap_manifest_off < seg_table_end {
            return Err(KexError::BadHeader);
        }
    }

    let str_table_off = header.str_table_off as usize;
    let str_table_len = header.str_table_len as usize;
    let str_table_end = if str_table_len == 0 {
        0usize
    } else {
        str_table_off
            .checked_add(str_table_len)
            .ok_or(KexError::BadRange)?
    };
    if str_table_len == 0 {
        if cap_count != 0 || header.str_table_off != 0 {
            return Err(KexError::BadHeader);
        }
    } else {
        if str_table_off < header.header_len as usize {
            return Err(KexError::BadHeader);
        }
        if str_table_end > bytes.len() {
            return Err(KexError::BadRange);
        }
        if str_table_off < seg_table_end {
            return Err(KexError::BadHeader);
        }
    }

    if cap_count > 0 && str_table_len > 0 {
        if ranges_overlap(
            cap_manifest_off,
            cap_manifest_len,
            str_table_off,
            str_table_len,
        ) {
            return Err(KexError::BadRange);
        }
        if cap_manifest_off >= str_table_off {
            return Err(KexError::BadHeader);
        }
    }

    for i in 0..cap_count {
        let entry_off = cap_manifest_off + (i * core::mem::size_of::<KexCapManifestEntry>());
        let entry = read_unaligned::<KexCapManifestEntry>(bytes, entry_off)?;
        if entry.rights == 0 {
            return Err(KexError::BadHeader);
        }
        if !matches!(entry.bind, KEX_CAP_BIND_REQUIRED | KEX_CAP_BIND_OPTIONAL) {
            return Err(KexError::BadHeader);
        }
        if entry.policy != KEX_CAP_POLICY_STRICT || entry.flags != 0 || entry.reserved != 0 {
            return Err(KexError::BadHeader);
        }
    }

    let hash_desc = if header.hash_desc_off != 0 {
        let off = header.hash_desc_off as usize;
        if off < header.header_len as usize {
            return Err(KexError::BadRange);
        }
        if !off.is_multiple_of(core::mem::align_of::<KexHashDescV1>()) {
            return Err(KexError::BadHeader);
        }
        let desc = read_unaligned::<KexHashDescV1>(bytes, off)?;
        if desc.flags != 0 {
            return Err(KexError::BadHash);
        }
        Some(desc)
    } else {
        None
    };

    let mut last_end = 0u64;
    let mut entry_valid = false;
    let mut max_file_end = seg_table_end as u64;
    if cap_count > 0 {
        max_file_end = max_file_end.max(cap_manifest_end as u64);
    }
    if str_table_len > 0 {
        max_file_end = max_file_end.max(str_table_end as u64);
    }
    for i in 0..seg_count {
        let seg_off = seg_table_off + (i * core::mem::size_of::<KexSegmentDesc>());
        let seg = read_unaligned::<KexSegmentDesc>(bytes, seg_off)?;
        if seg.flags != 0 || seg.reserved != 0 {
            return Err(KexError::BadSegment);
        }
        if seg.perm & !KEX_SEG_PERM_MASK != 0 {
            return Err(KexError::BadSegment);
        }
        if !matches!(
            seg.kind,
            KEX_SEG_KIND_CODE
                | KEX_SEG_KIND_RODATA
                | KEX_SEG_KIND_DATA
                | KEX_SEG_KIND_BSS
                | KEX_SEG_KIND_TLS
        ) {
            return Err(KexError::BadSegment);
        }
        if seg.align_log2 < PAGE_SIZE.trailing_zeros() as u8 || seg.align_log2 >= 64 {
            return Err(KexError::BadSegment);
        }
        if seg.memsz < seg.filesz {
            return Err(KexError::BadSegment);
        }
        if seg.vaddr >= CANONICAL_LOW_END {
            return Err(KexError::BadSegment);
        }
        let seg_end = seg
            .vaddr
            .checked_add(seg.memsz)
            .ok_or(KexError::BadSegment)?;
        if seg_end > CANONICAL_LOW_END {
            return Err(KexError::BadSegment);
        }
        if seg.vaddr < last_end {
            return Err(KexError::BadSegment);
        }
        if seg.fileoff < seg_table_end as u64 {
            return Err(KexError::BadSegment);
        }
        if seg.fileoff > usize::MAX as u64 {
            return Err(KexError::BadRange);
        }
        let file_start = usize::try_from(seg.fileoff).map_err(|_| KexError::BadRange)?;
        let file_len = usize::try_from(seg.filesz).map_err(|_| KexError::BadRange)?;
        let file_end = seg
            .fileoff
            .checked_add(seg.filesz)
            .ok_or(KexError::BadRange)?;
        if file_end > usize::MAX as u64 {
            return Err(KexError::BadRange);
        }
        if file_end as usize > bytes.len() {
            return Err(KexError::BadRange);
        }
        if cap_count > 0 && ranges_overlap(file_start, file_len, cap_manifest_off, cap_manifest_len)
        {
            return Err(KexError::BadRange);
        }
        if str_table_len > 0 && ranges_overlap(file_start, file_len, str_table_off, str_table_len) {
            return Err(KexError::BadRange);
        }
        if (seg.perm & KEX_SEG_PERM_X) != 0
            && header.entry_vaddr >= seg.vaddr
            && header.entry_vaddr < seg_end
        {
            entry_valid = true;
        }
        last_end = seg_end;
        if file_end > max_file_end {
            max_file_end = file_end;
        }
    }
    if !entry_valid {
        return Err(KexError::BadEntry);
    }

    if let Some(desc) = hash_desc {
        let hash_desc_off = header.hash_desc_off as u64;
        if hash_desc_off != max_file_end {
            return Err(KexError::BadRange);
        }
        let digest_off = desc.digest_off as u64;
        let digest_len = desc.digest_len as u64;
        let digest_end = digest_off
            .checked_add(digest_len)
            .ok_or(KexError::BadHash)?;
        if digest_off == 0 || digest_len == 0 {
            return Err(KexError::BadHash);
        }
        if digest_off < max_file_end {
            return Err(KexError::BadHash);
        }
        let min_digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>() as u64;
        if digest_off != min_digest_off {
            return Err(KexError::BadHash);
        }
        if digest_end > bytes.len() as u64 {
            return Err(KexError::BadHash);
        }
        max_file_end = digest_end;
    }

    match (header.sig_off, header.sig_len) {
        // Local ELF projections have no publisher. Never permit a signed v1
        // or reinterpret a v2 capsule with its signature stripped.
        (0, 0) if header.version == KEX_VERSION_V1 => {}
        (0, _) | (_, 0) => return Err(KexError::BadSignature),
        (sig_off_u32, sig_len_u32) => {
            let sig_off = sig_off_u32 as u64;
            let sig_len = sig_len_u32 as u64;
            let sig_end = sig_off.checked_add(sig_len).ok_or(KexError::BadSignature)?;
            if header.version != abi::spawn::KEX_VERSION_V2
                || hash_desc.is_none()
                || sig_len != u64::from(KEX_SIG_LEN_ML_DSA_87)
            {
                return Err(KexError::BadSignature);
            }
            if sig_off != max_file_end || sig_end > bytes.len() as u64 {
                return Err(KexError::BadSignature);
            }
            max_file_end = sig_end;
        }
    }

    if max_file_end != bytes.len() as u64 {
        return Err(KexError::BadRange);
    }

    Ok(KexView {
        header,
        verified_v2: AtomicBool::new(false),
        hash_desc,
        bytes,
        seg_table_off,
        seg_count,
        cap_manifest_off,
        cap_count,
        str_table_off,
        str_table_len,
    })
}

pub fn diagnose_bad_segment(bytes: &[u8]) -> Option<KexSegmentDiagnostic> {
    if bytes.len() < core::mem::size_of::<KexHeaderV1>() {
        return None;
    }
    let header = read_unaligned::<KexHeaderV1>(bytes, 0).ok()?;
    let seg_count = header.seg_count as usize;
    if seg_count == 0 {
        return None;
    }
    let seg_table_off = header.seg_table_off as usize;
    let seg_bytes = seg_count.checked_mul(core::mem::size_of::<KexSegmentDesc>())?;
    let seg_end = seg_table_off.checked_add(seg_bytes)?;
    if seg_end > bytes.len() {
        return None;
    }
    let seg_table_end = seg_end as u64;
    let mut last_end = 0u64;
    for i in 0..seg_count {
        let seg_off = seg_table_off + (i * core::mem::size_of::<KexSegmentDesc>());
        let seg = read_unaligned::<KexSegmentDesc>(bytes, seg_off).ok()?;
        if seg.flags != 0 || seg.reserved != 0 {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "nonzero-flags-or-reserved",
                segment: seg,
            });
        }
        if seg.perm & !KEX_SEG_PERM_MASK != 0 {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "unknown-perm-bits",
                segment: seg,
            });
        }
        if !matches!(
            seg.kind,
            KEX_SEG_KIND_CODE
                | KEX_SEG_KIND_RODATA
                | KEX_SEG_KIND_DATA
                | KEX_SEG_KIND_BSS
                | KEX_SEG_KIND_TLS
        ) {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "unknown-kind",
                segment: seg,
            });
        }
        if seg.align_log2 < PAGE_SIZE.trailing_zeros() as u8 || seg.align_log2 >= 64 {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "bad-align-log2",
                segment: seg,
            });
        }
        if seg.memsz < seg.filesz {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "memsz-smaller-than-filesz",
                segment: seg,
            });
        }
        if seg.vaddr >= CANONICAL_LOW_END {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "vaddr-noncanonical",
                segment: seg,
            });
        }
        let seg_end = match seg.vaddr.checked_add(seg.memsz) {
            Some(end) => end,
            None => {
                return Some(KexSegmentDiagnostic {
                    index: i,
                    detail: "segment-end-overflow",
                    segment: seg,
                });
            }
        };
        if seg_end > CANONICAL_LOW_END {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "segment-end-noncanonical",
                segment: seg,
            });
        }
        if seg.vaddr < last_end {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "segment-overlap-or-unsorted",
                segment: seg,
            });
        }
        if seg.fileoff < seg_table_end {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "fileoff-before-segment-table-end",
                segment: seg,
            });
        }
        if seg.fileoff > usize::MAX as u64 {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "fileoff-overflows-usize",
                segment: seg,
            });
        }
        let file_end = match seg.fileoff.checked_add(seg.filesz) {
            Some(end) => end,
            None => {
                return Some(KexSegmentDiagnostic {
                    index: i,
                    detail: "file-range-overflow",
                    segment: seg,
                });
            }
        };
        if file_end > usize::MAX as u64 {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "file-range-overflows-usize",
                segment: seg,
            });
        }
        if file_end as usize > bytes.len() {
            return Some(KexSegmentDiagnostic {
                index: i,
                detail: "file-range-out-of-bounds",
                segment: seg,
            });
        }
        last_end = seg_end;
    }
    None
}

#[cfg(feature = "require-external-kex-root")]
const _: () = assert!(
    abi::spawn::kex_external_signing(),
    "provision the KEX release public key before building"
);

fn verify_signature(kex: &KexView<'_>) -> core::result::Result<(), KexError> {
    let sig_off = kex.header.sig_off as usize;
    let sig_len = kex.header.sig_len as usize;
    if kex.header.version != abi::spawn::KEX_VERSION_V2
        || sig_off == 0
        || sig_len != KEX_SIG_LEN_ML_DSA_87 as usize
    {
        return Err(KexError::BadSignature);
    }
    let sig_end = sig_off.checked_add(sig_len).ok_or(KexError::BadSignature)?;
    if sig_end != kex.bytes.len() {
        return Err(KexError::BadSignature);
    }
    if kex.has_verified_signature() {
        return Ok(());
    }
    kagiroi_pqc::verify(
        abi::spawn::kex_verification_key(),
        &kex.bytes[..sig_off],
        &kex.bytes[sig_off..sig_end],
    )
    .map_err(|_| KexError::BadSignature)
}

pub fn verify_integrity(
    kex: &KexView<'_>,
    policy: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
) -> core::result::Result<(), KexError> {
    // Policy can require more, never less than the format itself. External
    // deployments must not gain an unsigned fallback via a v1 header.
    let signed =
        abi::spawn::kex_external_signing() || kex.header.version == abi::spawn::KEX_VERSION_V2;
    let require_signature = match policy {
        IntegrityPolicy::ALLOW_UNSIGNED => {
            if !signed {
                return Ok(());
            }
            true
        }
        IntegrityPolicy::REQUIRE_HASH => signed,
        IntegrityPolicy::REQUIRE_HASH_AND_SIG => true,
        _ => return Err(KexError::UnsupportedIntegrity),
    };
    verify_image_hash(kex, expected_hash)?;
    if require_signature {
        verify_signature(kex)?;
        // Only v2 may have a signature. An unsigned projection, a
        // standalone digest or a failed check never reaches this point.
        kex.verified_v2.store(true, Ordering::Relaxed);
    }
    Ok(())
}

// Kept separate for the explicit hash cost benchmark. This alone is not an
// admission check for signed images.
fn verify_image_hash(
    kex: &KexView<'_>,
    expected_hash: Option<&[u8]>,
) -> core::result::Result<(), KexError> {
    let (alg, digest_off, digest_len, digest_bytes) = if let Some(desc) = kex.hash_desc {
        let off = desc.digest_off as usize;
        let len = desc.digest_len as usize;
        let end = off.checked_add(len).ok_or(KexError::BadHash)?;
        (
            desc.alg,
            off,
            len,
            kex.bytes.get(off..end).ok_or(KexError::BadHash)?,
        )
    } else if let Some(hash) = expected_hash {
        (HASH_ALG_SHA256, kex.bytes.len(), hash.len(), hash)
    } else {
        return Err(KexError::BadHash);
    };

    if let Some(expected) = expected_hash {
        if expected.len() != 32 {
            return Err(KexError::BadHash);
        }
        if let Some(desc) = kex.hash_desc {
            let off = desc.digest_off as usize;
            let len = desc.digest_len as usize;
            if len != expected.len() {
                return Err(KexError::BadHash);
            }
            if &kex.bytes[off..off + len] != expected {
                return Err(KexError::BadHash);
            }
        }
    }

    if alg != HASH_ALG_SHA256 || digest_len != 32 {
        return Err(KexError::BadHash);
    }

    let end = digest_off;
    if end == 0 || end > kex.bytes.len() {
        return Err(KexError::BadHash);
    }

    // Bounds, algorithm and the caller's expected digest are still
    // required on every call, including v2 under the default policy.
    if kex.has_verified_signature() {
        return Ok(());
    }
    let mut hasher = sha2::Sha256::new();
    hasher.update(&kex.bytes[..end]);
    let calc = hasher.finalize();
    if calc.as_slice() != digest_bytes {
        return Err(KexError::BadHash);
    }
    Ok(())
}

pub fn load_kex(
    proc: &ProcCap,
    kex: &KexView<'_>,
    stack_top: usize,
    integrity: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
) -> Result<()> {
    load_kex_with_effects(
        kex,
        stack_top,
        integrity,
        expected_hash,
        |page, perm| lc_kex::exo_alloc_and_map(proc.root_authority(), page, perm),
        |dst, src| lc_kex::exo_memcpy(proc.root_authority(), dst, src.as_ptr() as usize, src.len()),
        |entry, stack| crate::proc::set_entry(proc, entry, stack),
        |_| Ok(()),
    )
}

/// Load a KEX whose entry uses Linux syscalls, then enroll the exact image.
/// The caller still owns its uncommitted initial-image cleanup on any error.
pub fn load_linux_kex(
    proc: &ProcCap,
    kex: &KexView<'_>,
    stack_top: usize,
    integrity: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
) -> Result<()> {
    load_linux_kex_with_argv(proc, kex, stack_top, integrity, expected_hash, &[])
}

/// Write Linux argc, argv, an empty environment and AT_NULL at the initial
/// SP of a KEX. The loader reserves 16 KiB above SP in the mapped stack.
fn linux_kex_argv(stack: usize, argv: &[&str]) -> Result<alloc::vec::Vec<u8>> {
    const WORD: usize = 8; // Both supported native KEX architectures are 64-bit.
    const CAPACITY: usize = 16 * 1024;
    let strings = argv
        .len()
        .checked_add(5)
        .and_then(|n| n.checked_mul(WORD))
        .filter(|n| *n <= CAPACITY)
        .ok_or(Error::InvalidArgument)?;
    let size = argv.iter().try_fold(strings, |len, arg| {
        if arg.as_bytes().contains(&0) {
            return Err(Error::InvalidArgument);
        }
        len.checked_add(arg.len())
            .and_then(|n| n.checked_add(1))
            .filter(|n| *n <= CAPACITY)
            .ok_or(Error::InvalidArgument)
    })?;
    stack.checked_add(size).ok_or(Error::InvalidArgument)?;
    let mut image = alloc::vec![0; size];
    image[..WORD].copy_from_slice(&(argv.len() as u64).to_le_bytes());
    let mut offset = strings;
    for (index, arg) in argv.iter().enumerate() {
        let pointer = (index + 1) * WORD;
        image[pointer..pointer + WORD].copy_from_slice(&((stack + offset) as u64).to_le_bytes());
        image[offset..offset + arg.len()].copy_from_slice(arg.as_bytes());
        offset += arg.len() + 1;
    }
    Ok(image)
}

pub fn load_linux_kex_with_argv(
    proc: &ProcCap,
    kex: &KexView<'_>,
    stack_top: usize,
    integrity: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
    argv: &[&str],
) -> Result<()> {
    load_kex_with_effects(
        kex,
        stack_top,
        integrity,
        expected_hash,
        |page, perm| lc_kex::exo_alloc_and_map(proc.root_authority(), page, perm),
        |dst, src| lc_kex::exo_memcpy(proc.root_authority(), dst, src.as_ptr() as usize, src.len()),
        |entry, stack| {
            if !argv.is_empty() {
                let image = linux_kex_argv(stack, argv)?;
                copy_image_bytes(
                    &mut |dst, src| {
                        lc_kex::exo_memcpy(
                            proc.root_authority(),
                            dst,
                            src.as_ptr() as usize,
                            src.len(),
                        )
                    },
                    stack,
                    &image,
                )?;
            }
            crate::proc::set_entry(proc, entry, stack)
        },
        |stack| lc_kex::linux_forward::exo_linux_proc_image_enroll(proc.root_authority(), stack),
    )
}

use crate::INITIAL_IMAGE_COPY_CHUNK_BYTES as IMAGE_COPY_CHUNK_BYTES;
static IMAGE_ZERO_CHUNK: [u8; IMAGE_COPY_CHUNK_BYTES] = [0; IMAGE_COPY_CHUNK_BYTES];

// Keep fault injection at the syscall boundary so tests execute the same
// integrity, segment, copy, zero-fill and entry-publication sequence as callers.
fn load_kex_with_effects(
    kex: &KexView<'_>,
    stack_top: usize,
    integrity: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
    mut allocate: impl FnMut(usize, Perm) -> Result<()>,
    mut copy: impl FnMut(usize, &[u8]) -> Result<usize>,
    mut set_entry: impl FnMut(usize, usize) -> Result<()>,
    mut enroll: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    verify_integrity(kex, integrity, expected_hash).map_err(|_| Error::InvalidArgument)?;

    for seg in kex.segments() {
        if seg.memsz == 0 {
            continue;
        }
        if seg.vaddr > usize::MAX as u64 {
            return Err(Error::InvalidArgument);
        }
        let mut perm = Perm::empty();
        if seg.perm & KEX_SEG_PERM_R != 0 {
            perm |= Perm::R;
        }
        if seg.perm & KEX_SEG_PERM_W != 0 {
            perm |= Perm::W;
        }
        if seg.perm & KEX_SEG_PERM_X != 0 {
            perm |= Perm::X;
        }
        if perm.contains(Perm::X) && !perm.contains(Perm::R) {
            perm |= Perm::R;
        }

        let seg_end = seg
            .vaddr
            .checked_add(seg.memsz)
            .ok_or(Error::InvalidArgument)?;
        let end_page = seg_end
            .checked_add((PAGE_SIZE - 1) as u64)
            .ok_or(Error::InvalidArgument)?;
        if end_page > usize::MAX as u64 {
            return Err(Error::InvalidArgument);
        }
        let start = (seg.vaddr as usize) & !(PAGE_SIZE - 1);
        let end = (end_page as usize) & !(PAGE_SIZE - 1);
        for page in (start..end).step_by(PAGE_SIZE) {
            allocate(page, perm)?;
        }

        if seg.filesz > 0 {
            let src = &kex.bytes[seg.fileoff as usize..(seg.fileoff + seg.filesz) as usize];
            let dst = seg.vaddr as usize;
            let mut copied = 0usize;
            while copied < src.len() {
                let dst_addr = dst + copied;
                let remain = src.len() - copied;
                let chunk = core::cmp::min(remain, IMAGE_COPY_CHUNK_BYTES);
                let src_chunk = &src[copied..copied + chunk];
                copy_image_bytes(&mut copy, dst_addr, src_chunk)?;
                copied += chunk;
            }
        }
        if seg.memsz > seg.filesz {
            zero_image_bytes(
                &mut copy,
                seg.vaddr as usize + seg.filesz as usize,
                (seg.memsz - seg.filesz) as usize,
            )?;
        }
    }
    let stack = stack_top.saturating_sub(0x4000);
    set_entry(kex.header.entry_vaddr as usize, stack)?;
    enroll(stack)
}

fn copy_image_bytes(
    copy: &mut impl FnMut(usize, &[u8]) -> Result<usize>,
    dst: usize,
    src: &[u8],
) -> Result<()> {
    // A failed or partial write cannot be reclassified as a missing mapping:
    // earlier bytes may already have changed. The caller owns target cleanup.
    if copy(dst, src)? != src.len() {
        return Err(Error::IOError);
    }
    Ok(())
}

fn zero_image_bytes(
    copy: &mut impl FnMut(usize, &[u8]) -> Result<usize>,
    start: usize,
    len: usize,
) -> Result<()> {
    if len == 0 {
        return Ok(());
    }
    let mut offset = 0;
    while offset < len {
        let dst_addr = start + offset;
        let chunk = core::cmp::min(len - offset, IMAGE_ZERO_CHUNK.len());
        copy_image_bytes(copy, dst_addr, &IMAGE_ZERO_CHUNK[..chunk])?;
        offset += chunk;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // Exercise the actual ABI default as well as both stricter requests.
    // Keep the wire value pinned so a new default cannot silently drop a case.
    fn signed_image_policies() -> [IntegrityPolicy; 3] {
        let default = IntegrityPolicy::default();
        assert_eq!(default.0, 0);
        [
            default,
            IntegrityPolicy::REQUIRE_HASH,
            IntegrityPolicy::REQUIRE_HASH_AND_SIG,
        ]
    }

    #[test]
    fn linux_kex_stack_preserves_utf8_argv_and_terminators() {
        let sp = 0x4000;
        let image = super::linux_kex_argv(sp, &["hello_world", "みのり", ""]).unwrap();
        let word =
            |at: usize| u64::from_le_bytes(image[at * 8..at * 8 + 8].try_into().unwrap()) as usize;
        assert_eq!(word(0), 3);
        for (i, arg) in ["hello_world", "みのり", ""].iter().enumerate() {
            let offset = word(i + 1) - sp;
            assert_eq!(&image[offset..offset + arg.len()], arg.as_bytes());
            assert_eq!(image[offset + arg.len()], 0);
        }
        assert_eq!((word(4), word(5), word(6), word(7)), (0, 0, 0, 0));
        assert!(super::linux_kex_argv(sp, &["a\0b"]).is_err());
        assert!(super::linux_kex_argv(sp, &[&"z".repeat(16 * 1024)]).is_err());
        assert!(super::linux_kex_argv(usize::MAX, &["hello_world"]).is_err());
    }

    use super::*;
    use abi::spawn::{
        KEX_CAP_BIND_REQUIRED, KEX_CAP_POLICY_STRICT, KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87,
        KEX_SEG_KIND_CODE,
    };
    use kagiroi_pqc::{Signer, SigningKey};
    use std::vec;
    use std::vec::Vec;

    const DEV_KEX_SIGNING_SEED: [u8; 32] = [
        100, 244, 130, 164, 99, 232, 22, 32, 215, 167, 80, 144, 160, 132, 73, 22, 15, 153, 43, 35,
        218, 208, 228, 149, 24, 183, 23, 47, 93, 131, 215, 75,
    ];

    fn align_up(value: usize, align: usize) -> usize {
        if align == 0 {
            return value;
        }
        (value + align - 1) & !(align - 1)
    }

    fn write_unaligned<T: Copy>(buf: &mut [u8], off: usize, value: T) {
        let ptr = unsafe { buf.as_mut_ptr().add(off) as *mut T };
        unsafe {
            core::ptr::write_unaligned(ptr, value);
        }
    }

    fn build_kex_bytes(hash_desc_off: usize, digest_off: u32, entry_vaddr: u64) -> Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let payload_len = 16usize;
        let desc_size = core::mem::size_of::<KexHashDescV1>();
        let digest_len = 32usize;

        let mut total_len = payload_off + payload_len;
        let min_len = hash_desc_off + desc_size + digest_len;
        if total_len < min_len {
            total_len = min_len;
        }
        let mut buf = vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let desc = KexHashDescV1 {
            alg: HASH_ALG_SHA256,
            flags: 0,
            digest_off,
            digest_len: digest_len as u32,
        };
        write_unaligned(&mut buf, hash_desc_off, desc);

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: EXPECTED_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: 0,
            cap_count: 0,
            reserved3: 0,
            str_table_off: 0,
            str_table_len: 0,
            hash_desc_off: hash_desc_off as u32,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);

        buf
    }

    fn build_kex_with_manifest(name: &str, include_str_table: bool) -> Vec<u8> {
        build_kex_payload_with_manifest(name, include_str_table, 16)
    }

    fn build_kex_payload_with_manifest(
        name: &str,
        include_str_table: bool,
        payload_len: usize,
    ) -> Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let cap_manifest_off = align_up(payload_off + payload_len, 8);
        let cap_manifest_len = core::mem::size_of::<KexCapManifestEntry>();
        let str_table_off = if include_str_table {
            align_up(cap_manifest_off + cap_manifest_len, 8)
        } else {
            0
        };
        let mut str_table = Vec::new();
        if include_str_table {
            str_table.extend_from_slice(name.as_bytes());
            str_table.push(0);
        }
        let str_table_len = if include_str_table {
            str_table.len()
        } else {
            0
        };
        let total_len = if include_str_table {
            str_table_off + str_table_len
        } else {
            cap_manifest_off + cap_manifest_len
        };
        let mut buf = vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: align_up(payload_len, PAGE_SIZE) as u64,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let entry = KexCapManifestEntry {
            name_off: 0,
            type_tag: 0,
            rights: 0x1,
            bind: 0,
            policy: 0,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, cap_manifest_off, entry);

        if include_str_table {
            buf[str_table_off..str_table_off + str_table_len].copy_from_slice(&str_table);
        }

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: EXPECTED_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: cap_manifest_off as u32,
            cap_count: 1,
            reserved3: 0,
            str_table_off: if include_str_table {
                str_table_off as u32
            } else {
                0
            },
            str_table_len: str_table_len as u32,
            hash_desc_off: 0,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);
        buf
    }

    fn build_hashed_kex_with_manifest(name: &str) -> Vec<u8> {
        hash_kex_fixture(build_kex_with_manifest(name, true))
    }

    fn hash_kex_fixture(mut buf: Vec<u8>) -> Vec<u8> {
        let hash_desc_off = align_up(buf.len(), 8);
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let total_len = digest_off + 32;
        if buf.len() < hash_desc_off {
            buf.resize(hash_desc_off, 0);
        }
        buf.resize(total_len, 0);

        let desc = KexHashDescV1 {
            alg: HASH_ALG_SHA256,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, desc);

        let mut header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        header.hash_desc_off = hash_desc_off as u32;
        // Alignment padding belongs to the string table. An unaccounted gap
        // before the hash descriptor is correctly rejected by parse_kex.
        header.str_table_len = (hash_desc_off - header.str_table_off as usize) as u32;
        write_unaligned(&mut buf, 0, header);

        let digest = sha2::Sha256::digest(&buf[..digest_off]);
        buf[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());
        let view = parse_kex(&buf).expect("positive baseline before any hash-only mutation");
        verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH, None).expect("baseline digest");
        buf
    }

    #[derive(Debug, PartialEq, Eq)]
    enum LoadEffect {
        Allocate(usize, u32),
        Copy(usize, usize),
        SetEntry(usize, usize),
        Enroll(usize),
    }

    #[derive(Default)]
    struct LoadFaults {
        allocation: Option<Error>,
        copy: Option<(usize, Result<usize>)>,
        entry: Option<Error>,
        enrollment: Option<Result<()>>,
    }

    fn exercise_loader(bytes: &[u8], faults: LoadFaults) -> (Result<()>, Vec<LoadEffect>, Vec<u8>) {
        use core::cell::RefCell;
        let kex = parse_kex(bytes).expect("valid KEX fixture");
        let effects = RefCell::new(Vec::new());
        let memory_len = kex
            .segments()
            .map(|seg| (seg.vaddr + seg.memsz) as usize)
            .max()
            .unwrap_or(0x1000)
            .saturating_sub(0x1000)
            + PAGE_SIZE;
        let memory = RefCell::new(vec![0xcc; memory_len.max(3 * PAGE_SIZE)]);
        let mut copy_count = 0;
        let result = load_kex_with_effects(
            &kex,
            0x20000,
            IntegrityPolicy::REQUIRE_HASH,
            None,
            |page, perm| {
                effects
                    .borrow_mut()
                    .push(LoadEffect::Allocate(page, perm.bits()));
                faults.allocation.map_or(Ok(()), Err)
            },
            |dst, src| {
                effects.borrow_mut().push(LoadEffect::Copy(dst, src.len()));
                let outcome = match faults.copy {
                    Some((call, result)) if call == copy_count => result,
                    _ => Ok(src.len()),
                };
                copy_count += 1;
                // A short successful transfer really writes that prefix. An
                // overreported count cannot justify publishing the entry.
                let written = outcome.unwrap_or(0).min(src.len());
                memory.borrow_mut()[dst - 0x1000..dst - 0x1000 + written]
                    .copy_from_slice(&src[..written]);
                outcome
            },
            |entry, stack| {
                effects
                    .borrow_mut()
                    .push(LoadEffect::SetEntry(entry, stack));
                faults.entry.map_or(Ok(()), Err)
            },
            |stack| match faults.enrollment {
                Some(result) => {
                    effects.borrow_mut().push(LoadEffect::Enroll(stack));
                    result
                }
                None => Ok(()),
            },
        );
        (result, effects.into_inner(), memory.into_inner())
    }

    #[test]
    fn linux_kex_enrollment_follows_exact_image_and_entry_and_preserves_failure() {
        let bytes = build_hashed_kex_with_manifest("linux-image");
        for outcome in [Ok(()), Err(Error::PermissionDenied), Err(Error::WouldBlock)] {
            let (result, effects, _) = exercise_loader(
                &bytes,
                LoadFaults {
                    enrollment: Some(outcome),
                    ..LoadFaults::default()
                },
            );
            assert_eq!(result, outcome);
            assert_eq!(
                &effects[effects.len() - 2..],
                &[
                    LoadEffect::SetEntry(0x1000, 0x1c000),
                    LoadEffect::Enroll(0x1c000),
                ]
            );
        }
        for faults in [
            LoadFaults {
                allocation: Some(Error::PermissionDenied),
                ..LoadFaults::default()
            },
            LoadFaults {
                entry: Some(Error::WouldBlock),
                ..LoadFaults::default()
            },
        ] {
            let (result, effects, _) = exercise_loader(
                &bytes,
                LoadFaults {
                    enrollment: Some(Ok(())),
                    ..faults
                },
            );
            assert!(result.is_err());
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, LoadEffect::Enroll(_)))
            );
        }
        let mut damaged = bytes.clone();
        let payload = parse_kex(&damaged)
            .unwrap()
            .segments()
            .next()
            .unwrap()
            .fileoff as usize;
        damaged[payload] ^= 1;
        let (result, effects, _) = exercise_loader(
            &damaged,
            LoadFaults {
                enrollment: Some(Ok(())),
                ..LoadFaults::default()
            },
        );
        assert_eq!(result, Err(Error::InvalidArgument));
        assert!(effects.is_empty());
        let verified = parse_kex(&bytes).unwrap().verified_image_digest().unwrap();
        assert!(
            verify_integrity(
                &parse_kex(&bytes).unwrap(),
                IntegrityPolicy::REQUIRE_HASH,
                Some(&verified)
            )
            .is_ok()
        );
        assert_eq!(
            parse_kex(&damaged).unwrap().verified_image_digest(),
            Err(KexError::BadHash)
        );
    }

    #[test]
    fn load_effects_publish_entry_only_after_exact_payload_and_bss() {
        let bytes = build_hashed_kex_with_manifest("image");
        let (result, effects, memory) = exercise_loader(&bytes, LoadFaults::default());
        assert_eq!(result, Ok(()));
        assert_eq!(
            effects,
            vec![
                LoadEffect::Allocate(0x1000, (Perm::R | Perm::X).bits()),
                LoadEffect::Copy(0x1000, 16),
                LoadEffect::Copy(0x1010, 4080),
                LoadEffect::SetEntry(0x1000, 0x1c000),
            ]
        );
        assert_eq!(&memory[..16], &[0xaa; 16]);
        assert!(memory[16..4096].iter().all(|byte| *byte == 0));
        assert!(memory[4096..].iter().all(|byte| *byte == 0xcc));
    }

    #[test]
    fn load_effects_reject_short_and_overreported_payload_without_entry() {
        let bytes = build_hashed_kex_with_manifest("image");
        for reported in [0, 15, 17] {
            let (result, effects, memory) = exercise_loader(
                &bytes,
                LoadFaults {
                    copy: Some((0, Ok(reported))),
                    ..LoadFaults::default()
                },
            );
            assert_eq!(result, Err(Error::IOError), "reported={reported}");
            assert_eq!(
                effects,
                vec![
                    LoadEffect::Allocate(0x1000, (Perm::R | Perm::X).bits()),
                    LoadEffect::Copy(0x1000, 16),
                ]
            );
            let written = reported.min(16);
            assert!(memory[..written].iter().all(|byte| *byte == 0xaa));
            assert!(memory[written..].iter().all(|byte| *byte == 0xcc));
        }
    }

    #[test]
    fn load_effects_preserve_permission_failure_without_remap_or_retry() {
        let bytes = build_hashed_kex_with_manifest("image");
        for call in [0, 1] {
            let (result, effects, memory) = exercise_loader(
                &bytes,
                LoadFaults {
                    copy: Some((call, Err(Error::PermissionDenied))),
                    ..LoadFaults::default()
                },
            );
            assert_eq!(result, Err(Error::PermissionDenied));
            let mut expected = vec![
                LoadEffect::Allocate(0x1000, (Perm::R | Perm::X).bits()),
                LoadEffect::Copy(0x1000, 16),
            ];
            if call == 1 {
                expected.push(LoadEffect::Copy(0x1010, 4080));
                assert_eq!(&memory[..16], &[0xaa; 16]);
            } else {
                assert_eq!(&memory[..16], &[0xcc; 16]);
            }
            assert_eq!(effects, expected);
            assert!(memory[16..].iter().all(|byte| *byte == 0xcc));
        }
    }

    #[test]
    fn load_effects_reject_partial_bss_and_preserve_prior_payload() {
        let bytes = build_hashed_kex_with_manifest("image");
        let (result, effects, memory) = exercise_loader(
            &bytes,
            LoadFaults {
                copy: Some((1, Ok(4079))),
                ..LoadFaults::default()
            },
        );
        assert_eq!(result, Err(Error::IOError));
        assert_eq!(
            effects,
            vec![
                LoadEffect::Allocate(0x1000, (Perm::R | Perm::X).bits()),
                LoadEffect::Copy(0x1000, 16),
                LoadEffect::Copy(0x1010, 4080),
            ]
        );
        assert_eq!(&memory[..16], &[0xaa; 16]);
        assert!(memory[16..4095].iter().all(|byte| *byte == 0));
        assert_eq!(memory[4095], 0xcc);
    }

    #[test]
    fn load_effects_propagate_allocation_copy_and_entry_errors() {
        let bytes = build_hashed_kex_with_manifest("image");
        let (result, effects, _) = exercise_loader(
            &bytes,
            LoadFaults {
                allocation: Some(Error::WouldBlock),
                ..LoadFaults::default()
            },
        );
        assert_eq!(result, Err(Error::WouldBlock));
        assert_eq!(
            effects,
            vec![LoadEffect::Allocate(0x1000, (Perm::R | Perm::X).bits())]
        );
        for call in [0, 1] {
            let (result, effects, _) = exercise_loader(
                &bytes,
                LoadFaults {
                    copy: Some((call, Err(Error::InvalidArgument))),
                    ..LoadFaults::default()
                },
            );
            assert_eq!(result, Err(Error::InvalidArgument));
            assert_eq!(effects.len(), call + 2);
            assert!(
                effects
                    .iter()
                    .all(|effect| !matches!(effect, LoadEffect::SetEntry(..)))
            );
        }
        let (result, effects, _) = exercise_loader(
            &bytes,
            LoadFaults {
                entry: Some(Error::WouldBlock),
                ..LoadFaults::default()
            },
        );
        assert_eq!(result, Err(Error::WouldBlock));
        assert_eq!(effects.last(), Some(&LoadEffect::SetEntry(0x1000, 0x1c000)));
    }

    #[test]
    fn load_effects_bad_integrity_has_no_effects() {
        let mut bytes = build_hashed_kex_with_manifest("image");
        let payload_off = parse_kex(&bytes)
            .unwrap()
            .segments()
            .next()
            .unwrap()
            .fileoff as usize;
        bytes[payload_off] ^= 1;
        let (result, effects, memory) = exercise_loader(&bytes, LoadFaults::default());
        assert_eq!(result, Err(Error::InvalidArgument));
        assert!(effects.is_empty());
        assert!(memory.iter().all(|byte| *byte == 0xcc));
    }

    fn multi_window_load_fixture() -> Vec<u8> {
        let mut bytes = build_kex_payload_with_manifest("image", true, IMAGE_COPY_CHUNK_BYTES + 16);
        let mut header = read_unaligned::<KexHeaderV1>(&bytes, 0).unwrap();
        header.entry_vaddr = 0x1ff8;
        write_unaligned(&mut bytes, 0, header);
        let mut segment =
            read_unaligned::<KexSegmentDesc>(&bytes, header.seg_table_off as usize).unwrap();
        segment.vaddr = header.entry_vaddr;
        segment.memsz = segment.filesz + IMAGE_COPY_CHUNK_BYTES as u64 + 9;
        write_unaligned(&mut bytes, header.seg_table_off as usize, segment);
        hash_kex_fixture(bytes)
    }

    #[test]
    fn load_effects_bound_multi_page_calls_and_preserve_exact_bytes() {
        let (result, effects, memory) =
            exercise_loader(&multi_window_load_fixture(), LoadFaults::default());
        assert_eq!(result, Ok(()));
        let copies: Vec<_> = effects
            .iter()
            .filter(|effect| matches!(effect, LoadEffect::Copy(..)))
            .collect();
        assert_eq!(
            copies,
            vec![
                &LoadEffect::Copy(0x1ff8, 65536),
                &LoadEffect::Copy(0x11ff8, 16),
                &LoadEffect::Copy(0x12008, 65536),
                &LoadEffect::Copy(0x22008, 9),
            ]
        );
        assert!(memory[..0xff8].iter().all(|byte| *byte == 0xcc));
        assert!(memory[0xff8..0x11008].iter().all(|byte| *byte == 0xaa));
        assert!(memory[0x11008..0x21011].iter().all(|byte| *byte == 0));
        assert!(memory[0x21011..].iter().all(|byte| *byte == 0xcc));
        assert!(matches!(effects.last(), Some(LoadEffect::SetEntry(..))));
    }

    #[test]
    fn load_effects_every_batch_failure_stops_without_entry_or_retry() {
        let bytes = multi_window_load_fixture();
        for (call, len) in [65536, 16, 65536, 9].into_iter().enumerate() {
            for outcome in [
                Err(Error::PermissionDenied),
                Err(Error::WouldBlock),
                Ok(len - 1),
                Ok(len + 1),
            ] {
                let (result, effects, _) = exercise_loader(
                    &bytes,
                    LoadFaults {
                        copy: Some((call, outcome)),
                        ..LoadFaults::default()
                    },
                );
                assert_eq!(result, outcome.map(|_| ()).and(Err(Error::IOError)));
                assert_eq!(
                    effects
                        .iter()
                        .filter(|effect| matches!(effect, LoadEffect::Copy(..)))
                        .count(),
                    call + 1
                );
                assert!(!effects.iter().any(|effect| matches!(
                    effect,
                    LoadEffect::SetEntry(..) | LoadEffect::Enroll(..)
                )));
            }
        }
    }

    fn build_signed_kex() -> Vec<u8> {
        build_signed_for_arch(EXPECTED_ARCH)
    }

    fn build_signed_for_arch(arch: KexArch) -> Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let payload_len = 16usize;
        let hash_desc_off = align_up(payload_off + payload_len, 8);
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let sig_off = digest_off + 32;
        let total_len = sig_off + KEX_SIG_LEN_ML_DSA_87 as usize;
        let mut buf = vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let desc = KexHashDescV1 {
            alg: HASH_ALG_SHA256,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, desc);

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: abi::spawn::KEX_VERSION_V2,
            arch,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: 0,
            cap_count: 0,
            reserved3: 0,
            str_table_off: 0,
            str_table_len: 0,
            hash_desc_off: hash_desc_off as u32,
            sig_off: sig_off as u32,
            sig_len: KEX_SIG_LEN_ML_DSA_87,
        };
        write_unaligned(&mut buf, 0, header);
        buf[100..104].fill(0);

        let digest = sha2::Sha256::digest(&buf[..digest_off]);
        buf[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());

        let signing_key = SigningKey::from_seed((&DEV_KEX_SIGNING_SEED).into());
        let signature = signing_key.sign(&buf[..sig_off]);
        buf[sig_off..sig_off + KEX_SIG_LEN_ML_DSA_87 as usize].copy_from_slice(&signature.encode());
        buf
    }

    #[test]
    fn parse_rejects_digest_off_zero() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let hash_desc_off = align_up(payload_off + 16, 8);
        let buf = build_kex_bytes(hash_desc_off, 0, 0x1000);
        assert!(parse_kex(&buf).is_err());
    }

    #[test]
    fn parse_rejects_hash_desc_before_payload() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let hash_desc_off = align_up(header_len, 8);
        let digest_off = (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32;
        let buf = build_kex_bytes(hash_desc_off, digest_off, 0x1000);
        assert!(parse_kex(&buf).is_err());
    }

    #[test]
    fn parse_rejects_entry_outside_exec_segment() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let hash_desc_off = align_up(payload_off + 16, 8);
        let digest_off = (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32;
        let buf = build_kex_bytes(hash_desc_off, digest_off, 0x3000);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadEntry)));
    }

    #[test]
    fn parse_rejects_manifest_without_str_table() {
        let buf = build_kex_with_manifest("serial", false);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadHeader)));
    }

    #[test]
    fn parse_rejects_every_unsupported_field() {
        let seg_off = align_up(core::mem::size_of::<KexHeaderV1>(), 8);
        let payload_off = align_up(seg_off + core::mem::size_of::<KexSegmentDesc>(), 8);
        let hash_off = align_up(payload_off + 16, 8);
        let digest_off = (hash_off + core::mem::size_of::<KexHashDescV1>()) as u32;
        let good = build_kex_bytes(hash_off, digest_off, 0x1000);
        assert!(parse_kex(&good).is_ok());

        let header: [fn(&mut KexHeaderV1); 2] = [|h| h.reserved2 = 1, |h| h.import_count = 1];
        for change in header {
            let mut buf = good.clone();
            let mut value = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
            change(&mut value);
            write_unaligned(&mut buf, 0, value);
            assert!(matches!(parse_kex(&buf), Err(KexError::BadHeader)));
        }
        let segment: [fn(&mut KexSegmentDesc); 5] = [
            |s| s.perm |= 1 << 7,
            |s| s.flags = 1,
            |s| s.reserved = 1,
            |s| s.align_log2 = 11,
            |s| s.kind = 0xff,
        ];
        for (row, change) in segment.into_iter().enumerate() {
            let mut buf = good.clone();
            let mut value = read_unaligned::<KexSegmentDesc>(&buf, seg_off).expect("segment");
            change(&mut value);
            write_unaligned(&mut buf, seg_off, value);
            assert!(
                matches!(parse_kex(&buf), Err(KexError::BadSegment)),
                "row {row}"
            );
        }
        let mut buf = good.clone();
        let mut hash = read_unaligned::<KexHashDescV1>(&buf, hash_off).expect("hash descriptor");
        hash.flags = 1;
        write_unaligned(&mut buf, hash_off, hash);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadHash)));
    }

    #[test]
    fn parse_accepts_segment_with_misaligned_page_vaddr() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let hash_desc_off = align_up(payload_off + 16, 8);
        let digest_off = (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32;
        let mut buf = build_kex_bytes(hash_desc_off, digest_off, 0x1000);
        let mut header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        header.entry_vaddr = 0x1800;
        write_unaligned(&mut buf, 0, header);
        let mut seg = read_unaligned::<KexSegmentDesc>(&buf, seg_table_off).expect("segment");
        seg.vaddr = 0x1800;
        write_unaligned(&mut buf, seg_table_off, seg);
        let view = parse_kex(&buf).expect("misaligned-page-vaddr should parse");
        let parsed_seg = view.segments().next().expect("segment");
        assert_eq!(parsed_seg.vaddr, 0x1800);
    }

    #[test]
    fn diagnose_bad_segment_ignores_misaligned_page_vaddr() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let hash_desc_off = align_up(payload_off + 16, 8);
        let digest_off = (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32;
        let mut buf = build_kex_bytes(hash_desc_off, digest_off, 0x1000);
        let mut header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        header.entry_vaddr = 0x1800;
        write_unaligned(&mut buf, 0, header);
        let mut seg = read_unaligned::<KexSegmentDesc>(&buf, seg_table_off).expect("segment");
        seg.vaddr = 0x1800;
        write_unaligned(&mut buf, seg_table_off, seg);
        assert_eq!(diagnose_bad_segment(&buf), None);
    }

    #[test]
    fn parse_rejects_manifest_entry_with_invalid_bind() {
        let mut buf = build_kex_with_manifest("serial", true);
        let header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        let mut entry =
            read_unaligned::<KexCapManifestEntry>(&buf, header.cap_manifest_off as usize)
                .expect("manifest entry");
        entry.bind = 2;
        write_unaligned(&mut buf, header.cap_manifest_off as usize, entry);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadHeader)));
    }

    #[test]
    fn parse_rejects_manifest_entry_with_zero_rights() {
        let mut buf = build_kex_with_manifest("serial", true);
        let header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        let mut entry =
            read_unaligned::<KexCapManifestEntry>(&buf, header.cap_manifest_off as usize)
                .expect("manifest entry");
        entry.rights = 0;
        write_unaligned(&mut buf, header.cap_manifest_off as usize, entry);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadHeader)));
    }

    #[test]
    fn parse_accepts_manifest_and_reads_name() {
        let buf = build_kex_with_manifest("serial", true);
        let view = parse_kex(&buf).expect("manifest kex parse");
        let entry = view.cap_manifest_entries().next().expect("manifest entry");
        let name = view.cap_name(&entry).expect("manifest name");
        assert_eq!(name, "serial");
    }

    #[test]
    fn parse_rejects_manifest_after_digest_in_hash_only_kex() {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let payload_len = 16usize;
        let hash_desc_off = align_up(payload_off + payload_len, 8);
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let cap_manifest_off = align_up(digest_off + 32, 8);
        let cap_manifest_len = core::mem::size_of::<KexCapManifestEntry>();
        let str_table = b"serial\0";
        let str_table_off = align_up(cap_manifest_off + cap_manifest_len, 8);
        let total_len = str_table_off + str_table.len();
        let mut buf = vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);
        let entry = KexCapManifestEntry {
            name_off: 0,
            type_tag: 0,
            rights: 0x1,
            bind: KEX_CAP_BIND_REQUIRED,
            policy: KEX_CAP_POLICY_STRICT,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, cap_manifest_off, entry);
        buf[str_table_off..str_table_off + str_table.len()].copy_from_slice(str_table);
        let desc = KexHashDescV1 {
            alg: HASH_ALG_SHA256,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, desc);
        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: EXPECTED_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: cap_manifest_off as u32,
            cap_count: 1,
            reserved3: 0,
            str_table_off: str_table_off as u32,
            str_table_len: str_table.len() as u32,
            hash_desc_off: hash_desc_off as u32,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);
        let digest = sha2::Sha256::digest(&buf[..digest_off]);
        buf[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());

        assert!(matches!(parse_kex(&buf), Err(KexError::BadRange)));
    }

    #[test]
    fn parse_rejects_trailing_garbage_in_hash_only_kex() {
        let mut buf = build_hashed_kex_with_manifest("serial");
        buf.push(0);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadRange)));
    }

    #[test]
    fn parse_rejects_digest_gap_after_hash_desc() {
        let mut buf = build_hashed_kex_with_manifest("serial");
        let header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        let hash_desc_off = header.hash_desc_off as usize;
        let mut desc = read_unaligned::<KexHashDescV1>(&buf, hash_desc_off).expect("hash desc");
        let old_digest_off = desc.digest_off as usize;
        let gap = 8usize;
        for _ in 0..gap {
            buf.insert(old_digest_off, 0);
        }
        desc.digest_off = (old_digest_off + gap) as u32;
        write_unaligned(&mut buf, hash_desc_off, desc);
        assert!(parse_kex(&buf).is_err(), "digest gap must be rejected");
    }

    #[test]
    fn parse_rejects_signature_gap_after_digest() {
        let mut buf = build_signed_kex();
        let mut header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        let old_sig_off = header.sig_off as usize;
        let gap = 8usize;
        for _ in 0..gap {
            buf.insert(old_sig_off, 0);
        }
        header.sig_off = (old_sig_off + gap) as u32;
        write_unaligned(&mut buf, 0, header);
        assert!(parse_kex(&buf).is_err());
    }

    #[test]
    fn parse_rejects_segment_file_range_overlapping_cap_manifest() {
        let mut buf = build_kex_with_manifest("serial", true);
        let header = read_unaligned::<KexHeaderV1>(&buf, 0).expect("header");
        let mut seg =
            read_unaligned::<KexSegmentDesc>(&buf, header.seg_table_off as usize).expect("segment");
        seg.fileoff = header.cap_manifest_off as u64;
        seg.filesz = core::mem::size_of::<KexCapManifestEntry>() as u64;
        write_unaligned(&mut buf, header.seg_table_off as usize, seg);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadRange)));
    }

    #[test]
    fn signed_capsules_reject_legacy_versions_widths_and_stripping() {
        let mut buf = build_signed_kex();
        let mut header = read_unaligned::<KexHeaderV1>(&buf, 0).unwrap();
        let sig = header.sig_off as usize;
        let end = buf.len();
        assert!(parse_kex(&buf[..end - 1]).is_err());
        buf.push(0);
        assert!(parse_kex(&buf).is_err());
        buf.truncate(end);
        header.version = KEX_VERSION_V1;
        write_unaligned(&mut buf, 0, header);
        assert!(matches!(parse_kex(&buf), Err(KexError::BadSignature)));
        for version in [KEX_VERSION_V1, abi::spawn::KEX_VERSION_V2] {
            header.version = version;
            header.sig_len = 64;
            write_unaligned(&mut buf, 0, header);
            assert!(matches!(
                parse_kex(&buf[..sig + 64]),
                Err(KexError::BadSignature)
            ));
        }
        header.sig_off = 0;
        header.sig_len = 0;
        write_unaligned(&mut buf, 0, header);
        assert!(matches!(
            parse_kex(&buf[..sig]),
            Err(KexError::BadSignature)
        ));
    }

    #[test]
    fn read_only_inspection_does_not_widen_loader_authority() {
        for arch in [KexArch::X86_64, KexArch::AARCH64] {
            let mut bytes = build_signed_for_arch(arch);
            assert_eq!(inspect_development_kex(&bytes), Ok(()));
            if arch != EXPECTED_ARCH {
                assert!(matches!(parse_kex(&bytes), Err(KexError::BadArch)));
            }
            let end = bytes.len();
            assert!(inspect_development_kex(&bytes[..end - 1]).is_err());
            bytes[end - 1] ^= 1;
            assert_eq!(inspect_development_kex(&bytes), Err(KexError::BadSignature));
            bytes[end - 1] ^= 1;
            bytes[6..8].copy_from_slice(&99u16.to_le_bytes());
            assert_eq!(inspect_development_kex(&bytes), Err(KexError::BadArch));
            bytes[6..8].copy_from_slice(&arch.0.to_le_bytes());
            bytes[100] = 1;
            assert_eq!(inspect_development_kex(&bytes), Err(KexError::BadHeader));
            bytes[100] = 0;
            bytes[88..92].copy_from_slice(&0xffff_fffcu32.to_le_bytes());
            assert_eq!(inspect_development_kex(&bytes), Err(KexError::BadRange));
        }
        let unsigned = build_hashed_kex_with_manifest("console");
        assert!(parse_kex(&unsigned).is_ok());
        assert_eq!(
            inspect_development_kex(&unsigned),
            Err(KexError::BadSignature)
        );
    }

    #[test]
    fn signed_kex_verifies_with_require_hash_and_sig() {
        let buf = build_signed_kex();
        let view = parse_kex(&buf).expect("signed kex parse");
        assert_eq!(
            KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87.len(),
            kagiroi_pqc::PUBLIC_KEY_BYTES,
            "public key width"
        );
        let expected = &buf[view.hash_desc.unwrap().digest_off as usize
            ..view.hash_desc.unwrap().digest_off as usize + 32];
        verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH_AND_SIG, Some(expected))
            .expect("signed integrity");
    }

    #[test]
    fn only_the_verified_signed_view_can_reuse_the_result() {
        let bytes = build_signed_kex();
        let view = parse_kex(&bytes).unwrap();
        let second = parse_kex(&bytes).unwrap();
        let offset = view.hash_desc.unwrap().digest_off as usize;
        let expected = &bytes[offset..offset + 32];
        let mut wrong = [0u8; 32];
        wrong.copy_from_slice(expected);
        wrong[10] ^= 1;
        verify_image_hash(&view, None).unwrap();
        assert!(!view.has_verified_signature());
        assert_eq!(
            verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH_AND_SIG, Some(&wrong)),
            Err(KexError::BadHash)
        );
        assert!(!view.has_verified_signature());
        verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH, Some(expected)).unwrap();
        assert!(view.has_verified_signature());
        assert!(!second.has_verified_signature());
        for policy in signed_image_policies() {
            for invalid in [&wrong[..], &expected[..31], &[0; 33][..]] {
                assert_eq!(
                    verify_integrity(&view, policy, Some(invalid)),
                    Err(KexError::BadHash)
                );
            }
            verify_integrity(&view, policy, Some(expected)).unwrap();
        }
        assert_eq!(
            verify_integrity(&view, IntegrityPolicy(u32::MAX), None),
            Err(KexError::UnsupportedIntegrity)
        );
        assert_eq!(&view.verified_image_digest().unwrap()[..], expected);
        let mut changed = bytes;
        *changed.last_mut().unwrap() ^= 1;
        let replaced = parse_kex(&changed).unwrap();
        assert_eq!(
            replaced.verified_image_digest(),
            Err(KexError::BadSignature)
        );
        assert!(!replaced.has_verified_signature());
    }

    #[test]
    fn signed_result_never_applies_to_unsigned_projections() {
        let bytes = build_hashed_kex_with_manifest("console");
        let view = parse_kex(&bytes).unwrap();
        for policy in [IntegrityPolicy::default(), IntegrityPolicy::REQUIRE_HASH] {
            verify_integrity(&view, policy, None).unwrap();
            assert!(!view.verified_v2.load(Ordering::Relaxed));
        }
        assert_eq!(
            verify_integrity(&view, IntegrityPolicy::REQUIRE_HASH_AND_SIG, None),
            Err(KexError::BadSignature)
        );
        assert!(!view.verified_v2.load(Ordering::Relaxed));
    }

    #[test]
    fn signed_kex_rejects_tampered_signature() {
        let mut buf = build_signed_kex();
        let sig_off = {
            let view = parse_kex(&buf).expect("signed kex parse");
            view.header.sig_off as usize
        };
        buf[sig_off] ^= 0x01;
        let view = parse_kex(&buf).expect("tampered kex parse");
        let expected = &buf[view.hash_desc.unwrap().digest_off as usize
            ..view.hash_desc.unwrap().digest_off as usize + 32];
        for policy in signed_image_policies() {
            assert!(matches!(
                verify_integrity(&view, policy, Some(expected)),
                Err(KexError::BadSignature)
            ));
        }
        assert_eq!(view.verified_image_digest(), Err(KexError::BadSignature));
        assert!(!view.has_verified_signature());
    }
}

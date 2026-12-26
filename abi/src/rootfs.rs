//! Read-only facts from the fixed global KernelFs view. This DTO is neither
//! an open-file capability nor execution authority. A consumer binds all read
//! chunks to content_digest before using a retained file snapshot.

pub const METADATA_BYTES_V2: usize = 64;
pub const METADATA_VERSION_V2: u16 = 2;
/// Select one immutable boot directory component. The caller resolves names
/// and links. The kernel checks the directory coordinate, revision and read access.
pub const PUBLIC_COMPONENT_QUERY_V2: u64 = u64::from_le_bytes(*b"KXBOOTC2");
pub const PUBLIC_COMPONENT_START_V2: u64 = u64::MAX;
pub const PUBLIC_COMPONENT_HEADER_V2: usize = 16;
pub const PUBLIC_COMPONENT_BYTES_V2: usize =
    PUBLIC_COMPONENT_HEADER_V2 + crate::boot_view::PATH_MAX_V1;
pub const PUBLIC_EXEC_VIEW_V1: u64 = 2;

pub const GLOBAL_VIEW_V1: u64 = 1;
/// Maximum payload of one rootfs read. A short read advances only by the
/// returned byte count, including when the caller supplied a larger buffer.
pub const MAX_READ_BYTES: usize = 64 * 1024;
/// Native image readers may offer a larger output only with the wide clock mode.
pub const MAX_IMAGE_READ_BYTES: usize = 1024 * 1024;

/// A read beyond EOF selects an empty slice, even for an overflowing request.
pub fn read_window(file_len: usize, offset: usize, requested: usize) -> core::ops::Range<usize> {
    clocked_read_window(file_len, offset, requested, false)
}

pub fn clocked_read_window(
    file_len: usize,
    offset: usize,
    requested: usize,
    wide: bool,
) -> core::ops::Range<usize> {
    let limit = if wide {
        MAX_IMAGE_READ_BYTES
    } else {
        MAX_READ_BYTES
    };
    let start = offset.min(file_len);
    let count = (file_len - start).min(requested).min(limit);
    start..start + count
}
pub const KIND_FILE_V1: u32 = 1;
pub const KIND_DIRECTORY_V1: u32 = 2;
pub const KIND_SYMLINK_V1: u32 = 3;
pub const KIND_SOCKET_V1: u32 = 4;

/// One directory entry within the revision returned by the same lookup.
/// The following payload is a link target, an executable's facts, or empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicComponentV2 {
    pub revision: u32,
    pub entry: u32,
    pub kind: u32,
    pub payload_len: u32,
}

impl PublicComponentV2 {
    pub fn encode(self) -> [u8; PUBLIC_COMPONENT_HEADER_V2] {
        let mut bytes = [0; PUBLIC_COMPONENT_HEADER_V2];
        for (word, value) in
            bytes
                .chunks_exact_mut(4)
                .zip([self.revision, self.entry, self.kind, self.payload_len])
        {
            word.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (header, payload) = bytes.split_at_checked(PUBLIC_COMPONENT_HEADER_V2)?;
        let [revision, entry, kind, payload_len] = header
            .as_chunks::<4>()
            .0
            .first_chunk::<4>()?
            .map(u32::from_le_bytes);
        let len = payload_len as usize;
        let valid = match kind {
            KIND_DIRECTORY_V1 => len == 0,
            KIND_FILE_V1 => len == METADATA_BYTES_V2,
            KIND_SYMLINK_V1 => (1..=crate::boot_view::PATH_MAX_V1).contains(&len),
            _ => false,
        };
        (valid && entry != 0 && payload.len() == len).then_some(Self {
            revision,
            entry,
            kind,
            payload_len,
        })
    }
}

/// Explicit AArch64 native READ diagnostic mode (x5). Mode zero retains the
/// original register contract. Counter values carry no file/request authority.
pub const READ_CLOCK_MODE_V2: u64 = 2;
pub const READ_CLOCK_WIDE_MODE_V3: u64 = 3;
pub const fn read_has_clock(mode: u64) -> bool {
    matches!(mode, READ_CLOCK_MODE_V2 | READ_CLOCK_WIDE_MODE_V3)
}

/// AArch64 native READ by immutable archive member. x0 is the catalog slot
/// plus one, x1 is zero, and x5 is `READ_ARCHIVE_MEMBER_MODE_V2`. The digest
/// in the output prefix must still match the live immutable member.
/// On entry the first `READ_BOUND_DIGEST_BYTES_V1` bytes of the output buffer
/// hold the file's SHA-256. A stale name or digest fails with ESTALE.
/// A transfer returns at most `MAX_IMAGE_READ_BYTES`. The existing native
/// scope authorizes the operation.
pub const READ_ARCHIVE_MEMBER_MODE_V2: u64 = 4;
/// Read inline data in GLOBAL_VIEW_V1. x0 and x1 carry the path pointer and
/// length. The digest uses the same buffer prefix as the archive form. Each
/// read is bounded by MAX_READ_BYTES.
pub const READ_GLOBAL_BOUND_MODE_V1: u64 = 5;
pub const READ_BOUND_DIGEST_BYTES_V1: usize = 32;
/// Body clocks are present; the return-frontier sample was not completed.
pub const READ_CLOCK_REPLY_PENDING_V2: u64 = u64::from_le_bytes(*b"KGRDCLP2");
/// The same normal sync return also wrote its return-frontier sample in x5.
pub const READ_CLOCK_REPLY_COMPLETE_V2: u64 = u64::from_le_bytes(*b"KGRDCLK2");

/// Passive kind-2 physical counters: sync_el0_rust after exception-entry
/// admission, before common observers/handoff; then synchronous body return;
/// then, optionally, the normal sync return frontier after the exact ActiveEL0
/// return claim and handoff-timer hook, before register restore. None of them
/// is an ERET or EL0-resumption timestamp.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadClockV2 {
    pub kernel_entry: u64,
    pub kernel_return: u64,
    pub frequency: u64,
    pub return_frontier: Option<u64>,
}
impl ReadClockV2 {
    pub fn new(
        kernel_entry: u64,
        kernel_return: u64,
        frequency: u64,
        return_frontier: Option<u64>,
    ) -> Option<Self> {
        (frequency != 0
            && kernel_return >= kernel_entry
            && return_frontier.is_none_or(|frontier| frontier >= kernel_return))
        .then_some(Self {
            kernel_entry,
            kernel_return,
            frequency,
            return_frontier,
        })
    }
    /// x1..x5 after the dedicated clock-mode READ.
    pub fn from_registers(registers: [u64; 5]) -> Option<Self> {
        let [entry, returned, frequency, tag, frontier] = registers;
        match tag {
            READ_CLOCK_REPLY_COMPLETE_V2 => Self::new(entry, returned, frequency, Some(frontier)),
            READ_CLOCK_REPLY_PENDING_V2 if frontier == 0 => {
                Self::new(entry, returned, frequency, None)
            }
            _ => None,
        }
    }
    /// Body-return registers. Only the Kernel return frontier completes them.
    pub fn pending_registers(self) -> [u64; 5] {
        [
            self.kernel_entry,
            self.kernel_return,
            self.frequency,
            READ_CLOCK_REPLY_PENDING_V2,
            0,
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetadataValuesV2 {
    pub kind: u32,
    pub mode: u32,
    /// One-based catalog slot for an immutable archive file. Zero for other nodes.
    pub archive_member: u32,
    pub byte_len: u64,
    pub view: u64,
    pub content_digest: [u8; 32],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetadataV2 {
    bytes: [u8; METADATA_BYTES_V2],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetadataErrorV2 {
    Shape,
    Facts,
}
impl MetadataV2 {
    pub fn build(value: MetadataValuesV2) -> Result<Self, MetadataErrorV2> {
        let mut bytes = [0; METADATA_BYTES_V2];
        bytes[0..2].copy_from_slice(&METADATA_VERSION_V2.to_le_bytes());
        bytes[2..4].copy_from_slice(&(METADATA_BYTES_V2 as u16).to_le_bytes());
        bytes[4..8].copy_from_slice(&value.kind.to_le_bytes());
        bytes[8..12].copy_from_slice(&value.mode.to_le_bytes());
        bytes[12..16].copy_from_slice(&value.archive_member.to_le_bytes());
        bytes[16..24].copy_from_slice(&value.byte_len.to_le_bytes());
        bytes[24..32].copy_from_slice(&value.view.to_le_bytes());
        bytes[32..64].copy_from_slice(&value.content_digest);
        Self::decode(&bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, MetadataErrorV2> {
        if bytes.len() != METADATA_BYTES_V2
            || bytes[0..2] != METADATA_VERSION_V2.to_le_bytes()
            || bytes[2..4] != (METADATA_BYTES_V2 as u16).to_le_bytes()
        {
            return Err(MetadataErrorV2::Shape);
        }
        let result = Self {
            bytes: bytes.try_into().unwrap(),
        };
        let value = result.values();
        if !matches!(
            value.kind,
            KIND_FILE_V1 | KIND_DIRECTORY_V1 | KIND_SYMLINK_V1 | KIND_SOCKET_V1
        ) || value.view == 0
            || value.archive_member != 0 && value.kind != KIND_FILE_V1
            || value.view == PUBLIC_EXEC_VIEW_V1 && value.archive_member == 0
            || value.content_digest == [0; 32]
        {
            return Err(MetadataErrorV2::Facts);
        }
        Ok(result)
    }
    pub fn bytes(&self) -> &[u8; METADATA_BYTES_V2] {
        &self.bytes
    }
    pub fn values(&self) -> MetadataValuesV2 {
        MetadataValuesV2 {
            kind: u32::from_le_bytes(self.bytes[4..8].try_into().unwrap()),
            mode: u32::from_le_bytes(self.bytes[8..12].try_into().unwrap()),
            archive_member: u32::from_le_bytes(self.bytes[12..16].try_into().unwrap()),
            byte_len: u64::from_le_bytes(self.bytes[16..24].try_into().unwrap()),
            view: u64::from_le_bytes(self.bytes[24..32].try_into().unwrap()),
            content_digest: self.bytes[32..64].try_into().unwrap(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_window_bounds_one_transfer_by_request_file_and_eof() {
        assert_eq!(read_window(80_000, 1, usize::MAX), 1..65_537);
        assert_eq!(
            clocked_read_window(2 << 20, 7, usize::MAX, true),
            7..7 + MAX_IMAGE_READ_BYTES
        );
        assert_eq!(
            clocked_read_window(usize::MAX, usize::MAX - 5, 100, true),
            usize::MAX - 5..usize::MAX
        );
        assert_eq!(read_window(80_000, 1, 4096), 1..4097);
        assert_eq!(read_window(80_000, 79_999, 4096), 79_999..80_000);
        assert_eq!(read_window(80_000, usize::MAX, 4096), 80_000..80_000);
        assert_eq!(
            read_window(usize::MAX, usize::MAX - 1, usize::MAX),
            usize::MAX - 1..usize::MAX
        );
    }
    #[test]
    fn metadata_is_exact_read_only_data_and_preserves_all_facts() {
        let value = MetadataValuesV2 {
            kind: KIND_FILE_V1,
            mode: 0o755,
            archive_member: 7,
            byte_len: 986784,
            view: GLOBAL_VIEW_V1,
            content_digest: [9; 32],
        };
        let record = MetadataV2::build(value).unwrap();
        assert_eq!(MetadataV2::decode(record.bytes()).unwrap().values(), value);
        for offset in [0, 2] {
            let mut b = *record.bytes();
            b[offset] ^= 1;
            assert!(MetadataV2::decode(&b).is_err());
        }
        assert!(MetadataV2::decode(&record.bytes()[..63]).is_err());
        let mut bad = value;
        bad.view = 0;
        assert!(MetadataV2::build(bad).is_err());
        bad = value;
        bad.kind = 0;
        assert!(MetadataV2::build(bad).is_err());
        bad = value;
        bad.content_digest = [0; 32];
        assert!(MetadataV2::build(bad).is_err());
        // The DTO can describe a foreign view. The libOS decides whether it
        // has a matching byte reader; decoding never creates that capability.
        bad = value;
        bad.view = 2;
        assert_eq!(MetadataV2::build(bad).unwrap().values(), bad);
    }
}

/// All integers are little-endian. The request selects data and an address;
/// the actual immutable extent, Root capability and Creating owner confer authority.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InitialImageFileRangeV1 {
    pub digest: [u8; 32],
    pub file_len: u64,
    pub file_offset: u64,
    pub target: u64,
    pub len: u64,
    pub permissions: u64,
}
/// The AArch64 fixed-address user ELF window in L1 slot zero. The null
/// page and ranges that cross into another page-table region are excluded.
pub const fn low_initial_image_span(start: u64, end: u64) -> bool {
    start >= 4096 && start < end && end <= 1 << 30 && (start | end) & 4095 == 0
}

impl InitialImageFileRangeV1 {
    pub fn matches_source(&self, bytes: usize, digest: [u8; 32]) -> bool {
        self.file_len == bytes as u64 && self.digest == digest
    }

    pub fn canonical(&self) -> bool {
        matches!(self.permissions, 1 | 5)
            && self.len != 0
            && self.len % 4096 == 0
            && self.target != 0
            && self.target % 4096 == 0
            && self.file_offset % 4096 == 0
            && self
                .file_offset
                .checked_add(self.len)
                .is_some_and(|end| end <= self.file_len)
            && self.target.checked_add(self.len).is_some()
    }
}

#[test]
fn initial_image_file_range_checks_complete_source_and_both_byte_spans() {
    let range = InitialImageFileRangeV1 {
        digest: [0x48; 32],
        file_len: 16384,
        file_offset: 4096,
        target: 0x4000,
        len: 8192,
        permissions: 5,
    };
    assert!(range.canonical());
    assert!(range.matches_source(16384, [0x48; 32]));
    assert!(!range.matches_source(16384, [0x47; 32]));
    assert!(!range.matches_source(16383, [0x48; 32]));
    for bad in [
        InitialImageFileRangeV1 {
            permissions: 7,
            ..range
        },
        InitialImageFileRangeV1 {
            target: u64::MAX - 4095,
            ..range
        },
        InitialImageFileRangeV1 {
            file_offset: u64::MAX - 4095,
            ..range
        },
        InitialImageFileRangeV1 { len: 4097, ..range },
        InitialImageFileRangeV1 {
            file_offset: 12288,
            ..range
        },
    ] {
        assert!(!bad.canonical());
    }
}

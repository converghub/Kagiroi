//! Immutable catalog produced from the bound boot archive during image assembly.
//! The header seals the entire archive. It is followed by one little-endian u32 offset per name, relative
//! to the record area. Keys are in byte order. The consumer validates the whole
//! catalog before looking up a name, without building a second name table.

/// The boot packer installs a separate archive in this linker reservation.
pub const INPUT_SECTION: &str = ".kagiroi_guest_rootfs";
pub const CONTRACT_SECTION: &str = ".kagiroi_boot_archive_extent";
pub const EXTENT_BYTES: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtentV1 {
    pub len: u64,
    pub sha256: [u8; 32],
}

impl ExtentV1 {
    pub fn encode(self) -> [u8; EXTENT_BYTES] {
        let mut bytes = [0; EXTENT_BYTES];
        bytes[..8].copy_from_slice(b"KGBAEXT1");
        bytes[8..16].copy_from_slice(&self.len.to_le_bytes());
        bytes[16..].copy_from_slice(&self.sha256);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != EXTENT_BYTES || &bytes[..8] != b"KGBAEXT1" {
            return None;
        }
        let len = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        (len != 0).then_some(Self {
            len,
            sha256: bytes[16..].try_into().ok()?,
        })
    }
}

pub const MAGIC: [u8; 8] = *b"KGBCAT04";
pub const HEADER_BYTES: usize = 56;
pub const OFFSET_BYTES: usize = 4;
pub const RECORD_BYTES: usize = 64;
pub const ARCHIVED: u16 = 1;
pub const EXPORT: u16 = 2;
pub const BUILTIN: u16 = 4;
pub const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone, Copy)]
pub struct Catalog<'a> {
    offsets: &'a [u8],
    records: &'a [u8],
    count: u32,
    archive_len: u64,
    archive_digest: &'a [u8; 32],
}

pub struct Record<'a> {
    pub slot: u32,
    pub path: &'a str,
    pub offset: u64,
    pub len: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub archived: bool,
    pub builtin: Option<&'a [u8]>,
    pub content_digest: &'a [u8; 32],
    pub readonly_export: bool,
}

impl Record<'_> {
    pub const fn file_type(&self) -> u32 {
        if !self.archived && self.builtin.is_none() {
            0o040000
        } else {
            self.mode & 0o170000
        }
    }

    /// Fallback modes carry only permission bits in the live filesystem.
    pub const fn node_mode(&self) -> u32 {
        if self.builtin.is_some() {
            self.mode & 0o777
        } else {
            self.mode
        }
    }
}

impl<'a> Catalog<'a> {
    /// Parse the sealed catalog handed to the archive custodian. Its member
    /// offsets are still checked against the archive extent declared by the
    /// trusted boot input; the custodian never reads unclassified bytes.
    pub fn from_custodian_input(bytes: &'a [u8]) -> Option<Self> {
        let len = u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?);
        Self::new(bytes, usize::try_from(len).ok()?)
    }

    pub fn new(bytes: &'a [u8], archive_len: usize) -> Option<Self> {
        let (header, body) = bytes.split_at_checked(HEADER_BYTES)?;
        let len = u64::from_le_bytes(header[8..16].try_into().ok()?);
        let count = u32::from_le_bytes(header[16..20].try_into().ok()?);
        if header[..8] != MAGIC || len != archive_len as u64 || header[20..24] != [0; 4] {
            return None;
        }
        let (offsets, records) =
            body.split_at_checked((count as usize).checked_mul(OFFSET_BYTES)?)?;
        if count as usize > records.len() / RECORD_BYTES
            || (count == 0) != records.is_empty()
            || records.len() > u32::MAX as usize
        {
            return None;
        }
        let catalog = Self {
            offsets,
            records,
            count,
            archive_len: len,
            archive_digest: header[24..].try_into().ok()?,
        };
        if count != 0 && catalog.offset(0)? != 0 {
            return None;
        }
        let mut previous = "";
        for index in 0..count {
            let record = catalog.record(index)?;
            if record.path <= previous {
                return None;
            }
            previous = record.path;
        }
        Some(catalog)
    }

    pub const fn archive_digest(self) -> &'a [u8; 32] {
        self.archive_digest
    }

    /// Borrow one actual member from an already authenticated boot extent.
    /// Gaps, packer padding and synthetic records are outside this interface.
    pub fn archived_member(self, slot: u32, bytes: &'a [u8]) -> Option<&'a [u8]> {
        if self.archive_len != bytes.len() as u64 {
            return None;
        }
        let record = self.record(slot)?;
        if !record.archived {
            return None;
        }
        let start = usize::try_from(record.offset).ok()?;
        let len = usize::try_from(record.len).ok()?;
        bytes.get(start..start.checked_add(len)?)
    }

    fn offset(self, index: u32) -> Option<usize> {
        let at = (index as usize).checked_mul(OFFSET_BYTES)?;
        let raw = self.offsets.get(at..at.checked_add(OFFSET_BYTES)?)?;
        Some(u32::from_le_bytes(raw.try_into().ok()?) as usize)
    }

    pub fn record(self, index: u32) -> Option<Record<'a>> {
        if index >= self.count {
            return None;
        }
        let start = self.offset(index)?;
        let end = if index + 1 == self.count {
            self.records.len()
        } else {
            self.offset(index + 1)?
        };
        let (raw, tail) = self
            .records
            .get(start..end)?
            .split_at_checked(RECORD_BYTES)?;
        let word = |at| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let span = |at| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
        let offset = span(0);
        let len = span(8);
        let mode = word(16);
        let uid = word(20);
        let gid = word(24);
        let path_len = u16::from_le_bytes([raw[28], raw[29]]) as usize;
        let flags = u16::from_le_bytes([raw[30], raw[31]]);
        let archived = flags & ARCHIVED != 0;
        let builtin = flags & BUILTIN != 0;
        if flags & !(ARCHIVED | EXPORT | BUILTIN) != 0 || !(1..=MAX_PATH_BYTES).contains(&path_len)
        {
            return None;
        }
        if archived {
            if builtin || offset.checked_add(len)? > self.archive_len {
                return None;
            }
        } else if offset != 0 || uid != 0 || gid != 0 {
            return None;
        }
        let (path, tail) = tail.split_at_checked(path_len)?;
        let path = core::str::from_utf8(path).ok()?;
        if !path.starts_with('/')
            || path.as_bytes().contains(&0)
            || path != "/" && path[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return None;
        }
        let (builtin, tail) = if builtin {
            let kind = mode & !0o777;
            if !matches!(kind, 0o040000 | 0o100000 | 0o120000) || kind == 0o040000 && len != 0 {
                return None;
            }
            let (body, tail) = tail.split_at_checked(usize::try_from(len).ok()?)?;
            (Some(body), tail)
        } else {
            if !archived && (len != 0 || mode != 0o755) {
                return None;
            }
            (None, tail)
        };
        let readonly_export = flags & EXPORT != 0;
        if !tail.is_empty()
            || readonly_export
                && (!archived || mode & 0o170000 != 0o100000 || mode & 0o6222 != 0 || mode & 4 == 0)
        {
            return None;
        }
        Some(Record {
            slot: index,
            path,
            offset,
            len,
            mode,
            uid,
            gid,
            archived,
            builtin,
            content_digest: raw[32..64].try_into().ok()?,
            readonly_export,
        })
    }

    fn lower_bound(self, path: &str) -> u32 {
        let mut left = 0;
        let mut right = self.count;
        while left < right {
            let at = left + (right - left) / 2;
            if self.validated_record(at).path < path {
                left = at + 1;
            } else {
                right = at;
            }
        }
        left
    }

    fn validated_record(self, index: u32) -> Record<'a> {
        self.record(index)
            .expect("catalog records are validated at construction")
    }

    pub fn get(self, path: &str) -> Option<Record<'a>> {
        let index = self.lower_bound(path);
        let record = self.record(index)?;
        (record.path == path).then_some(record)
    }

    pub fn from_path(self, path: &str) -> impl Iterator<Item = Record<'a>> + use<'a> {
        (self.lower_bound(path)..self.count).map(move |index| self.validated_record(index))
    }

    pub fn records(self) -> impl Iterator<Item = Record<'a>> {
        (0..self.count).map(move |index| self.validated_record(index))
    }
}

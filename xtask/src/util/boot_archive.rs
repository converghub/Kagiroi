//! Place the LinuxCompat input in the boot image's reserved extent.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use abi::boot_archive::{CONTRACT_SECTION, ExtentV1, INPUT_SECTION};
use anyhow::{Context, Result, ensure};
use object::elf::{PF_R, SHF_ALLOC, SHF_EXECINSTR, SHF_WRITE};
use object::{Object, ObjectSection, ObjectSegment, SectionFlags, SegmentFlags};

#[derive(Debug, Clone, Copy)]
pub(crate) struct RawArchive {
    pub address: u64,
    pub offset: u64,
    pub contract: ExtentV1,
}

fn allocated<'data>(section: &impl ObjectSection<'data>) -> bool {
    matches!(section.flags(), SectionFlags::Elf { sh_flags } if sh_flags & u64::from(SHF_ALLOC) != 0)
}

fn read_only<'data>(section: &impl ObjectSection<'data>) -> bool {
    matches!(section.flags(), SectionFlags::Elf { sh_flags }
        if sh_flags & u64::from(SHF_ALLOC | SHF_EXECINSTR | SHF_WRITE) == u64::from(SHF_ALLOC))
}

impl RawArchive {
    pub(crate) fn from_elf(elf: &object::File<'_>) -> Result<Option<Self>> {
        let mut contracts = elf
            .sections()
            .filter(|s| s.name().ok() == Some(CONTRACT_SECTION));
        let mut reservations = elf
            .sections()
            .filter(|s| s.name().ok() == Some(INPUT_SECTION));
        let section = reservations.next();
        ensure!(
            reservations.next().is_none(),
            "BOOT_ARCHIVE_DUPLICATE_EXTENT"
        );
        let Some(descriptor) = contracts.next() else {
            ensure!(
                section.is_none_or(|s| s.size() == 0 || s.file_range().is_some()),
                "BOOT_ARCHIVE_EXTENT_CONTRACT_MISSING"
            );
            return Ok(None);
        };
        ensure!(
            contracts.next().is_none()
                && read_only(&descriptor)
                && descriptor.file_range().is_some()
                && elf
                    .section_by_name(".kagiroi_linux_compat_archive")
                    .is_none(),
            "BOOT_ARCHIVE_EXTENT_CONTRACT_INVALID"
        );
        let contract = ExtentV1::decode(descriptor.data()?).context("BOOT_ARCHIVE_BAD_EXTENT")?;
        let section = section.context("BOOT_ARCHIVE_RESERVATION_MISSING")?;
        let address = section.address();
        let end = address
            .checked_add(contract.len)
            .context("BOOT_ARCHIVE_RANGE_OVERFLOW")?;
        ensure!(
            address.is_multiple_of(4096)
                && end <= abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
                && section.size() == contract.len
                && section.file_range().is_none()
                && read_only(&section),
            "BOOT_ARCHIVE_RESERVATION_INVALID"
        );
        let mut first = u64::MAX;
        let mut file_end = 0;
        for other in elf.sections().filter(allocated).filter(|s| s.size() != 0) {
            let other_end = other
                .address()
                .checked_add(other.size())
                .context("BOOT_ARCHIVE_RANGE_OVERFLOW")?;
            if other.index() != section.index() {
                ensure!(
                    other_end <= address || other.address() >= end,
                    "BOOT_ARCHIVE_SECTION_OVERLAP"
                );
            }
            if other.file_range().is_some() {
                first = first.min(other.address());
                file_end = file_end.max(other_end);
            }
        }
        ensure!(
            first < address && file_end <= address && address - file_end < 4096,
            "BOOT_ARCHIVE_NOT_IMMEDIATELY_AFTER_LOADABLE_BYTES"
        );
        let mut owner = false;
        for segment in elf.segments() {
            let base = segment.address();
            let limit = base
                .checked_add(segment.size())
                .context("BOOT_ARCHIVE_RANGE_OVERFLOW")?;
            if base >= end || limit <= address {
                continue;
            }
            ensure!(
                !owner
                    && base <= address
                    && end <= limit
                    && segment.file_range().1 <= address - base
                    && matches!(segment.flags(), SegmentFlags::Elf { p_flags } if p_flags == PF_R),
                "BOOT_ARCHIVE_RESERVED_LOAD_INVALID"
            );
            owner = true;
        }
        ensure!(owner, "BOOT_ARCHIVE_RESERVATION_NOT_LOADED");
        Ok(Some(Self {
            address,
            offset: address - first,
            contract,
        }))
    }

    /// Append into the private staging output. The caller must verify the
    /// complete projection on its staged inode before publishing it.
    pub(crate) fn stage(self, raw: &Path, archive_path: &Path) -> Result<()> {
        let source = File::open(archive_path)
            .with_context(|| format!("cannot open boot archive {}", archive_path.display()))?;
        let meta = source.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == self.contract.len,
            "BOOT_ARCHIVE_INPUT_SIZE_MISMATCH"
        );
        let mut output = OpenOptions::new().write(true).open(raw)?;
        let raw_len = output.metadata()?.len();
        ensure!(
            raw_len <= self.offset && self.offset - raw_len < 4096,
            "BOOT_ARCHIVE_OBJCOPY_LENGTH_MISMATCH"
        );
        output.seek(SeekFrom::Start(self.offset))?;
        let copied = io::copy(&mut source.take(self.contract.len + 1), &mut output)?;
        ensure!(copied == self.contract.len, "BOOT_ARCHIVE_INPUT_CHANGED");
        output.sync_all()?;
        Ok(())
    }
}

pub(crate) fn from_path(kernel: &Path) -> Result<Option<RawArchive>> {
    let bytes = fs::read(kernel)?;
    RawArchive::from_elf(&object::File::parse(bytes.as_slice())?)
}

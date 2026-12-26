//! The package store image's single writer on the desktop disk.
//!
//! The desktop disk carries, after the `/home` extent rounded up to 1 MiB, a
//! package store image (`kagiroi-pkg-store-image-v1`;
//! `kagiroi_pkg_format::image_read::desktop_disk_region`). Its client
//! (DisplayOS's `pkg`, later pkgd) reads it with ordinary block reads and
//! writes it with ordinary block writes; StorageOS lets a write into the
//! region through only under the image's writer rules (the package format's
//! `classify_write`, `check_slot_update`, `check_index_update_streaming`):
//!
//! - bytes the current superblock already uses are never rewritten; appending
//!   behind them is free;
//! - a superblock slot is written whole, only the slot not in use, only as the
//!   current one's successor (`sequence + 1`, same arch, no fewer used blocks),
//!   and only when its index (read back from the disk in small pieces, never
//!   held whole: StorageOS has a 1 MiB heap) has its SHA-256, keeps every
//!   object, package and generation of the current index unchanged, places new
//!   objects behind the previously used range, and names both new current
//!   generations.
//!
//! A region without an image (no slot checks out) is written freely: that is
//! how a first image is made. Readers fall back to the other slot when a newer
//! slot's index does not check out, so a writer stopped half way leaves the
//! previous state readable. What is cached is the current slot; a read of the
//! slots by the client (it is about to look at the current state) drops it, so
//! a change made elsewhere is seen again.
use super::block_io::BlockIo;
use alloc::vec;
use kagiroi_pkg_format::image::{IMAGE_BLOCK_BYTES, Superblock, choose_superblock};
use kagiroi_pkg_format::image_read::{
    ImageReadError, ImageWrite, ReadAt, check_index_update_streaming, check_slot_update,
    classify_write,
};

const SECTOR: u64 = 512;

/// A slot write that passed the rules, to be cached once the device took it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SlotUpdate {
    slot: usize,
    superblock: Superblock,
}

#[derive(Default)]
pub(crate) struct PkgStoreWriter {
    /// `None` until looked for; then the region's first byte, if the disk has one.
    region: Option<Option<u64>>,
    current: Option<(usize, Superblock)>,
}

/// The image within the device, as the package format reads it.
struct DiskImage<'a> {
    io: &'a mut dyn BlockIo,
    base: u64,
    len: u64,
}

impl ReadAt for DiskImage<'_> {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), ImageReadError> {
        let start = self.base.checked_add(offset).ok_or(ImageReadError::Read)?;
        let end = start
            .checked_add(out.len() as u64)
            .ok_or(ImageReadError::Read)?;
        if offset.saturating_add(out.len() as u64) > self.len {
            return Err(ImageReadError::Read);
        }
        let max = u64::from(self.io.max_read_blocks().max(1));
        let mut lba = start / SECTOR;
        while lba * SECTOR < end {
            let blocks = (end.div_ceil(SECTOR) - lba).min(max);
            let bytes = self
                .io
                .read_blocks(lba, blocks as u32)
                .map_err(|_| ImageReadError::Read)?;
            if bytes.len() as u64 != blocks * SECTOR {
                return Err(ImageReadError::Read);
            }
            let chunk_start = lba * SECTOR;
            let from = start.max(chunk_start);
            let to = end.min(chunk_start + blocks * SECTOR);
            out[(from - start) as usize..(to - start) as usize].copy_from_slice(
                &bytes[(from - chunk_start) as usize..(to - chunk_start) as usize],
            );
            lba += blocks;
        }
        Ok(())
    }

    fn len(&self) -> u64 {
        self.len
    }
}

impl PkgStoreWriter {
    fn region(&mut self, io: &mut dyn BlockIo) -> Option<u64> {
        if self.region.is_none() {
            self.region = Some(super::store_window::region(io).map(|(base, _)| base));
        }
        self.region.flatten()
    }

    fn current(&mut self, io: &mut dyn BlockIo, base: u64) -> Option<(usize, Superblock)> {
        if self.current.is_none() {
            let mut slots = vec![0u8; 2 * IMAGE_BLOCK_BYTES as usize];
            let mut image = DiskImage {
                io,
                base,
                len: 2 * IMAGE_BLOCK_BYTES,
            };
            if image.read_exact_at(0, &mut slots).is_ok() {
                let block = IMAGE_BLOCK_BYTES as usize;
                self.current = choose_superblock(&slots[..block], &slots[block..]).ok();
            }
        }
        self.current
    }

    /// A read of sectors `[lba, lba + blocks)`: a read of the slots drops the
    /// cached current slot.
    pub(crate) fn observe_read(&mut self, io: &mut dyn BlockIo, lba: u64, blocks: u32) {
        let Some(base) = self.region(io) else {
            return;
        };
        let start = lba.saturating_mul(SECTOR);
        let end = start.saturating_add(u64::from(blocks) * SECTOR);
        if start < base + 2 * IMAGE_BLOCK_BYTES && end > base {
            self.current = None;
        }
    }

    /// Whether a write of `payload` at sectors `[lba, lba + blocks)` may reach
    /// the device. `Ok(Some(_))` is a slot write to cache after it succeeds.
    pub(crate) fn check_write(
        &mut self,
        io: &mut dyn BlockIo,
        lba: u64,
        blocks: u32,
        payload: &[u8],
    ) -> Result<Option<SlotUpdate>, &'static str> {
        let Some(base) = self.region(io) else {
            return Ok(None);
        };
        let start = lba.checked_mul(SECTOR).ok_or("write range overflows")?;
        let end = start
            .checked_add(u64::from(blocks) * SECTOR)
            .ok_or("write range overflows")?;
        if end <= base {
            return Ok(None);
        }
        if start < base {
            return Err("a write crosses into the package store region");
        }
        let Some((slot, current)) = self.current(io, base) else {
            // No image yet: the region is free.
            return Ok(None);
        };
        match classify_write(slot, &current, start - base, end - start) {
            Err(_) => Err("the package store image is append-only outside the unused slot"),
            Ok(ImageWrite::Append) => Ok(None),
            Ok(ImageWrite::Slot(target)) => {
                let next = check_slot_update(&current, payload)
                    .map_err(|_| "the new slot is not the current one's successor")?;
                let len = io
                    .capacity_sectors()
                    .map_err(|_| "the device capacity is unknown")?
                    .saturating_mul(SECTOR)
                    .saturating_sub(base);
                let mut image = DiskImage { io, base, len };
                check_index_update_streaming(&mut image, &current, &next)
                    .map_err(|_| "the new slot's index does not keep the image's rules")?;
                Ok(Some(SlotUpdate {
                    slot: target,
                    superblock: next,
                }))
            }
        }
    }

    /// The device took a write `check_write` passed.
    /// `true` when another superblock is current now.
    pub(crate) fn committed(&mut self, update: Option<SlotUpdate>) -> bool {
        if let Some(update) = update {
            self.current = Some((update.slot, update.superblock));
        }
        update.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_core::block_io::BlockWrite;
    use alloc::vec::Vec;
    use libos_common::Result;

    struct Disk(Vec<u8>);

    impl BlockIo for Disk {
        fn capacity_sectors(&self) -> Result<u64> {
            Ok(self.0.len() as u64 / SECTOR)
        }
        fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>> {
            let start = (lba * SECTOR) as usize;
            Ok(self.0[start..start + blocks as usize * SECTOR as usize].to_vec())
        }
        fn write_source(&mut self, lba: u64, blocks: u32, source: BlockWrite<'_>) -> Result<()> {
            let start = (lba * SECTOR) as usize;
            source.copy_into(&mut self.0[start..start + blocks as usize * SECTOR as usize])
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    const HOME_END: u64 = 72 << 20;

    /// A disk with a `/home` header claiming 16,384 pages, and `image` at 72 MiB.
    fn disk(image: &[u8]) -> Disk {
        use sha2::Digest as _;
        let mut bytes = vec![0u8; HOME_END as usize];
        let header = &mut bytes[(8 << 20)..(8 << 20) + 512];
        header[..8].copy_from_slice(b"KGPV0001");
        header[8..12].copy_from_slice(&1u32.to_le_bytes());
        header[12..16].copy_from_slice(&(16u32 * 1024).to_le_bytes());
        let check = sha2::Sha256::digest(&header[..40]);
        header[40..72].copy_from_slice(&check);
        bytes.extend_from_slice(image);
        bytes.resize(bytes.len() + (1 << 20), 0);
        Disk(bytes)
    }

    /// An image with one object, the index and slot 0 (the format's encoders).
    fn image() -> (Vec<u8>, Superblock, Vec<u8>) {
        use kagiroi_pkg_format::Sha256Digest;
        use kagiroi_pkg_format::generation::{Generation, Profile};
        use kagiroi_pkg_format::image::{CurrentGeneration, GenerationRef, ImageIndex, ObjectRef};
        use kagiroi_pkg_format::manifest::Arch;
        let block = IMAGE_BLOCK_BYTES as usize;
        let system = Generation::new(Profile::System, 1, None, Vec::new()).unwrap();
        let user = Generation::new(Profile::User, 1, None, Vec::new()).unwrap();
        let mut bytes = vec![0u8; 2 * block];
        let mut objects = Vec::new();
        for record in [system.to_canonical(), user.to_canonical()] {
            let offset = bytes.len() as u64;
            bytes.extend_from_slice(record.as_bytes());
            bytes.resize(bytes.len().div_ceil(block) * block, 0);
            objects.push(ObjectRef {
                sha256: Sha256Digest::of(record.as_bytes()),
                offset,
                length: record.len() as u64,
            });
        }
        let index = ImageIndex::new(
            objects,
            Vec::new(),
            vec![
                GenerationRef {
                    profile: Profile::System,
                    number: 1,
                    id: system.id(),
                },
                GenerationRef {
                    profile: Profile::User,
                    number: 1,
                    id: user.id(),
                },
            ],
        )
        .unwrap()
        .encode();
        let index_offset = bytes.len() as u64;
        bytes.extend_from_slice(&index);
        bytes.resize(bytes.len().div_ceil(block) * block, 0);
        let superblock = Superblock {
            sequence: 1,
            used_blocks: (bytes.len() / block) as u64,
            index_offset,
            index_length: index.len() as u64,
            index_sha256: Sha256Digest::of(&index),
            arch: Arch::Aarch64,
            system: CurrentGeneration {
                number: 1,
                id: system.id(),
            },
            user: CurrentGeneration {
                number: 1,
                id: user.id(),
            },
        };
        bytes[..block].copy_from_slice(&superblock.encode().unwrap());
        (bytes, superblock, index)
    }

    fn lba(offset: u64) -> u64 {
        (HOME_END + offset) / SECTOR
    }

    #[test]
    fn writes_outside_the_region_and_into_a_region_without_an_image_pass() {
        let mut io = disk(&[]);
        let mut writer = PkgStoreWriter::default();
        assert_eq!(writer.check_write(&mut io, 0, 8, &[0; 4096]), Ok(None));
        assert_eq!(writer.check_write(&mut io, lba(0), 8, &[0; 4096]), Ok(None));
        // A write crossing into the region is refused.
        assert!(
            writer
                .check_write(&mut io, lba(0) - 1, 2, &[0; 1024])
                .is_err()
        );
        // A disk without a /home header has no region.
        let mut bare = Disk(vec![0u8; 80 << 20]);
        let mut writer = PkgStoreWriter::default();
        assert_eq!(
            writer.check_write(&mut bare, lba(0), 8, &[0; 4096]),
            Ok(None)
        );
    }

    #[test]
    fn the_used_range_is_append_only_and_only_the_unused_slot_takes_a_successor() {
        let (bytes, current, index) = image();
        let used = current.used_blocks * IMAGE_BLOCK_BYTES;
        let mut io = disk(&bytes);
        let mut writer = PkgStoreWriter::default();
        // Rewriting used bytes or the current slot is refused; appending passes.
        assert!(
            writer
                .check_write(&mut io, lba(2 * 4096), 8, &[0; 4096])
                .is_err()
        );
        assert!(writer.check_write(&mut io, lba(0), 8, &[0; 4096]).is_err());
        assert_eq!(
            writer.check_write(&mut io, lba(used), 8, &[0; 4096]),
            Ok(None)
        );
        // A successor with the same index goes to slot 1 and is cached.
        let mut next = current;
        next.sequence = 2;
        let slot = next.encode().unwrap();
        let update = writer
            .check_write(&mut io, lba(4096), 8, &slot)
            .unwrap()
            .expect("a slot update");
        writer.committed(Some(update));
        assert_eq!(writer.current, Some((1, next)));
        // Now slot 1 is current: writing it again is refused, slot 0 takes sequence 3.
        assert!(writer.check_write(&mut io, lba(4096), 8, &slot).is_err());
        let mut third = next;
        third.sequence = 3;
        assert!(
            writer
                .check_write(&mut io, lba(0), 8, &third.encode().unwrap())
                .unwrap()
                .is_some()
        );
        // Skipping a sequence, or a slot whose index is not on the disk, is refused.
        let mut skip = next;
        skip.sequence = 5;
        assert!(
            writer
                .check_write(&mut io, lba(0), 8, &skip.encode().unwrap())
                .is_err()
        );
        let mut elsewhere = third;
        elsewhere.index_sha256 = kagiroi_pkg_format::Sha256Digest::of(b"x");
        assert!(
            writer
                .check_write(&mut io, lba(0), 8, &elsewhere.encode().unwrap())
                .is_err()
        );
        // Reading the slots drops the cache; the disk says slot 0 is still current.
        writer.observe_read(&mut io, lba(0), 8);
        assert_eq!(writer.current, None);
        assert!(writer.check_write(&mut io, lba(0), 8, &slot).is_err());
        let _ = index;
    }
}

//! Finalize a guest file in place. Once sealing starts the private data pages
//! cannot be written again. The commit sector is issued only after verifying
//! the complete logical file and the map that an independent reader will use.
use super::block_io::BlockIo;
use abi::{
    linux_workspace::WorkspaceIdentity,
    storage::{
        build_volume::{BuildVolume, SECTOR},
        workspace_image as img, workspace_pages as w,
    },
};
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
use ioos::image_digest::Sha256Stream;
use libos_common::{Error, Result};
#[cfg(test)]
use sha2::{Digest, Sha256};

pub(super) struct Image {
    input: BuildVolume,
    parent: Option<img::BootParent>,
    publication: Publication,
}

enum Publication {
    Open,
    Sealing { bytes: u64, next_map: u32 },
    Sealed { bytes: u64 },
}

impl Image {
    pub(super) fn open(io: &mut dyn BlockIo) -> Result<Self> {
        let header = io.read_blocks(img::INPUT_HEADER_LBA, 1)?;
        let input = BuildVolume::decode(&header, header.get(8..40).ok_or(Error::InvalidArgument)?)
            .ok_or(Error::InvalidArgument)?;
        if io.read_blocks(img::COMMIT_LBA, 1)?.as_slice() != [0u8; SECTOR] {
            return Err(Error::PermissionDenied);
        }
        let parent_sector = io.read_blocks(img::PARENT_LBA, 1)?;
        let parent = if parent_sector.as_slice() == [0u8; SECTOR] {
            None
        } else {
            Some(img::BootParent::decode(&parent_sector, input).ok_or(Error::InvalidArgument)?)
        };
        Ok(Self {
            parent,
            input,
            publication: Publication::Open,
        })
    }
    pub(super) fn input(&self) -> BuildVolume {
        self.input
    }
    pub(super) fn writable(&self) -> bool {
        matches!(self.publication, Publication::Open)
    }

    pub(super) fn operation(
        &mut self,
        io: &mut dyn BlockIo,
        owner: WorkspaceIdentity,
        op: u32,
        arg: u32,
        shared: &[AtomicU8; w::PAGE],
    ) -> Result<()> {
        match op {
            img::READ_PARENT if arg == 0 => {
                let header = self
                    .parent
                    .map(|p| p.encode(self.input))
                    .unwrap_or([0; SECTOR]);
                for (index, dst) in shared.iter().enumerate() {
                    dst.store(header.get(index).copied().unwrap_or(0), Relaxed);
                }
            }
            img::READ_INPUT if u64::from(arg) * (w::PAGE as u64) < self.input.bytes => {
                let data = io.read_blocks_view(img::INPUT_LBA + u64::from(arg) * 8, 8)?;
                if data.len() != w::PAGE {
                    return Err(Error::IOError);
                }
                for (dst, &src) in shared.iter().zip(data.iter()) {
                    dst.store(src, Relaxed);
                }
            }
            img::BEGIN if self.writable() && (1..=img::ARTIFACT_MAX).contains(&u64::from(arg)) => {
                io.flush()?;
                self.publication = Publication::Sealing {
                    bytes: u64::from(arg),
                    next_map: 0,
                };
            }
            img::MAP => {
                let Publication::Sealing { bytes, next_map } = &mut self.publication else {
                    return Err(Error::PermissionDenied);
                };
                let entries = bytes.div_ceil(w::PAGE as u64);
                let start = u64::from(arg) * img::MAP_ENTRIES as u64;
                if arg != *next_map || start >= entries {
                    return Err(Error::InvalidArgument);
                }
                let mut page = [0u8; w::PAGE];
                for (dst, src) in page.iter_mut().zip(shared) {
                    *dst = src.load(Relaxed);
                }
                let count = (entries - start).min(img::MAP_ENTRIES as u64) as usize;
                if page[..count * 8]
                    .chunks_exact(8)
                    .any(|b| img::Entry::decode_for_input(b, self.input.bytes).is_none())
                    || page[count * 8..].iter().any(|b| *b != 0)
                {
                    return Err(Error::InvalidArgument);
                }
                io.write_blocks(img::MAP_LBA + u64::from(arg) * 8, 8, &page)?;
                *next_map += 1;
            }
            img::SEAL => {
                let bytes = u64::from(arg);
                if matches!(self.publication, Publication::Sealed{bytes:n} if n==bytes) {
                    return Ok(());
                }
                let Publication::Sealing {
                    bytes: expected,
                    next_map,
                } = self.publication
                else {
                    return Err(Error::PermissionDenied);
                };
                let entries = bytes.div_ceil(w::PAGE as u64);
                if expected != bytes
                    || u64::from(next_map) != entries.div_ceil(img::MAP_ENTRIES as u64)
                {
                    return Err(Error::InvalidArgument);
                }
                io.flush()?;
                let mut map_hash = Sha256Stream::new();
                let mut data_hash = Sha256Stream::new();
                let mut remaining = bytes;
                for i in 0..next_map {
                    // The map remains live across later reads on this device.
                    let map = io.read_blocks(img::MAP_LBA + u64::from(i) * 8, 8)?;
                    if map.len() != w::PAGE {
                        return Err(Error::IOError);
                    }
                    map_hash.update(&map);
                    let bytes = remaining.min((img::MAP_ENTRIES * w::PAGE) as u64) as usize;
                    hash_image_map(io, &map, bytes, self.input.bytes, &mut data_hash)?;
                    remaining -= bytes as u64;
                }
                let record = img::Commit {
                    input: self.input,
                    workspace: owner,
                    bytes,
                    artifact_sha256: data_hash.finalize(),
                    map_sha256: map_hash.finalize(),
                };
                io.write_blocks(img::COMMIT_LBA, 1, &record.encode())?;
                io.flush()?;
                self.publication = Publication::Sealed { bytes };
            }
            _ => return Err(Error::InvalidArgument),
        }
        Ok(())
    }
}

/// Re-read the sealed logical bytes from their actual slots. Only complete,
/// consecutive disk pages share a read. Holes and short pages retain their
/// zero suffix regardless of stale bytes in the physical extent.
fn hash_image_map(
    io: &mut dyn BlockIo,
    map: &[u8],
    bytes: usize,
    input_bytes: u64,
    hash: &mut Sha256Stream,
) -> Result<()> {
    let sectors = (w::PAGE / SECTOR) as u32;
    let max_pages = (io.max_read_blocks() / sectors).min(w::READ_WINDOW_PAGES as u32) as usize;
    let count = bytes.div_ceil(w::PAGE);
    if map.len() != w::PAGE
        || count > img::MAP_ENTRIES
        || max_pages == 0
        || map[count * 8..].iter().any(|byte| *byte != 0)
    {
        return Err(Error::InvalidArgument);
    }
    let mut entries = &map[..count * 8];
    let mut remaining = bytes;
    let zero = [0; w::PAGE];
    while remaining != 0 {
        let run = img::first_page_run_for_input(entries, remaining, max_pages, input_bytes)
            .ok_or(Error::InvalidArgument)?;
        if run.valid_bytes != 0 {
            let lba = run.first_lba().ok_or(Error::InvalidArgument)?;
            let data = io.read_blocks_view(lba, run.pages as u32 * sectors)?;
            if data.len() != run.pages * w::PAGE {
                return Err(Error::IOError);
            }
            hash.update(&data[..run.valid_bytes]);
        }
        hash.update(&zero[..run.logical_bytes - run.valid_bytes]);
        entries = &entries[run.pages * 8..];
        remaining -= run.logical_bytes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    struct Disk {
        max_blocks: u32,
        short: bool,
        map: Vec<u8>,
        reads: Vec<(u64, u32)>,
        commit: Vec<u8>,
        flushes: usize,
    }
    impl BlockIo for Disk {
        fn max_read_blocks(&self) -> u32 {
            self.max_blocks
        }
        fn read_blocks(&mut self, lba: u64, count: u32) -> Result<Vec<u8>> {
            if lba == img::MAP_LBA && count == 8 {
                return Ok(self.map.clone());
            }
            assert!(count <= self.max_blocks && count % 8 == 0);
            let first = (lba - w::DATA_LBA) / 8;
            self.reads.push((first, count));
            let mut data: Vec<_> = (0..count as usize * SECTOR)
                .map(|offset| (first + (offset / w::PAGE) as u64) as u8)
                .collect();
            if self.short {
                data.pop();
            }
            Ok(data)
        }
        fn write_source(
            &mut self,
            lba: u64,
            count: u32,
            source: super::super::block_io::BlockWrite<'_>,
        ) -> Result<()> {
            let mut data = vec![0; count as usize * SECTOR];
            source.copy_into(&mut data)?;
            match (lba, count) {
                (img::MAP_LBA, 8) => self.map = data,
                (img::COMMIT_LBA, 1) => self.commit = data,
                _ => unreachable!(),
            }
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn seal_reads_the_bound_input_and_checks_the_last_valid_byte() {
        let mut disk = Disk {
            max_blocks: 16,
            short: false,
            map: Vec::new(),
            reads: Vec::new(),
            commit: Vec::new(),
            flushes: 0,
        };
        let mut map = [0; w::PAGE];
        map[..8].copy_from_slice(
            &img::Entry {
                slot: img::INPUT_PAGE | 1,
                valid: 3,
            }
            .encode(),
        );
        let mut hash = Sha256Stream::new();
        hash_image_map(&mut disk, &map, 5, w::PAGE as u64 + 3, &mut hash).unwrap();
        let physical = (img::INPUT_LBA - w::DATA_LBA) / 8 + 1;
        assert_eq!(disk.reads, [(physical, 8)]);
        assert_eq!(
            hash.finalize(),
            <[u8; 32]>::from(Sha256::digest([
                physical as u8,
                physical as u8,
                physical as u8,
                0,
                0
            ]))
        );
        assert!(
            hash_image_map(
                &mut disk,
                &map,
                5,
                w::PAGE as u64 + 2,
                &mut Sha256Stream::new()
            )
            .is_err()
        );
    }

    #[test]
    fn seal_hashes_every_byte_and_only_combines_full_adjacent_pages() {
        let input = BuildVolume {
            name: [b'1'; 32],
            bytes: 512,
            digest: [9; 32],
        };
        let owner = WorkspaceIdentity {
            root_pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 81,
            fs_namespace: 4,
            generation: 2,
        };
        let size = (22 * w::PAGE + 29) as u32;
        let shared = core::array::from_fn(|_| AtomicU8::new(0));
        let mut entries: Vec<_> = (100..120)
            .map(|slot| img::Entry {
                slot,
                valid: w::PAGE as u16,
            })
            .collect();
        entries.extend([
            img::Entry {
                slot: img::HOLE,
                valid: 0,
            },
            img::Entry { slot: 70, valid: 3 },
            img::Entry {
                slot: 71,
                valid: w::PAGE as u16,
            },
        ]);
        for (dst, entry) in shared.chunks_exact(8).zip(entries) {
            for (cell, byte) in dst.iter().zip(entry.encode()) {
                cell.store(byte, Relaxed);
            }
        }
        let mut expected = Vec::new();
        for v in 100u8..120 {
            expected.extend(vec![v; w::PAGE]);
        }
        expected.extend(vec![0; w::PAGE]);
        expected.extend([70; 3]);
        expected.extend(vec![0; w::PAGE - 3]);
        expected.extend([71; 29]);
        for (blocks, short) in [(8, false), (128, false), (128, true)] {
            let mut io = Disk {
                max_blocks: blocks,
                short,
                map: Vec::new(),
                reads: Vec::new(),
                commit: Vec::new(),
                flushes: 0,
            };
            let mut image = Image {
                input,
                parent: None,
                publication: Publication::Open,
            };
            image
                .operation(&mut io, owner, img::BEGIN, size, &shared)
                .unwrap();
            image
                .operation(&mut io, owner, img::MAP, 0, &shared)
                .unwrap();
            let result = image.operation(&mut io, owner, img::SEAL, size, &shared);
            if short {
                assert_eq!(result, Err(Error::IOError));
                assert!(io.commit.is_empty());
                continue;
            }
            result.unwrap();
            let sealed = img::Commit::decode(&io.commit, input).unwrap();
            assert_eq!(sealed.bytes, u64::from(size));
            assert_eq!(sealed.workspace, owner);
            assert_eq!(
                sealed.artifact_sha256,
                <[u8; 32]>::from(Sha256::digest(&expected))
            );
            assert_eq!(sealed.map_sha256, <[u8; 32]>::from(Sha256::digest(&io.map)));
            assert_eq!(io.flushes, 3);
            if blocks == 128 {
                assert_eq!(io.reads, [(100, 128), (116, 32), (70, 8), (71, 8)]);
            } else {
                assert_eq!(io.reads.len(), 22);
            }
            let calls = io.reads.len();
            image
                .operation(&mut io, owner, img::SEAL, size, &shared)
                .unwrap();
            assert_eq!((io.reads.len(), io.flushes), (calls, 3));
        }
    }
}

//! Minimal named-file records on the KGAUTH01 authority snapshot.
//!
//! A file is one namespace-scoped `STORAGE_JOURNAL_RECORD_FILE_COMMIT`
//! journal record whose payload digest binds a `StorageFileRecordV1`
//! (name digest, payload digest, data LBA). Content lives in a fixed data lane
//! after the snapshot region. A save never writes over the content it
//! replaces: it takes blocks that no committed file uses, and the old ones
//! become free when the next generation commits. A save is durable only after:
//! data blocks -> FLUSH -> snapshot payload -> snapshot header (last) -> FLUSH.
//! Only then is the in-memory state committed and a receipt returned; every
//! earlier stop reports a typed non-success and never a normal save.

use crate::storage_core::authority_snapshot::{
    AuthoritySnapshotError, SnapshotParts, SnapshotState, write_authority_snapshot_plane,
};
use crate::storage_core::block_io::BlockIo;
use crate::storage_core::journal::StorageJournal;
use crate::storage_core::runtime::{try_copy, try_zeroed};
pub(crate) use abi::storage::file_record::StorageFileRecordV1;
use abi::storage::file_record::{
    FILE_BLOCK_BYTES, FILE_DATA_BLOCKS, FILE_DATA_START_LBA, STORAGE_FILE_RECORD_VERSION_V1,
};
use abi::storage::{
    STORAGE_JOURNAL_RECORD_FILE_COMMIT, STORAGE_JOURNAL_RECORD_JOURNAL_COMPACTED,
    StorageCommitReceiptV1, StorageCommitWitnessV1, StorageCorruptionReportV1,
    StorageJournalRecordV1, StorageReplayReceiptV1,
};
pub use abi::storage_channel::{file_name_digest, file_payload_digest};
use alloc::vec::Vec;
use libos_common::Error;
use sha2::{Digest, Sha256};

pub const FILE_NAME_MAX: usize = abi::storage_channel::STORAGE_CHANNEL_FILE_NAME_MAX_V1;
const JOURNAL_COMPACTION_DOMAIN_V1: &[u8] = b"kagiroi.storage.journal_compaction.v1\0";

/// Typed outcomes that are never reported as a normal save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStoreError {
    ReaderStaleGeneration,
    ReaderInvalidProgram,
    #[cfg(any(test, feature = "reader-restart"))]
    ReaderNotReady,
    InvalidName,
    ContentTooLarge,
    /// Data lane or snapshot budget is exhausted; no device effect happened.
    CapacityExhausted,
    /// The heap cannot hold the next generation; no device effect happened.
    OutOfMemory,
    /// A device write or flush failed before the commit point.
    NotCommitted(Error),
    NotFound,
    CorruptionDigestMismatch,
    /// Plane selection failed closed at boot; no snapshot may be written.
    SnapshotQuarantined,
    Device(Error),
}

/// Returned only after the second flush completed successfully.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSaveReceiptV1 {
    pub record: StorageFileRecordV1,
    pub journal_record_hash: [u8; 32],
    pub receipt_digest: [u8; 32],
    /// The save replaced the journal with its compacted form; carried commit
    /// witness/receipt/replay evidence bound to the discarded records is gone.
    pub compacted: bool,
}

/// Snapshot parts that a file save carries through unchanged.
#[derive(Clone, Copy, Debug, Default)]
pub struct SnapshotCarry {
    pub commit_witness: Option<StorageCommitWitnessV1>,
    pub commit_receipt: Option<StorageCommitReceiptV1>,
    pub quarantine_report: Option<StorageCorruptionReportV1>,
    pub replay_receipt: Option<StorageReplayReceiptV1>,
}

pub(super) fn validate_name(name: &[u8]) -> Result<(), FileStoreError> {
    if name.is_empty() || name.len() > FILE_NAME_MAX || name.contains(&0) {
        return Err(FileStoreError::InvalidName);
    }
    Ok(())
}

/// Lowest run of `blocks` free blocks of the data lane that no record of
/// either table uses. Allocates nothing: the tables are bounded by one plane,
/// so comparing every candidate with every record stays small.
fn free_extent(in_use: [&[StorageFileRecordV1]; 2], blocks: u64) -> Option<u64> {
    let lane_end = FILE_DATA_START_LBA + FILE_DATA_BLOCKS;
    if blocks == 0 {
        return Some(FILE_DATA_START_LBA);
    }
    let extents = || {
        in_use
            .into_iter()
            .flatten()
            .filter(|record| record.block_count > 0)
            .map(|record| {
                let end = record.data_lba + u64::from(record.block_count);
                (record.data_lba, end)
            })
    };
    // A lowest free run starts at the lane start or where a used one ends.
    core::iter::once(FILE_DATA_START_LBA)
        .chain(extents().map(|(_, end)| end))
        .filter(|start| {
            start.checked_add(blocks).is_some_and(|end| end <= lane_end)
                && extents().all(|(used, end)| end <= *start || start + blocks <= used)
        })
        .min()
}

pub fn find_file<'a>(
    files: &'a [StorageFileRecordV1],
    namespace_id: u32,
    name: &[u8],
) -> Option<&'a StorageFileRecordV1> {
    let name_digest = file_name_digest(namespace_id, name);
    files
        .iter()
        .find(|record| record.namespace_id == namespace_id && record.name_digest == name_digest)
}

/// Compacted journal for `files`: one JOURNAL_COMPACTED record binding the
/// discarded chain (root hash, record count, namespace, epoch), then one
/// FILE_COMMIT per live file in table order. `CapacityExhausted` when there is nothing to
/// compact or a file belongs to another chain.
fn compact_journal(
    journal: &mut StorageJournal,
    base: &[StorageJournalRecordV1],
    files: &[StorageFileRecordV1],
) -> Result<(), FileStoreError> {
    let last = base.last().ok_or(FileStoreError::CapacityExhausted)?;
    let (namespace_id, journal_epoch) = (last.namespace_id, last.journal_epoch);
    if files.iter().any(|file| file.namespace_id != namespace_id) {
        return Err(FileStoreError::CapacityExhausted);
    }
    let base_count = base.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(JOURNAL_COMPACTION_DOMAIN_V1);
    hasher.update(namespace_id.to_le_bytes());
    hasher.update(journal_epoch.to_le_bytes());
    hasher.update(base_count.to_le_bytes());
    hasher.update(last.record_hash);
    journal.remove_chain(namespace_id, journal_epoch);
    journal
        .try_reserve(namespace_id, journal_epoch, 1 + files.len())
        .map_err(|_| FileStoreError::OutOfMemory)?;
    journal.append(
        namespace_id,
        journal_epoch,
        STORAGE_JOURNAL_RECORD_JOURNAL_COMPACTED,
        base_count,
        0,
        finalize(hasher),
    );
    for file in files {
        journal.append(
            namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_FILE_COMMIT,
            0,
            file.revision,
            file.digest(),
        );
    }
    Ok(())
}

/// Encoded snapshot for the next plane. When the full journal no longer fits
/// the plane budget, the journal is compacted (bounded: one record plus one
/// per live file) and journal-bound carried evidence is dropped; if even that
/// does not fit, the result is a typed capacity error. No device effect.
pub(crate) struct PreparedSnapshot {
    pub encoded: Vec<u8>,
    pub journal: StorageJournal,
    pub compacted: bool,
}

pub(crate) fn prepare_snapshot(
    mut journal: StorageJournal,
    base_for_compaction: &[StorageJournalRecordV1],
    files: &[StorageFileRecordV1],
    carry: SnapshotCarry,
    location: crate::storage_core::authority_snapshot::SnapshotLocation,
    namespace_id: u32,
    journal_epoch: u64,
) -> Result<PreparedSnapshot, FileStoreError> {
    let encode = |journal: &StorageJournal, carry: &SnapshotCarry| {
        SnapshotParts::new(
            journal.records_for(namespace_id, journal_epoch),
            *carry,
            files,
            location,
        )
        .encode_recoverable()
    };
    let refused = |error: AuthoritySnapshotError| match error {
        AuthoritySnapshotError::TooLarge => FileStoreError::CapacityExhausted,
        AuthoritySnapshotError::OutOfMemory => FileStoreError::OutOfMemory,
        _ => FileStoreError::Device(Error::IOError),
    };
    match encode(&journal, &carry) {
        Ok(encoded) => {
            return Ok(PreparedSnapshot {
                encoded,
                journal,
                compacted: false,
            });
        }
        Err(AuthoritySnapshotError::TooLarge) => {}
        Err(error) => return Err(refused(error)),
    }
    compact_journal(&mut journal, base_for_compaction, files)?;
    // Commit witness/receipt/replay are bound to discarded journal records;
    // only the standalone quarantine report survives compaction.
    let carry = SnapshotCarry {
        quarantine_report: carry.quarantine_report,
        ..SnapshotCarry::default()
    };
    match encode(&journal, &carry) {
        Ok(encoded) => Ok(PreparedSnapshot {
            encoded,
            journal,
            compacted: true,
        }),
        Err(error) => Err(refused(error)),
    }
}

/// Save `content` under `name`. The in-memory journal and file tables change
/// only after the second flush returned success.
///
/// The data goes to blocks used neither by the committed table `files` nor by
/// `fallback_files`, the table of the other readable plane, so a stop at any
/// point leaves every file of both planes readable. When the lane has no room
/// for that, only the committed table is excluded: the plane that this save
/// replaces may then lose a file's content, the committed one never does.
#[allow(clippy::too_many_arguments)]
pub fn save_file(
    io: &mut dyn BlockIo,
    journal: &mut StorageJournal,
    files: &mut Vec<StorageFileRecordV1>,
    fallback_files: &mut Vec<StorageFileRecordV1>,
    snapshot_state: &mut SnapshotState,
    carry: SnapshotCarry,
    namespace_id: u32,
    journal_epoch: u64,
    seq_no: u64,
    token: u64,
    name: &[u8],
    content: &[u8],
) -> Result<FileSaveReceiptV1, FileStoreError> {
    validate_name(name)?;
    // The plane not holding the committed generation; quarantine stops here
    // before any device effect.
    let location = snapshot_state
        .next_location()
        .map_err(|_| FileStoreError::SnapshotQuarantined)?;
    let byte_len = u32::try_from(content.len()).map_err(|_| FileStoreError::ContentTooLarge)?;
    let block_count = content.len().div_ceil(FILE_BLOCK_BYTES);
    let block_count_u32 =
        u32::try_from(block_count).map_err(|_| FileStoreError::ContentTooLarge)?;
    let name_digest = file_name_digest(namespace_id, name);
    let data_lba = free_extent([files, fallback_files], block_count as u64)
        .or_else(|| free_extent([files, &[]], block_count as u64))
        .ok_or(FileStoreError::CapacityExhausted)?;
    let revision = files
        .iter()
        .find(|record| record.namespace_id == namespace_id && record.name_digest == name_digest)
        .map(|record| record.revision + 1)
        .unwrap_or(1);
    let record = StorageFileRecordV1 {
        version: STORAGE_FILE_RECORD_VERSION_V1,
        namespace_id,
        data_lba,
        block_count: block_count_u32,
        byte_len,
        revision,
        name_digest,
        payload_digest: file_payload_digest(content),
    };

    // Build and encode the candidate snapshot before any device effect, so a
    // full snapshot budget is a typed capacity result with zero writes.
    // So is a full heap: everything the save needs is allocated here.
    let mut candidate_journal = journal
        .try_clone_with_room(namespace_id, journal_epoch, 1)
        .map_err(|_| FileStoreError::OutOfMemory)?;
    candidate_journal.append(
        namespace_id,
        journal_epoch,
        STORAGE_JOURNAL_RECORD_FILE_COMMIT,
        seq_no,
        token,
        record.digest(),
    );
    let mut candidate_files = try_copy(files, 1).map_err(|_| FileStoreError::OutOfMemory)?;
    candidate_files
        .retain(|old| !(old.namespace_id == namespace_id && old.name_digest == name_digest));
    candidate_files.push(record);
    let prepared = prepare_snapshot(
        candidate_journal,
        journal.records_for(namespace_id, journal_epoch),
        &candidate_files,
        carry,
        location,
        namespace_id,
        journal_epoch,
    )?;
    // The saved file's FILE_COMMIT is the last record in either form.
    let journal_record_hash = prepared
        .journal
        .records_for(namespace_id, journal_epoch)
        .last()
        .map(|last| last.record_hash)
        .ok_or(FileStoreError::Device(Error::IOError))?;
    let encoded = prepared.encoded;
    let mut padded =
        try_zeroed(block_count * FILE_BLOCK_BYTES).map_err(|_| FileStoreError::OutOfMemory)?;
    padded[..content.len()].copy_from_slice(content);

    let disk_result = (|| {
        // 1) data blocks -> FLUSH #1
        if block_count > 0 {
            io.write_blocks(data_lba, block_count_u32, &padded)?;
        }
        io.flush()?;
        // 2) snapshot payload chunks, header chunk last -> FLUSH #2
        write_authority_snapshot_plane(io, &encoded)?;
        io.flush()
    })();
    if let Err(error) = disk_result {
        // A failed device operation can leave bytes durable. Keep the last
        // acknowledged generation and require plane selection before more writes.
        snapshot_state.quarantined = true;
        return Err(FileStoreError::NotCommitted(error));
    }

    // Commit point: the device acknowledged both flushes. Until here the
    // other plane still held the previous committed generation.
    *journal = prepared.journal;
    *fallback_files = core::mem::replace(files, candidate_files);
    snapshot_state.current = Some(location);
    Ok(FileSaveReceiptV1 {
        record,
        journal_record_hash,
        receipt_digest: record.save_receipt_digest(&journal_record_hash),
        compacted: prepared.compacted,
    })
}

/// Read and verify the committed content of `name`.
pub fn load_file(
    io: &mut dyn BlockIo,
    files: &[StorageFileRecordV1],
    namespace_id: u32,
    name: &[u8],
) -> Result<Vec<u8>, FileStoreError> {
    validate_name(name)?;
    let record = find_file(files, namespace_id, name).ok_or(FileStoreError::NotFound)?;
    load_record(io, record)
}

pub(super) fn load_record(
    io: &mut dyn BlockIo,
    record: &StorageFileRecordV1,
) -> Result<Vec<u8>, FileStoreError> {
    if !record.valid() {
        return Err(FileStoreError::CorruptionDigestMismatch);
    }
    let mut content = if record.block_count == 0 {
        Vec::new()
    } else {
        io.read_blocks(record.data_lba, record.block_count)
            .map_err(FileStoreError::Device)?
    };
    if content.len() < record.byte_len as usize {
        return Err(FileStoreError::CorruptionDigestMismatch);
    }
    content.truncate(record.byte_len as usize);
    if file_payload_digest(&content) != record.payload_digest {
        return Err(FileStoreError::CorruptionDigestMismatch);
    }
    Ok(content)
}

fn finalize(hasher: Sha256) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&hasher.finalize());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StorageOs;
    use crate::storage_core::authority_snapshot::{
        AuthoritySnapshotSource, SnapshotLocation, SnapshotPlane, SnapshotSelectError,
        SnapshotSelection, StorageAuthoritySnapshot, read_authority_snapshot_plane,
        select_authority_snapshot,
    };
    use crate::storage_core::runtime::{HEAP_SIZE, test_heap};
    use alloc::collections::BTreeMap;

    const NS: u32 = 0;
    const EPOCH: u64 = 1;

    include!("file_store_restart_tests.rs");
    include!("receipt_tests.rs");

    #[derive(Clone, Copy, Debug)]
    enum Survivors {
        Prefix(usize),
        Suffix(usize),
    }

    const SURVIVOR_CASES: [Survivors; 5] = [
        Survivors::Prefix(0),
        Survivors::Prefix(1),
        Survivors::Prefix(usize::MAX),
        Survivors::Suffix(1),
        Survivors::Suffix(2),
    ];

    /// Volatile write cache over a durable image. `crash()` models power loss:
    /// unflushed writes are lost, or only an exact prefix of them survives.
    #[derive(Clone, Default)]
    struct FaultDisk {
        durable: BTreeMap<u64, [u8; FILE_BLOCK_BYTES]>,
        volatile: Vec<(u64, [u8; FILE_BLOCK_BYTES])>,
        writes: usize,
        flushes: usize,
        transfer_limits: Option<(u32, u32)>,
        /// Stop (fail, then crash) at this 1-based device operation.
        stop_at_op: Option<usize>,
        ops: usize,
        stopped: bool,
    }

    impl FaultDisk {
        fn step(&mut self) -> Result<(), Error> {
            if self.stopped {
                return Err(Error::IOError);
            }
            self.ops += 1;
            if self.stop_at_op == Some(self.ops) {
                self.stopped = true;
                return Err(Error::IOError);
            }
            Ok(())
        }

        fn block(&self, lba: u64) -> [u8; FILE_BLOCK_BYTES] {
            self.volatile
                .iter()
                .rev()
                .find(|(at, _)| *at == lba)
                .map(|(_, data)| *data)
                .or_else(|| self.durable.get(&lba).copied())
                .unwrap_or([0; FILE_BLOCK_BYTES])
        }

        /// Power loss. `Survivors::Prefix(n)` keeps the first `n` unflushed
        /// block writes; `Survivors::Suffix(n)` keeps only the last `n`
        /// (a device cache that reordered writes before the barrier).
        fn crash(&self, survivors: Survivors) -> FaultDisk {
            let mut next = FaultDisk {
                durable: self.durable.clone(),
                ..FaultDisk::default()
            };
            let kept: Vec<(u64, [u8; FILE_BLOCK_BYTES])> = match survivors {
                Survivors::Prefix(n) => self.volatile.iter().take(n).copied().collect(),
                Survivors::Suffix(n) => {
                    let skip = self.volatile.len().saturating_sub(n);
                    self.volatile.iter().skip(skip).copied().collect()
                }
            };
            for (lba, data) in kept {
                next.durable.insert(lba, data);
            }
            next
        }
    }

    impl BlockIo for FaultDisk {
        fn max_read_blocks(&self) -> u32 {
            self.transfer_limits.unwrap_or((8, 8)).0
        }

        fn max_write_blocks(&self) -> u32 {
            self.transfer_limits.unwrap_or((8, 8)).1
        }

        fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>, Error> {
            self.step()?;
            if let Some((limit, _)) = self.transfer_limits {
                assert!(blocks <= limit);
            }
            // The guest's read returns a copy from its heap.
            let mut out = Vec::new();
            out.try_reserve_exact(blocks as usize * FILE_BLOCK_BYTES)
                .map_err(|_| Error::IOError)?;
            for index in 0..blocks as u64 {
                out.extend_from_slice(&self.block(lba + index));
            }
            Ok(out)
        }

        fn write_source(
            &mut self,
            lba: u64,
            blocks: u32,
            source: super::super::block_io::BlockWrite<'_>,
        ) -> Result<(), Error> {
            self.step()?;
            if let Some((_, limit)) = self.transfer_limits {
                assert!(blocks <= limit);
            }
            test_heap::outside(|| {
                let mut data = alloc::vec![0; blocks as usize * FILE_BLOCK_BYTES];
                source.copy_into(&mut data)?;
                for (index, chunk) in data.chunks_exact(FILE_BLOCK_BYTES).enumerate() {
                    let mut block = [0u8; FILE_BLOCK_BYTES];
                    block.copy_from_slice(chunk);
                    self.volatile.push((lba + index as u64, block));
                }
                self.writes += 1;
                Ok(())
            })
        }

        fn flush(&mut self) -> Result<(), Error> {
            self.step()?;
            test_heap::outside(|| {
                for (lba, data) in self.volatile.drain(..) {
                    self.durable.insert(lba, data);
                }
            });
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn build_extent_flushes_and_verifies_cold_without_modifying_its_input() {
        use super::super::build_volume::transfer;
        use abi::storage::build_volume::{BuildVolume, HEADER_LBA, INPUT_LBA, OUTPUT_LBA, SECTOR};
        use sha2::{Digest, Sha256};

        let input: Vec<u8> = (0..8193).map(|i| (i % 251) as u8).collect();
        let volume = BuildVolume {
            name: *b"0123456789abcdef0123456789abcdef",
            bytes: input.len() as u64,
            digest: Sha256::digest(&input).into(),
        };
        let mut disk = FaultDisk::default();
        disk.durable.insert(HEADER_LBA, volume.encode());
        for (index, bytes) in input.chunks(SECTOR).enumerate() {
            let mut sector = [0; SECTOR];
            sector[..bytes.len()].copy_from_slice(bytes);
            disk.durable.insert(INPUT_LBA + index as u64, sector);
        }
        let original = disk.durable.clone();
        let digest = volume.digest_text();
        // 17 sectors, including a one-byte tail. Verification uses only
        // the read limit, even on a device that offers no writable window.
        for (limits, writes) in [((128, 128), 1), ((3, 16), 6), ((128, 2), 9)] {
            let mut wide = disk.clone();
            wide.transfer_limits = Some(limits);
            transfer(&mut wide, &volume.name, &digest, true).unwrap();
            assert_eq!(
                (wide.writes, wide.ops, wide.flushes),
                (writes, 2 + 2 * writes, 1)
            );
            let mut cold = wide.crash(Survivors::Prefix(0));
            cold.transfer_limits = Some((128, 0));
            transfer(&mut cold, &volume.name, &digest, false).unwrap();
            assert_eq!((cold.ops, cold.writes, cold.flushes), (2, 0, 0));
            assert!(transfer(&mut cold, &volume.name, &digest, true).is_err());
            assert_eq!(cold.writes, 0);
        }
        assert!(transfer(&mut disk, &volume.name, &[b'f'; 64], true).is_err());
        assert!(transfer(&mut disk, &[b'a'; 32], &digest, true).is_err());
        assert!(transfer(&mut disk, &volume.name, &digest, false).is_err());
        assert_eq!(disk.writes, 0);

        let mut failed_flush = disk.clone();
        // One header read, three read/write pairs, then the only flush.
        failed_flush.stop_at_op = Some(failed_flush.ops + 8);
        assert!(matches!(
            transfer(&mut failed_flush, &volume.name, &digest, true),
            Err(FileStoreError::NotCommitted(_))
        ));
        assert_eq!(failed_flush.crash(Survivors::Prefix(0)).durable, original);
        transfer(&mut disk, &volume.name, &digest, true).unwrap();
        assert_eq!(disk.flushes, 1);
        let mut cold = disk.crash(Survivors::Prefix(0));
        transfer(&mut cold, &volume.name, &digest, false).unwrap();
        assert_eq!(cold.writes, 0);
        for (sector, bytes) in &original {
            assert_eq!(cold.durable.get(sector), Some(bytes));
        }
        cold.durable.get_mut(&(OUTPUT_LBA + 16)).unwrap()[0] ^= 1;
        assert!(matches!(
            transfer(&mut cold, &volume.name, &digest, false),
            Err(FileStoreError::CorruptionDigestMismatch)
        ));
        let mut damaged = volume.encode();
        damaged[112] = 1;
        assert!(BuildVolume::decode(&damaged, &volume.name).is_none());
        for bytes in [0, abi::storage::build_volume::EXTENT_BYTES + 1] {
            let invalid = BuildVolume { bytes, ..volume };
            assert!(BuildVolume::decode(&invalid.encode(), &invalid.name).is_none());
        }
    }

    #[test]
    fn bulk_build_volume_copy_and_cold_verify_use_the_device_window() {
        use super::super::build_volume::transfer;
        use abi::storage::build_volume::{BuildVolume, HEADER_LBA, INPUT_LBA, OUTPUT_LBA, SECTOR};
        use sha2::{Digest, Sha256};

        let bytes: Vec<_> = (0..128 * 1024 + 37).map(|i| (i % 251) as u8).collect();
        let volume = BuildVolume {
            name: *b"0123456789abcdef0123456789abcdef",
            bytes: bytes.len() as u64,
            digest: Sha256::digest(&bytes).into(),
        };
        let mut seed = FaultDisk::default();
        seed.durable.insert(HEADER_LBA, volume.encode());
        for (i, data) in bytes.chunks(SECTOR).enumerate() {
            let mut block = [0xa5; SECTOR];
            block[..data.len()].copy_from_slice(data);
            seed.durable.insert(INPUT_LBA + i as u64, block);
        }

        for (limit, batches) in [(8, 33), (128, 3), (256, 3)] {
            let mut disk = seed.clone();
            disk.transfer_limits = Some((limit, limit));
            transfer(&mut disk, &volume.name, &volume.digest_text(), true).unwrap();
            assert_eq!(
                (disk.ops, disk.writes, disk.flushes),
                (2 + 2 * batches, batches, 1)
            );
            let mut cold = disk.crash(Survivors::Prefix(0));
            cold.transfer_limits = Some((limit, 0));
            transfer(&mut cold, &volume.name, &volume.digest_text(), false).unwrap();
            assert_eq!(cold.ops, 1 + batches);
            for i in 0..bytes.len().div_ceil(SECTOR) as u64 {
                assert_eq!(cold.block(INPUT_LBA + i), seed.block(INPUT_LBA + i));
                assert_eq!(cold.block(OUTPUT_LBA + i), seed.block(INPUT_LBA + i));
            }
        }
    }

    fn save(
        storage: &mut StorageOs,
        disk: &mut FaultDisk,
        name: &[u8],
        content: &[u8],
    ) -> Result<FileSaveReceiptV1, FileStoreError> {
        let carry = storage.snapshot_carry(NS, EPOCH);
        test_heap::within(|| {
            save_file(
                disk,
                &mut storage.authority_journal,
                &mut storage.file_table,
                &mut storage.fallback_file_table,
                &mut storage.snapshot_state,
                carry,
                NS,
                EPOCH,
                7,
                9,
                name,
                content,
            )
        })
    }

    /// Reboot through the production decode + apply path.
    fn reboot(disk: &FaultDisk, survivors: Survivors) -> (StorageOs, FaultDisk) {
        let mut disk = disk.crash(survivors);
        let storage = test_heap::within(|| {
            let mut storage = StorageOs::default();
            let selection = select_authority_snapshot(&mut disk);
            storage.apply_snapshot_selection(selection);
            storage
        });
        (storage, disk)
    }

    fn device_ops_for_clean_save() -> usize {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        save(&mut storage, &mut disk, b"note.txt", b"hello kagiroi").unwrap();
        disk.ops
    }

    #[test]
    fn committed_file_survives_reboot_with_matching_digest() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let content = b"hello kagiroi \xe6\x97\xa5\xe6\x9c\xac";
        let receipt = save(&mut storage, &mut disk, b"note.txt", content).unwrap();
        assert_eq!(receipt.record.payload_digest, file_payload_digest(content));
        assert_eq!(disk.flushes, 2, "data flush and snapshot flush");
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(rebooted.file_table, alloc::vec![receipt.record]);
        let loaded = load_file(&mut disk, &rebooted.file_table, NS, b"note.txt").unwrap();
        assert_eq!(loaded, content);
        assert_eq!(file_payload_digest(&loaded), receipt.record.payload_digest);
    }

    #[test]
    fn named_file_remains_readable_after_a_reserved_block_request_is_refused() {
        use crate::storage_core::completion::CompletionReason;
        use crate::storage_core::request::StorageRequest;

        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let receipt = save(&mut storage, &mut disk, b"note.txt", b"original").unwrap();
        let snapshot = storage.snapshot_state;
        let records = storage.authority_journal.records().to_vec();
        let request = StorageRequest {
            slot: 0,
            seq_no: 8,
            opcode: abi::storage::StorageOpcode::Write,
            namespace_id: NS,
            lba: receipt.record.data_lba,
            block_count: 1,
            user_token: 9,
            file: None,
            payload: alloc::vec![0; FILE_BLOCK_BYTES],
        };
        assert_eq!(
            storage.dispatch_request(&request).unwrap_err().reason(),
            CompletionReason::ChannelRequestInvalid
        );
        assert_eq!(storage.snapshot_state, snapshot);
        assert_eq!(storage.file_table, [receipt.record]);
        assert_eq!(storage.authority_journal.records(), records);
        save(&mut storage, &mut disk, b"other.txt", b"second").unwrap();
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"note.txt").unwrap(),
            b"original"
        );
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"other.txt").unwrap(),
            b"second"
        );
    }

    #[test]
    fn rejected_block_namespace_does_not_poison_the_next_durable_file() {
        use crate::storage_core::completion::CompletionReason;
        use crate::storage_core::request::StorageRequest;

        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let request = StorageRequest {
            slot: 0,
            seq_no: 1,
            opcode: abi::storage::StorageOpcode::Read,
            namespace_id: 42,
            lba: 0,
            block_count: 1,
            user_token: 9,
            file: None,
            payload: Vec::new(),
        };
        let rejected = storage.dispatch_request(&request).unwrap_err();
        assert_eq!(
            rejected.reason(),
            CompletionReason::AuthorityUnknownNamespace
        );
        let refusal = storage.authority_journal.records_for(42, 0).to_vec();
        assert_eq!(refusal.len(), 1);
        let receipt = save(&mut storage, &mut disk, b"note.txt", b"keep me").unwrap();
        assert_eq!(storage.authority_journal.records_for(42, 0), refusal);
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(rebooted.file_table, [receipt.record]);
        assert_eq!(
            rebooted
                .authority_journal
                .records()
                .last()
                .unwrap()
                .record_hash,
            receipt.journal_record_hash
        );
        assert!(rebooted.authority_journal.records_for(42, 0).is_empty());
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"note.txt").unwrap(),
            b"keep me"
        );
    }

    #[test]
    fn unbound_existing_file_refuses_another_save_before_disk_io() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        save(&mut storage, &mut disk, b"first", b"committed").unwrap();
        let previous = storage.snapshot_state;
        let ops = disk.ops;
        storage.file_table[0].revision += 1;
        assert_eq!(
            save(&mut storage, &mut disk, b"second", b"candidate"),
            Err(FileStoreError::Device(Error::IOError))
        );
        assert_eq!(disk.ops, ops);
        assert_eq!(storage.snapshot_state, previous);
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"first").unwrap(),
            b"committed"
        );
    }

    #[test]
    fn every_stop_before_the_second_flush_is_not_a_save_and_never_reads_partial_data() {
        let total = device_ops_for_clean_save();
        for stop_at in 1..=total {
            for survivors in SURVIVOR_CASES {
                let mut storage = StorageOs::default();
                let mut disk = FaultDisk {
                    stop_at_op: Some(stop_at),
                    ..FaultDisk::default()
                };
                let result = save(&mut storage, &mut disk, b"note.txt", b"partial?");
                assert!(
                    matches!(result, Err(FileStoreError::NotCommitted(_))),
                    "stop at op {stop_at}: {result:?}"
                );
                assert!(storage.file_table.is_empty(), "no in-memory commit");
                assert!(storage.snapshot_state.quarantined, "stop at op {stop_at}");
                let (rebooted, mut disk) = reboot(&disk, survivors);
                // A non-acknowledged save may or may not survive, but only as
                // the complete digest-verified content; never partial data.
                match load_file(&mut disk, &rebooted.file_table, NS, b"note.txt") {
                    Err(FileStoreError::NotFound)
                    | Err(FileStoreError::CorruptionDigestMismatch) => {}
                    Ok(content) => assert_eq!(content, b"partial?", "stop {stop_at} {survivors:?}"),
                    Err(other) => panic!("unexpected {other:?}"),
                }
                if stop_at < total {
                    // Ops: data write, flush #1, snapshot header write, flush
                    // #2. Unless the stop hit flush #2, the snapshot header
                    // never reached the device and the file is not visible.
                    assert!(
                        find_file(&rebooted.file_table, NS, b"note.txt").is_none(),
                        "stop {stop_at} {survivors:?} exposed an uncommitted record"
                    );
                }
            }
        }
    }

    #[test]
    fn unknown_final_flush_blocks_new_writes_until_recovery_reselects_the_plane() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        save(&mut storage, &mut disk, b"note.txt", b"first").unwrap();
        let mut probe_disk = disk.clone();
        let mut probe = StorageOs::default();
        let selection = select_authority_snapshot(&mut probe_disk);
        probe.apply_snapshot_selection(selection);
        let before_save = probe_disk.ops;
        save(&mut probe, &mut probe_disk, b"note.txt", b"second").unwrap();
        disk.stop_at_op = Some(disk.ops + (probe_disk.ops - before_save));

        assert_eq!(
            save(&mut storage, &mut disk, b"note.txt", b"second"),
            Err(FileStoreError::NotCommitted(Error::IOError))
        );
        // The device responds again, but its cache may already have persisted
        // the new header. Reusing that plane or the new data LBA is unsafe.
        disk.stopped = false;
        let ops = disk.ops;
        assert_eq!(
            save(&mut storage, &mut disk, b"note.txt", b"third"),
            Err(FileStoreError::SnapshotQuarantined)
        );
        assert_eq!(disk.ops, ops);

        let (mut recovered, mut disk) = reboot(&disk, Survivors::Prefix(usize::MAX));
        assert_eq!(
            load_file(&mut disk, &recovered.file_table, NS, b"note.txt"),
            Ok(b"second".to_vec())
        );
        save(&mut recovered, &mut disk, b"note.txt", b"third").unwrap();
    }

    #[test]
    fn torn_snapshot_of_a_second_save_never_returns_wrong_content_for_the_first() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        save(&mut storage, &mut disk, b"a.txt", b"first").unwrap();
        let committed_ops = disk.ops;
        let second_total = {
            let mut probe_storage = StorageOs::default();
            let mut probe_disk = FaultDisk::default();
            save(&mut probe_storage, &mut probe_disk, b"a.txt", b"first").unwrap();
            let before = probe_disk.ops;
            save(&mut probe_storage, &mut probe_disk, b"b.txt", b"second").unwrap();
            probe_disk.ops - before
        };
        for stop_offset in 1..=second_total {
            for survivors in SURVIVOR_CASES {
                let mut storage2 = StorageOs::default();
                let mut disk2 = FaultDisk::default();
                save(&mut storage2, &mut disk2, b"a.txt", b"first").unwrap();
                disk2.stop_at_op = Some(committed_ops + stop_offset);
                assert!(save(&mut storage2, &mut disk2, b"b.txt", b"second").is_err());
                let (rebooted, mut disk3) = reboot(&disk2, survivors);
                // A/B planes: the committed first save stays readable
                // whatever happened to the second one.
                assert_eq!(
                    load_file(&mut disk3, &rebooted.file_table, NS, b"a.txt"),
                    Ok(b"first".to_vec()),
                    "stop {stop_offset} {survivors:?}"
                );
                match load_file(&mut disk3, &rebooted.file_table, NS, b"b.txt") {
                    Ok(content) => assert_eq!(content, b"second"),
                    Err(FileStoreError::NotFound) => {}
                    Err(other) => panic!("unexpected {other:?}"),
                }
                assert!(!rebooted.snapshot_state.quarantined);
            }
        }
        let _ = storage;
    }

    #[test]
    fn capacity_exhaustion_is_typed_before_any_device_effect() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        // Fill the data lane with one record covering every block.
        storage.file_table.push(StorageFileRecordV1 {
            version: STORAGE_FILE_RECORD_VERSION_V1,
            namespace_id: NS,
            data_lba: FILE_DATA_START_LBA,
            block_count: FILE_DATA_BLOCKS as u32,
            byte_len: (FILE_DATA_BLOCKS as usize * FILE_BLOCK_BYTES) as u32,
            revision: 1,
            name_digest: file_name_digest(NS, b"big.bin"),
            payload_digest: [1; 32],
        });
        let result = save(&mut storage, &mut disk, b"more.txt", b"x");
        assert_eq!(result, Err(FileStoreError::CapacityExhausted));
        assert_eq!(disk.ops, 0, "no device effect");
    }

    #[test]
    fn snapshot_budget_exhaustion_is_typed_before_any_device_effect() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let mut saved = 0usize;
        loop {
            let name = alloc::format!("f{saved}");
            match save(&mut storage, &mut disk, name.as_bytes(), b"") {
                Ok(_) => saved += 1,
                Err(FileStoreError::CapacityExhausted) => break,
                Err(other) => panic!("unexpected {other:?}"),
            }
            assert!(saved < 10_000);
        }
        let ops = disk.ops;
        assert_eq!(
            save(&mut storage, &mut disk, b"last", b""),
            Err(FileStoreError::CapacityExhausted)
        );
        assert_eq!(disk.ops, ops);
        assert!(saved > 0);
    }

    #[test]
    fn corrupted_content_after_commit_is_typed_not_returned() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let receipt = save(&mut storage, &mut disk, b"note.txt", b"intact").unwrap();
        let mut block = disk.block(receipt.record.data_lba);
        block[0] ^= 0xff;
        disk.durable.insert(receipt.record.data_lba, block);
        assert_eq!(
            load_file(&mut disk, &storage.file_table, NS, b"note.txt"),
            Err(FileStoreError::CorruptionDigestMismatch)
        );
    }

    #[test]
    fn invalid_names_are_rejected_without_device_effect() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        for name in [&b""[..], b"a\0b", &[b'x'; FILE_NAME_MAX + 1]] {
            assert_eq!(
                save(&mut storage, &mut disk, name, b"x"),
                Err(FileStoreError::InvalidName)
            );
        }
        assert_eq!(disk.ops, 0);
    }

    fn plane_block0(disk: &FaultDisk, plane: SnapshotPlane) -> [u8; FILE_BLOCK_BYTES] {
        disk.block(plane.start_lba())
    }

    fn corrupt(disk: &mut FaultDisk, lba: u64, offset: usize) {
        let mut block = disk.block(lba);
        block[offset] ^= 0x5a;
        disk.durable.insert(lba, block);
    }

    /// Two committed saves: generation 1 in plane A, generation 2 in plane B.
    fn two_generations() -> (StorageOs, FaultDisk) {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        save(&mut storage, &mut disk, b"a.txt", b"one").unwrap();
        save(&mut storage, &mut disk, b"a.txt", b"two").unwrap();
        assert_eq!(
            storage.snapshot_state.current,
            Some(SnapshotLocation {
                plane: SnapshotPlane::B,
                generation: 2
            })
        );
        (storage, disk)
    }

    #[test]
    fn generations_alternate_planes_and_never_overwrite_the_committed_plane() {
        let (mut storage, mut disk) = two_generations();
        let plane_b = plane_block0(&disk, SnapshotPlane::B);
        save(&mut storage, &mut disk, b"a.txt", b"three").unwrap();
        assert_eq!(
            storage
                .snapshot_state
                .current
                .map(|location| location.plane),
            Some(SnapshotPlane::A)
        );
        // Generation 3 went to plane A; plane B (generation 2) is untouched.
        assert_eq!(plane_block0(&disk, SnapshotPlane::B), plane_b);
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            rebooted
                .snapshot_state
                .current
                .map(|location| location.generation),
            Some(3)
        );
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"a.txt"),
            Ok(b"three".to_vec())
        );
    }

    #[test]
    fn overwrite_recovers_previous_version_until_final_flush_outcome_is_unknown() {
        let (_, committed) = two_generations();
        let ops_before = committed.ops;
        let next_total = {
            let (mut storage, mut disk) = two_generations();
            save(&mut storage, &mut disk, b"a.txt", b"three").unwrap();
            disk.ops - ops_before
        };
        for stop_offset in 1..=next_total {
            for survivors in SURVIVOR_CASES {
                let (mut storage, mut disk) = two_generations();
                disk.stop_at_op = Some(ops_before + stop_offset);
                assert!(save(&mut storage, &mut disk, b"a.txt", b"three").is_err());
                let (rebooted, mut disk) = reboot(&disk, survivors);
                let loaded = load_file(&mut disk, &rebooted.file_table, NS, b"a.txt")
                    .unwrap_or_else(|err| panic!("stop {stop_offset} {survivors:?}: {err:?}"));
                let recovered = loaded.as_slice();
                if stop_offset < next_total || matches!(survivors, Survivors::Prefix(0)) {
                    assert_eq!(recovered, b"two", "stop {stop_offset} {survivors:?}");
                } else if matches!(survivors, Survivors::Prefix(usize::MAX)) {
                    assert_eq!(recovered, b"three");
                } else {
                    assert!(
                        recovered == b"two" || recovered == b"three",
                        "stop {stop_offset} {survivors:?} read {loaded:?}"
                    );
                }
                assert!(!rebooted.snapshot_state.quarantined);
            }
        }
    }

    #[test]
    fn torn_header_or_payload_in_either_plane_rolls_back_to_the_other_generation() {
        let header_byte = 20; // total_len field
        let payload_byte =
            crate::storage_core::authority_snapshot::AUTHORITY_SNAPSHOT_HEADER_LEN + 3;
        for offset in [header_byte, payload_byte] {
            // Newer plane B torn -> older generation 1 in plane A.
            let (_, mut disk) = two_generations();
            corrupt(&mut disk, SnapshotPlane::B.start_lba(), offset);
            let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
            assert_eq!(
                rebooted.snapshot_state.current,
                Some(SnapshotLocation {
                    plane: SnapshotPlane::A,
                    generation: 1
                })
            );
            assert_eq!(
                load_file(&mut disk, &rebooted.file_table, NS, b"a.txt"),
                Ok(b"one".to_vec())
            );
            // Older plane A torn -> newer generation 2 in plane B.
            let (_, mut disk) = two_generations();
            corrupt(&mut disk, SnapshotPlane::A.start_lba(), offset);
            let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
            assert_eq!(
                rebooted
                    .snapshot_state
                    .current
                    .map(|location| location.generation),
                Some(2)
            );
            assert_eq!(
                load_file(&mut disk, &rebooted.file_table, NS, b"a.txt"),
                Ok(b"two".to_vec())
            );
        }
    }

    #[test]
    fn both_planes_bad_quarantine_further_writes_without_device_effect() {
        let (_, mut disk) = two_generations();
        corrupt(&mut disk, SnapshotPlane::A.start_lba(), 20);
        corrupt(&mut disk, SnapshotPlane::B.start_lba(), 20);
        let (mut rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert!(rebooted.snapshot_state.quarantined);
        assert!(rebooted.file_table.is_empty());
        assert_eq!(
            select_authority_snapshot(&mut disk).err(),
            Some(SnapshotSelectError::NoValidPlane)
        );
        let ops = disk.ops;
        assert_eq!(
            save(&mut rebooted, &mut disk, b"a.txt", b"new"),
            Err(FileStoreError::SnapshotQuarantined)
        );
        assert_eq!(disk.ops, ops, "no device effect after quarantine");
    }

    #[test]
    fn equal_or_non_adjacent_generations_fail_closed() {
        for (generation, expected) in [
            (1u64, SnapshotSelectError::GenerationAmbiguous),
            (7, SnapshotSelectError::GenerationGap),
        ] {
            let mut storage = StorageOs::default();
            let mut disk = FaultDisk::default();
            save(&mut storage, &mut disk, b"a.txt", b"one").unwrap();
            let bytes = read_authority_snapshot_plane(&mut disk, SnapshotPlane::A).unwrap();
            let forged =
                StorageAuthoritySnapshot::decode(&bytes, AuthoritySnapshotSource::DeviceBacked)
                    .unwrap()
                    .with_location(SnapshotLocation {
                        plane: SnapshotPlane::B,
                        generation,
                    })
                    .encode_for_device()
                    .unwrap();
            write_authority_snapshot_plane(&mut disk, &forged).unwrap();
            disk.flush().unwrap();
            assert_eq!(select_authority_snapshot(&mut disk).err(), Some(expected));
            let (rebooted, _) = reboot(&disk, Survivors::Prefix(0));
            assert!(rebooted.snapshot_state.quarantined);
            assert!(rebooted.file_table.is_empty());
        }
    }

    #[test]
    fn a_torn_first_write_with_an_empty_other_plane_is_uncommitted_not_quarantined() {
        let mut disk = FaultDisk::default();
        let mut garbage = [0u8; FILE_BLOCK_BYTES];
        garbage[..8].copy_from_slice(b"KGAUTH01");
        garbage[9] = 0x77;
        disk.durable.insert(SnapshotPlane::A.start_lba(), garbage);
        assert!(matches!(
            select_authority_snapshot(&mut disk),
            Ok(SnapshotSelection::UncommittedTornPlane)
        ));
        let (mut storage, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert!(!storage.snapshot_state.quarantined);
        save(&mut storage, &mut disk, b"a.txt", b"fresh").unwrap();
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"a.txt"),
            Ok(b"fresh".to_vec())
        );
    }

    const CYCLE_NAMES: [&[u8]; 3] = [b"a.md", b"b.md", b"c.md"];

    fn cycle_content(index: usize) -> Vec<u8> {
        alloc::format!("entry {index} {}", "x".repeat(index % 7)).into_bytes()
    }

    /// Save cycling over three names until a save compacts; returns that
    /// save's index.
    fn first_compacting_save() -> usize {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        for index in 0..2000 {
            let receipt = save(
                &mut storage,
                &mut disk,
                CYCLE_NAMES[index % 3],
                &cycle_content(index),
            )
            .unwrap();
            if receipt.compacted {
                return index;
            }
        }
        panic!("journal never compacted");
    }

    fn cycle_state(saves: usize) -> FaultDisk {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        for index in 0..saves {
            save(
                &mut storage,
                &mut disk,
                CYCLE_NAMES[index % 3],
                &cycle_content(index),
            )
            .unwrap();
        }
        disk
    }

    fn latest_before(saves: usize, name_index: usize) -> Vec<u8> {
        let last = (0..saves)
            .rev()
            .find(|index| index % 3 == name_index)
            .unwrap();
        cycle_content(last)
    }

    #[test]
    fn compaction_keeps_every_live_file_and_bounds_the_journal() {
        let compacting = first_compacting_save();
        assert!(compacting > 100, "compaction only at the plane budget");
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let foreign = storage.authority_journal.append(
            42,
            0,
            abi::storage::STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            1,
            9,
            [42; 32],
        );
        for index in 0..=compacting {
            let receipt = save(
                &mut storage,
                &mut disk,
                CYCLE_NAMES[index % 3],
                &cycle_content(index),
            )
            .unwrap();
            assert_eq!(receipt.compacted, index == compacting);
        }
        assert_eq!(storage.authority_journal.records_for(42, 0), [foreign]);
        let records = storage.authority_journal.records_for(NS, EPOCH);
        assert_eq!(records.len(), 1 + CYCLE_NAMES.len());
        assert_eq!(
            records[0].record_type,
            STORAGE_JOURNAL_RECORD_JOURNAL_COMPACTED
        );
        assert_eq!(records[0].storage_seq_no, compacting as u64);
        assert!(
            records[1..]
                .iter()
                .all(|record| record.record_type == STORAGE_JOURNAL_RECORD_FILE_COMMIT)
        );
        let (mut rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        for (name_index, name) in CYCLE_NAMES.iter().enumerate() {
            assert_eq!(
                load_file(&mut disk, &rebooted.file_table, NS, name),
                Ok(latest_before(compacting + 1, name_index))
            );
        }
        // Saving continues on the compacted journal.
        for index in compacting + 1..compacting + 6 {
            save(
                &mut rebooted,
                &mut disk,
                CYCLE_NAMES[index % 3],
                &cycle_content(index),
            )
            .unwrap();
        }
    }

    #[test]
    fn stop_anywhere_in_a_compacting_save_keeps_one_consistent_generation() {
        let compacting = first_compacting_save();
        let base = cycle_state(compacting);
        let total = {
            let (mut storage, mut disk) = reboot(&base, Survivors::Prefix(0));
            let before = disk.ops;
            let receipt = save(
                &mut storage,
                &mut disk,
                CYCLE_NAMES[compacting % 3],
                &cycle_content(compacting),
            )
            .unwrap();
            assert!(receipt.compacted);
            disk.ops - before
        };
        for stop_offset in 1..=total {
            for survivors in SURVIVOR_CASES {
                let (mut storage, mut disk) = reboot(&base, Survivors::Prefix(0));
                disk.stop_at_op = Some(disk.ops + stop_offset);
                assert!(
                    save(
                        &mut storage,
                        &mut disk,
                        CYCLE_NAMES[compacting % 3],
                        &cycle_content(compacting),
                    )
                    .is_err()
                );
                let (rebooted, mut disk) = reboot(&disk, survivors);
                assert!(!rebooted.snapshot_state.quarantined);
                for (name_index, name) in CYCLE_NAMES.iter().enumerate() {
                    let loaded = load_file(&mut disk, &rebooted.file_table, NS, name)
                        .unwrap_or_else(|err| {
                            panic!("stop {stop_offset} {survivors:?} {name:?}: {err:?}")
                        });
                    let previous = latest_before(compacting, name_index);
                    if name_index == compacting % 3 {
                        assert!(
                            loaded == previous || loaded == cycle_content(compacting),
                            "stop {stop_offset} {survivors:?}"
                        );
                    } else {
                        assert_eq!(loaded, previous, "stop {stop_offset} {survivors:?}");
                    }
                }
            }
        }
    }

    /// 4000 bytes, eight blocks, telling `index` apart in every block.
    fn eight_blocks(index: usize) -> Vec<u8> {
        (0..4000)
            .map(|at| (index as u8).wrapping_mul(31) ^ (index >> 8) as u8 ^ (at / 97) as u8)
            .collect()
    }

    fn extent_of(record: &StorageFileRecordV1) -> core::ops::Range<u64> {
        record.data_lba..record.data_lba + u64::from(record.block_count)
    }

    fn overlap(a: &StorageFileRecordV1, b: &StorageFileRecordV1) -> bool {
        let (a, b) = (extent_of(a), extent_of(b));
        a.start < b.end && b.start < a.end
    }

    /// The file tables of the planes that decode, read from the device bytes.
    fn tables_on_disk(disk: &FaultDisk) -> Vec<StorageFileRecordV1> {
        let mut disk = disk.crash(Survivors::Prefix(0));
        let mut records = Vec::new();
        for plane in [SnapshotPlane::A, SnapshotPlane::B] {
            let bytes = read_authority_snapshot_plane(&mut disk, plane).unwrap();
            let decoded =
                StorageAuthoritySnapshot::decode(&bytes, AuthoritySnapshotSource::DeviceBacked);
            records.extend(decoded.map(|snapshot| snapshot.files).unwrap_or_default());
        }
        records
    }

    #[test]
    fn free_extent_is_the_lowest_run_that_neither_table_uses() {
        let file = |start: u64, blocks: u32| StorageFileRecordV1 {
            version: STORAGE_FILE_RECORD_VERSION_V1,
            namespace_id: NS,
            data_lba: FILE_DATA_START_LBA + start,
            block_count: blocks,
            byte_len: blocks * FILE_BLOCK_BYTES as u32,
            revision: 1,
            name_digest: [start as u8; 32],
            payload_digest: [1; 32],
        };
        let at = |in_use: [&[StorageFileRecordV1]; 2], blocks| {
            free_extent(in_use, blocks).map(|lba| lba - FILE_DATA_START_LBA)
        };
        assert_eq!(at([&[], &[]], 8), Some(0));
        assert_eq!(at([&[], &[]], FILE_DATA_BLOCKS), Some(0));
        assert_eq!(at([&[], &[]], FILE_DATA_BLOCKS + 1), None);
        // A gap that is too small is skipped, one that fits exactly is used.
        let committed = [file(3, 4), file(9, 2)];
        assert_eq!(at([&committed, &[]], 3), Some(0));
        assert_eq!(at([&committed, &[]], 2), Some(0));
        assert_eq!(at([&committed, &[]], 4), Some(11));
        assert_eq!(at([&[file(0, 3), file(5, 1)], &[]], 2), Some(3));
        // Blocks of the other plane are taken too, and may overlap.
        assert_eq!(at([&committed, &[file(0, 4)]], 2), Some(7));
        assert_eq!(at([&committed, &[file(0, 4)]], 3), Some(11));
        // A file without blocks uses none and needs none.
        assert_eq!(at([&[file(0, 0)], &[]], 1), Some(0));
        let full = [file(0, FILE_DATA_BLOCKS as u32)];
        assert_eq!(at([&full, &[]], 1), None);
        assert_eq!(at([&full, &[]], 0), Some(0));
    }

    #[test]
    fn overwriting_one_file_never_wears_the_lane_out() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let mut used = alloc::collections::BTreeSet::new();
        // Eight blocks each: without reuse the 257th save has no room.
        for index in 0..1200 {
            let receipt = save(&mut storage, &mut disk, b"memo", &eight_blocks(index)).unwrap();
            assert_eq!(receipt.record.revision, index as u64 + 1);
            used.insert(receipt.record.data_lba);
            if index % 97 == 0 {
                (storage, disk) = reboot(&disk, Survivors::Prefix(0));
            }
        }
        assert_eq!(used.len(), 3, "the committed, fallback and next extents");
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"memo"),
            Ok(eight_blocks(1199))
        );
    }

    #[test]
    fn an_emptied_file_gives_its_blocks_to_the_next_one() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let all = alloc::vec![7u8; FILE_DATA_BLOCKS as usize * FILE_BLOCK_BYTES];
        save(&mut storage, &mut disk, b"big", &all).unwrap();
        let ops = disk.ops;
        assert_eq!(
            save(&mut storage, &mut disk, b"memo", b"x"),
            Err(FileStoreError::CapacityExhausted)
        );
        assert_eq!(disk.ops, ops, "no device effect");
        save(&mut storage, &mut disk, b"big", b"").unwrap();
        // The fallback plane still names every block; only the committed
        // table is excluded when nothing else is left.
        save(&mut storage, &mut disk, b"memo", b"x").unwrap();
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"memo"),
            Ok(b"x".to_vec())
        );
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, b"big"),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_save_writes_no_block_that_either_readable_plane_refers_to() {
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        for index in 0..240usize {
            if index % 23 == 22 {
                (storage, disk) = reboot(&disk, Survivors::Prefix(0));
            }
            let referenced = tables_on_disk(&disk);
            let size = (index * 709) % 4095;
            let receipt = save(
                &mut storage,
                &mut disk,
                alloc::format!("f{}", (index * 5) % 11).as_bytes(),
                &eight_blocks(index)[..size.min(4000)],
            )
            .unwrap();
            for old in &referenced {
                assert!(
                    !overlap(&receipt.record, old),
                    "save {index} reused {old:?}"
                );
            }
        }
    }

    #[test]
    fn stop_anywhere_in_a_save_onto_reused_blocks_keeps_the_old_or_the_new_content() {
        // Five generations: the next save lands on blocks used before.
        let base = {
            let mut storage = StorageOs::default();
            let mut disk = FaultDisk::default();
            for index in 0..5 {
                save(&mut storage, &mut disk, b"memo", &eight_blocks(index)).unwrap();
            }
            disk
        };
        let total = {
            let (mut storage, mut disk) = reboot(&base, Survivors::Prefix(0));
            let before = disk.ops;
            let receipt = save(&mut storage, &mut disk, b"memo", &eight_blocks(5)).unwrap();
            assert!(
                base.durable.contains_key(&receipt.record.data_lba),
                "the save must land on blocks that held an older version"
            );
            disk.ops - before
        };
        for stop_offset in 1..=total {
            for survivors in SURVIVOR_CASES {
                let (mut storage, mut disk) = reboot(&base, Survivors::Prefix(0));
                disk.stop_at_op = Some(disk.ops + stop_offset);
                assert!(save(&mut storage, &mut disk, b"memo", &eight_blocks(5)).is_err());
                let (rebooted, mut disk) = reboot(&disk, survivors);
                assert!(!rebooted.snapshot_state.quarantined);
                let loaded = load_file(&mut disk, &rebooted.file_table, NS, b"memo").unwrap();
                assert!(
                    loaded == eight_blocks(4)
                        || (stop_offset == total && loaded == eight_blocks(5)),
                    "stop {stop_offset} {survivors:?}"
                );
            }
        }
    }

    #[test]
    fn the_older_plane_stays_whole_until_the_next_one_replaces_it() {
        for index in 2..6 {
            let mut storage = StorageOs::default();
            let mut disk = FaultDisk::default();
            for saved in 0..=index {
                save(&mut storage, &mut disk, b"memo", &eight_blocks(saved)).unwrap();
            }
            // The next save stops after its data reached the medium, and then
            // the committed plane turns out to be unreadable.
            disk.stop_at_op = Some(disk.ops + 3);
            assert!(save(&mut storage, &mut disk, b"memo", &eight_blocks(99)).is_err());
            let committed = storage.snapshot_state.current.unwrap();
            let mut disk = disk.crash(Survivors::Prefix(0));
            corrupt(&mut disk, committed.plane.start_lba(), 20);
            let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
            assert!(!rebooted.snapshot_state.quarantined);
            assert_eq!(
                load_file(&mut disk, &rebooted.file_table, NS, b"memo"),
                Ok(eight_blocks(index - 1)),
                "generation {} after {index} saves",
                committed.generation - 1
            );
        }
    }

    /// Over a thousand stopped overwrites on a lane with room for exactly one
    /// more version, on the guest's heap. Each pass stops one operation later
    /// until a save runs to its end, so every write and flush of a save is
    /// stopped, with one set of surviving writes per pass.
    #[test]
    fn a_thousand_stopped_overwrites_of_a_full_disk_never_lose_a_confirmed_version() {
        const NAMES: [&[u8]; 6] = [b"a", b"b", b"c", b"d", b"e", b"f"];
        test_heap::install(HEAP_SIZE / 16);
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let mut confirmed: Vec<Vec<u8>> = Vec::new();
        for (index, name) in NAMES.iter().enumerate() {
            confirmed.push(eight_blocks(index));
            save(&mut storage, &mut disk, name, &confirmed[index]).unwrap();
        }
        // The rest of the lane but one version, in files a guest heap can hold.
        let rest = (FILE_DATA_BLOCKS as usize - 8 * (NAMES.len() + 1)) * FILE_BLOCK_BYTES;
        let rest: Vec<u8> = (0..rest).map(|at| (at / 513) as u8).collect();
        let pieces: Vec<&[u8]> = rest.chunks(64 * FILE_BLOCK_BYTES).collect();
        for (index, piece) in pieces.iter().enumerate() {
            let name = alloc::format!("rest{index}");
            save(&mut storage, &mut disk, name.as_bytes(), piece).unwrap();
        }
        let used: u64 = storage
            .file_table
            .iter()
            .map(|file| u64::from(file.block_count))
            .sum();
        assert_eq!(used, FILE_DATA_BLOCKS - 8, "room for one more version");

        let (mut stopped, mut compacted, mut visible) = (0, 0, 0);
        let (mut offset, mut passes) = (1, 0);
        for round in 0..1200usize {
            let target = round % NAMES.len();
            let content = eight_blocks(1000 + round);
            let survivors = SURVIVOR_CASES[passes % SURVIVOR_CASES.len()];
            let generation = storage.snapshot_state.current.unwrap().generation;
            disk.stop_at_op = Some(disk.ops + offset);
            let result = save(&mut storage, &mut disk, NAMES[target], &content);
            let crashed = disk.stopped;
            (storage, disk) = reboot(&disk, survivors);
            assert!(!storage.snapshot_state.quarantined, "round {round}");
            let selected = storage.snapshot_state.current.unwrap().generation;
            match result {
                Ok(receipt) => {
                    assert!(!crashed && offset > 4, "data, flush, header, flush");
                    (offset, passes) = (1, passes + 1);
                    assert_eq!(selected, generation + 1, "round {round}");
                    compacted += usize::from(receipt.compacted);
                    confirmed[target] = content.clone();
                }
                Err(FileStoreError::NotCommitted(_)) => {
                    stopped += 1;
                    offset += 1;
                    if selected == generation + 1 {
                        // Not acknowledged, but complete on the medium.
                        visible += 1;
                        confirmed[target] = content.clone();
                    } else {
                        assert_eq!(selected, generation, "round {round}");
                    }
                }
                Err(other) => panic!("round {round}: {other:?}"),
            }
            for (name, expected) in NAMES.iter().zip(&confirmed) {
                let loaded = load_file(&mut disk, &storage.file_table, NS, name);
                assert_eq!(loaded.as_ref(), Ok(expected), "round {round} {survivors:?}");
            }
            assert_eq!(storage.file_table.len(), NAMES.len() + pieces.len());
            // Now the overwrite itself, so that every round is one.
            if crashed {
                let receipt = save(&mut storage, &mut disk, NAMES[target], &content).unwrap();
                compacted += usize::from(receipt.compacted);
                confirmed[target] = content;
            }
        }
        assert!(stopped > 1000, "stopped {stopped}");
        assert!(passes > 2 * SURVIVOR_CASES.len(), "passes {passes}");
        assert!(compacted >= 2, "compacted {compacted}");
        assert!(visible > 0, "a last flush that failed after the write");
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        for (index, piece) in pieces.iter().enumerate() {
            let name = alloc::format!("rest{index}");
            let loaded = load_file(&mut disk, &rebooted.file_table, NS, name.as_bytes());
            assert_eq!(loaded.as_deref(), Ok(*piece));
        }
    }

    /// The regression for the stop after roughly a hundred saves: on the
    /// guest's allocator and heap size the journal grows to the plane budget,
    /// is compacted and grows again, across reboots, and a quarter of the heap
    /// is never needed.
    #[test]
    fn saves_to_the_plane_budget_and_beyond_fit_the_guest_heap() {
        test_heap::install(HEAP_SIZE / 16);
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let mut compactions = 0;
        let mut settled = Vec::new();
        for index in 0..1500usize {
            let name = alloc::format!("note-{}", index % 64);
            let receipt = save(
                &mut storage,
                &mut disk,
                name.as_bytes(),
                &eight_blocks(index),
            );
            let receipt = receipt.unwrap_or_else(|err| panic!("save {index}: {err:?}"));
            if receipt.compacted {
                compactions += 1;
                settled.push(test_heap::used());
            }
            if index % 211 == 210 {
                drop(storage);
                (storage, disk) = reboot(&disk, Survivors::Prefix(0));
            }
        }
        assert!(compactions >= 3, "compactions {compactions}");
        assert!(
            settled
                .iter()
                .all(|used| used.abs_diff(settled[0]) < 64 * 1024),
            "the heap a compaction leaves behind must not creep: {settled:?}"
        );
        assert!(
            test_heap::peak() < HEAP_SIZE * 3 / 4,
            "peak {} of {HEAP_SIZE}",
            test_heap::peak()
        );
    }

    /// As many live files as one plane can describe: the largest tables and a
    /// compaction in nearly every save.
    #[test]
    fn the_largest_file_table_fits_the_guest_heap() {
        test_heap::install(HEAP_SIZE / 16);
        let mut storage = StorageOs::default();
        let mut disk = FaultDisk::default();
        let mut names = 0usize;
        loop {
            let name = alloc::format!("f{names}");
            match save(&mut storage, &mut disk, name.as_bytes(), b"x") {
                Ok(_) => names += 1,
                Err(FileStoreError::CapacityExhausted) => break,
                Err(other) => panic!("file {names}: {other:?}"),
            }
        }
        assert!(names > 250, "{names} files");
        for index in 0..40usize {
            let name = alloc::format!("f{}", (index * 67) % names);
            save(&mut storage, &mut disk, name.as_bytes(), b"overwritten").unwrap();
        }
        assert!(
            test_heap::peak() < HEAP_SIZE * 3 / 4,
            "peak {} of {HEAP_SIZE}",
            test_heap::peak()
        );
    }

    /// Whichever allocation of a save the heap refuses, the save answers with
    /// a typed failure before any device operation and changes nothing. An
    /// allocation that could only abort would end this test process.
    fn every_refused_allocation_is_a_typed_failure(base: &FaultDisk, name: &[u8], compacts: bool) {
        let (mut storage, mut disk) = reboot(base, Survivors::Prefix(0));
        let content = eight_blocks(4242);
        let records = storage.authority_journal.records().to_vec();
        let (table, fallback) = (
            storage.file_table.clone(),
            storage.fallback_file_table.clone(),
        );
        let state = storage.snapshot_state;
        let ops = disk.ops;
        let mut refused = 0;
        loop {
            let carry = storage.snapshot_carry(NS, EPOCH);
            let (reached, result) = test_heap::refusing(refused + 1, || {
                save_file(
                    &mut disk,
                    &mut storage.authority_journal,
                    &mut storage.file_table,
                    &mut storage.fallback_file_table,
                    &mut storage.snapshot_state,
                    carry,
                    NS,
                    EPOCH,
                    7,
                    9,
                    name,
                    &content,
                )
            });
            if !reached {
                assert_eq!(result.unwrap().compacted, compacts);
                break;
            }
            refused += 1;
            assert_eq!(
                result,
                Err(FileStoreError::OutOfMemory),
                "allocation {refused}"
            );
            assert_eq!(
                disk.ops, ops,
                "allocation {refused} came after a device effect"
            );
            assert_eq!(storage.authority_journal.records(), records);
            assert_eq!(storage.file_table, table);
            assert_eq!(storage.fallback_file_table, fallback);
            assert_eq!(storage.snapshot_state, state);
        }
        assert!(refused >= 6, "only {refused} allocations");
        let (rebooted, mut disk) = reboot(&disk, Survivors::Prefix(0));
        assert_eq!(
            load_file(&mut disk, &rebooted.file_table, NS, name),
            Ok(content)
        );
    }

    #[test]
    fn a_save_that_meets_a_full_heap_answers_and_changes_nothing() {
        test_heap::install(0);
        let base = {
            let mut storage = StorageOs::default();
            let mut disk = FaultDisk::default();
            for index in 0..4 {
                save(&mut storage, &mut disk, b"memo", &eight_blocks(index)).unwrap();
            }
            disk
        };
        every_refused_allocation_is_a_typed_failure(&base, b"memo", false);
        every_refused_allocation_is_a_typed_failure(&base, b"new", false);
        every_refused_allocation_is_a_typed_failure(&FaultDisk::default(), b"first", false);
    }

    #[test]
    fn a_compacting_save_that_meets_a_full_heap_answers_and_changes_nothing() {
        test_heap::install(0);
        let compacting = first_compacting_save();
        every_refused_allocation_is_a_typed_failure(
            &cycle_state(compacting),
            CYCLE_NAMES[compacting % 3],
            true,
        );
    }

    #[test]
    fn a_boot_or_a_load_that_meets_a_full_heap_never_returns_an_older_version() {
        test_heap::install(0);
        let (_, base) = two_generations();
        let mut refused = 0;
        loop {
            let mut disk = base.crash(Survivors::Prefix(0));
            let mut storage = StorageOs::default();
            let (reached, ()) = test_heap::refusing(refused + 1, || {
                let selection = select_authority_snapshot(&mut disk);
                storage.apply_snapshot_selection(selection);
            });
            if !reached {
                assert!(!storage.snapshot_state.quarantined);
                assert_eq!(
                    load_file(&mut disk, &storage.file_table, NS, b"a.txt"),
                    Ok(b"two".to_vec())
                );
                break;
            }
            refused += 1;
            // Writes stay closed for this boot; the older plane is not taken.
            assert!(storage.snapshot_state.quarantined, "allocation {refused}");
            assert_eq!(storage.snapshot_state.current, None);
            assert_eq!(
                save(&mut storage, &mut disk, b"a.txt", b"three"),
                Err(FileStoreError::SnapshotQuarantined)
            );
        }
        assert!(refused >= 6, "only {refused} allocations");
        let (storage, mut disk) = reboot(&base, Survivors::Prefix(0));
        let (reached, loaded) = test_heap::refusing(1, || {
            load_file(&mut disk, &storage.file_table, NS, b"a.txt")
        });
        assert!(reached);
        assert_eq!(loaded, Err(FileStoreError::Device(Error::IOError)));
    }

    #[test]
    fn file_record_codec_round_trips_and_rejects_misplacement() {
        let record = StorageFileRecordV1 {
            version: STORAGE_FILE_RECORD_VERSION_V1,
            namespace_id: NS,
            data_lba: FILE_DATA_START_LBA,
            block_count: 1,
            byte_len: 5,
            revision: 1,
            name_digest: [2; 32],
            payload_digest: [3; 32],
        };
        assert_eq!(StorageFileRecordV1::decode(&record.encode()), Some(record));
        let mut outside = record;
        outside.data_lba = FILE_DATA_START_LBA - 1;
        assert!(StorageFileRecordV1::decode(&outside.encode()).is_none());
        let mut wrong_blocks = record;
        wrong_blocks.block_count = 2;
        assert!(StorageFileRecordV1::decode(&wrong_blocks.encode()).is_none());
    }
}

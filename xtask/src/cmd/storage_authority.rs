use abi::storage::STORAGE_JOURNAL_RECORD_FILE_COMMIT;
use abi::storage::file_record::{
    AUTHORITY_SNAPSHOT_BLOCKS as STORAGE_AUTHORITY_SNAPSHOT_BLOCKS,
    AUTHORITY_SNAPSHOT_START_LBA as STORAGE_AUTHORITY_DISK_REGION_LBA, FILE_BLOCK_BYTES,
    STORAGE_FILE_RECORD_ENCODED_BYTES_V1, StorageFileRecordV1,
};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const STORAGE_AUTHORITY_DISK_SECTOR_BYTES: u64 = FILE_BLOCK_BYTES as u64;
pub const STORAGE_AUTHORITY_DISK_REGION_OFFSET: u64 =
    STORAGE_AUTHORITY_DISK_SECTOR_BYTES * STORAGE_AUTHORITY_DISK_REGION_LBA;
const STORAGE_AUTHORITY_SNAPSHOT_MAGIC: &[u8; 8] = b"KGAUTH01";
/// Version 2: two 64 KiB planes (A at the region LBA, B right after it),
/// nonzero generation at header offset 80, digest bound to plane LBA and
/// generation. Mirrors libraryOS/storageos core/authority_snapshot.rs.
const STORAGE_AUTHORITY_SNAPSHOT_VERSION: u32 = 2;
const STORAGE_AUTHORITY_SNAPSHOT_GENERATION_OFFSET: usize = 80;
const STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES: usize = 96;
const STORAGE_AUTHORITY_SNAPSHOT_BYTE_BUDGET: usize =
    STORAGE_AUTHORITY_SNAPSHOT_BLOCKS as usize * STORAGE_AUTHORITY_DISK_SECTOR_BYTES as usize;
const STORAGE_AUTHORITY_PLANE_B_LBA: u64 =
    STORAGE_AUTHORITY_DISK_REGION_LBA + STORAGE_AUTHORITY_SNAPSHOT_BLOCKS as u64;
const STORAGE_AUTHORITY_PLANE_LBAS: [u64; 2] = [
    STORAGE_AUTHORITY_DISK_REGION_LBA,
    STORAGE_AUTHORITY_PLANE_B_LBA,
];
const STORAGE_AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED: u32 = 1 << 0;
const STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS: u32 = 1 << 0;
const STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT: u32 = 1 << 1;
const STORAGE_AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT: u32 = 1 << 2;
const STORAGE_AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT: u32 = 1 << 3;
/// StorageOS named-file records (`StorageFileRecordV1`, 96 bytes each),
/// each bound by a FILE_COMMIT journal record.
const STORAGE_AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS: u32 = 1 << 4;
const STORAGE_AUTHORITY_SNAPSHOT_KNOWN_OPTIONAL_FLAGS: u32 =
    STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS
        | STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT
        | STORAGE_AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT
        | STORAGE_AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT
        | STORAGE_AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS;
const STORAGE_JOURNAL_RECORD_V1_BYTES: usize = 144;
const STORAGE_COMMIT_WITNESS_V1_BYTES: usize = 112;
const STORAGE_COMMIT_RECEIPT_V1_BYTES: usize = 96;
const STORAGE_REPLAY_RECEIPT_V1_BYTES: usize = 104;
const STORAGE_CORRUPTION_REPORT_V1_BYTES: usize = 104;
const STORAGE_JOURNAL_RECORD_VERSION_V1: u32 = 1;
const STORAGE_COMMIT_WITNESS_VERSION_V1: u32 = 1;
const STORAGE_COMMIT_RECEIPT_VERSION_V1: u32 = 1;
const STORAGE_REPLAY_RECEIPT_VERSION_V1: u32 = 1;
const STORAGE_COMPLETION_STATUS_OK: u16 = 0;
const STORAGE_REPLAY_STATUS_ACCEPTED: u16 = 0;

#[derive(Clone, Debug)]
struct StorageAuthorityDiskSnapshot {
    generation: u64,
    file_records: Vec<StorageFileRecordView>,
}

/// File metadata and its durable journal binding as observed on the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageFileRecordView {
    pub record: StorageFileRecordV1,
    pub save_receipt_digest: [u8; 32],
}

/// File records of the KGAUTH01 snapshot on `disk_image`. `Ok(None)` means
/// the snapshot region is still all zero (no StorageOS snapshot was written).
pub fn storage_file_records_from_disk_image(
    disk_image: &Path,
) -> Result<Option<Vec<StorageFileRecordView>>> {
    match select_storage_authority_disk_snapshot(disk_image)? {
        DiskSnapshotSelection::Selected(snapshot) => Ok(Some(snapshot.file_records)),
        DiskSnapshotSelection::Empty | DiskSnapshotSelection::UncommittedTornPlane => Ok(None),
    }
}

/// Install a deterministic diagnostic input on a fresh, zero-filled image.
/// The data lane is entirely occupied by one file of zero bytes. The fixture
/// carries no acceptance flag or live commit witness.
pub(crate) fn seed_full_storage_file_lane(disk: &mut fs::File) -> Result<()> {
    use abi::storage::file_record::{
        FILE_DATA_BLOCKS, FILE_DATA_START_LBA, STORAGE_FILE_RECORD_VERSION_V1,
    };
    use abi::storage_channel::{
        STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, file_name_digest, file_payload_digest,
    };
    use std::io::Write;

    let byte_len = (FILE_DATA_BLOCKS * STORAGE_AUTHORITY_DISK_SECTOR_BYTES) as u32;
    let record = StorageFileRecordV1 {
        version: STORAGE_FILE_RECORD_VERSION_V1,
        namespace_id: STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1,
        data_lba: FILE_DATA_START_LBA,
        block_count: FILE_DATA_BLOCKS as u32,
        byte_len,
        revision: 1,
        name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, b"capacity-fixture"),
        payload_digest: file_payload_digest(&vec![0; byte_len as usize]),
    };
    let mut journal = [0; STORAGE_JOURNAL_RECORD_V1_BYTES];
    journal[0..4].copy_from_slice(&STORAGE_JOURNAL_RECORD_VERSION_V1.to_le_bytes());
    journal[4..6].copy_from_slice(&STORAGE_JOURNAL_RECORD_FILE_COMMIT.to_le_bytes());
    journal[8..12].copy_from_slice(&record.namespace_id.to_le_bytes());
    journal[16..24].copy_from_slice(&1u64.to_le_bytes()); // primary journal epoch
    journal[24..32].copy_from_slice(&1u64.to_le_bytes()); // first journal record
    journal[80..112].copy_from_slice(&record.digest());
    let hash = digest_journal_record_bytes(&journal)?;
    journal[112..144].copy_from_slice(&hash);

    let mut payload = journal.to_vec();
    payload.extend_from_slice(&1u32.to_le_bytes()); // one file record
    payload.extend_from_slice(&record.encode());
    let header = encode_disk_snapshot_header(
        STORAGE_AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED,
        1,
        STORAGE_AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS,
        STORAGE_AUTHORITY_DISK_REGION_LBA,
        1,
        &payload,
    );
    disk.seek(SeekFrom::Start(STORAGE_AUTHORITY_DISK_REGION_OFFSET))?;
    disk.write_all(&header)?;
    disk.write_all(&payload)?;
    disk.sync_all()?;
    Ok(())
}

enum DiskSnapshotSelection {
    Empty,
    /// One plane empty, the other undecodable: no generation was committed.
    UncommittedTornPlane,
    Selected(StorageAuthorityDiskSnapshot),
}

/// Same fail-closed plane selection as StorageOS: the higher of two adjacent
/// generations; equal or non-adjacent generations, or two undecodable
/// planes, select nothing.
fn select_storage_authority_disk_snapshot(disk_image: &Path) -> Result<DiskSnapshotSelection> {
    let mut file =
        fs::File::open(disk_image).with_context(|| format!("open {}", disk_image.display()))?;
    let len = file
        .metadata()
        .with_context(|| format!("stat {}", disk_image.display()))?
        .len();
    let mut valid = Vec::new();
    let mut errors = Vec::new();
    for plane_lba in STORAGE_AUTHORITY_PLANE_LBAS {
        match read_storage_authority_plane(&mut file, len, plane_lba) {
            Ok(Some(snapshot)) => valid.push(snapshot),
            Ok(None) => {}
            Err(err) => errors.push(format!("plane_lba={plane_lba}: {err:#}")),
        }
    }
    match (valid.len(), errors.len()) {
        (0, 0) => Ok(DiskSnapshotSelection::Empty),
        (0, 1) => Ok(DiskSnapshotSelection::UncommittedTornPlane),
        (0, _) => bail!(
            "storage authority disk snapshot has no valid plane: {}",
            errors.join("; ")
        ),
        (1, _) => Ok(DiskSnapshotSelection::Selected(valid.remove(0))),
        _ => {
            let second = valid.remove(1);
            let first = valid.remove(0);
            if first.generation == second.generation {
                bail!(
                    "storage authority disk snapshot planes have the same generation {}",
                    first.generation
                );
            }
            if first.generation.abs_diff(second.generation) != 1 {
                bail!(
                    "storage authority disk snapshot plane generations are not adjacent: {} {}",
                    first.generation,
                    second.generation
                );
            }
            Ok(DiskSnapshotSelection::Selected(
                if first.generation > second.generation {
                    first
                } else {
                    second
                },
            ))
        }
    }
}

/// One plane: `Ok(None)` when its header bytes are all zero or beyond the
/// image end.
fn read_storage_authority_plane(
    file: &mut fs::File,
    len: u64,
    plane_lba: u64,
) -> Result<Option<StorageAuthorityDiskSnapshot>> {
    let plane_offset = plane_lba * STORAGE_AUTHORITY_DISK_SECTOR_BYTES;
    if len < plane_offset + STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES as u64 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(plane_offset))
        .with_context(|| format!("seek storage authority plane {plane_lba}"))?;
    let mut header = [0u8; STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES];
    file.read_exact(&mut header)
        .with_context(|| format!("read storage authority plane {plane_lba} header"))?;
    if header.iter().all(|byte| *byte == 0) {
        return Ok(None);
    }
    if &header[0..8] != STORAGE_AUTHORITY_SNAPSHOT_MAGIC {
        bail!("storage authority disk snapshot invalid magic");
    }
    let version = le_u32(&header, 8)?;
    if version != STORAGE_AUTHORITY_SNAPSHOT_VERSION {
        bail!("storage authority disk snapshot unsupported version: {version}");
    }
    let flags = le_u32(&header, 12)?;
    let total_len = le_u32(&header, 16)? as usize;
    let header_len = le_u32(&header, 20)? as usize;
    if header_len != STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES {
        bail!("storage authority disk snapshot invalid header_len: {header_len}");
    }
    if !(STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES..=STORAGE_AUTHORITY_SNAPSHOT_BYTE_BUDGET)
        .contains(&total_len)
    {
        bail!("storage authority disk snapshot invalid total_len: {total_len}");
    }
    let record_count = le_u32(&header, 24)? as usize;
    let optional_flags = le_u32(&header, 28)?;
    if optional_flags & !STORAGE_AUTHORITY_SNAPSHOT_KNOWN_OPTIONAL_FLAGS != 0 {
        bail!("storage authority disk snapshot unknown optional flags: {optional_flags:#x}");
    }
    let start_lba = le_u64(&header, 32)?;
    let byte_budget = le_u32(&header, 40)? as usize;
    if start_lba != plane_lba {
        bail!(
            "storage authority disk snapshot invalid start_lba: {start_lba} in plane {plane_lba}"
        );
    }
    if byte_budget != STORAGE_AUTHORITY_SNAPSHOT_BYTE_BUDGET {
        bail!("storage authority disk snapshot invalid byte_budget: {byte_budget}");
    }
    let generation = le_u64(&header, STORAGE_AUTHORITY_SNAPSHOT_GENERATION_OFFSET)?;
    if generation == 0 {
        bail!("storage authority disk snapshot generation must be nonzero");
    }
    let payload_len = total_len - STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES;
    let payload_end = plane_offset + total_len as u64;
    if len < payload_end {
        bail!(
            "storage authority disk snapshot truncated: len={} required_payload_end={}",
            len,
            payload_end
        );
    }
    let mut expected_digest = [0u8; 32];
    expected_digest.copy_from_slice(&header[48..80]);
    let mut payload = vec![0u8; payload_len];
    file.read_exact(&mut payload)
        .with_context(|| format!("read storage authority plane {plane_lba} payload"))?;
    let actual_digest = storage_authority_snapshot_digest(
        flags,
        record_count as u32,
        optional_flags,
        total_len as u32,
        plane_lba,
        generation,
        &payload,
    );
    if actual_digest != expected_digest {
        bail!("storage authority disk snapshot invalid digest");
    }
    let file_records =
        decode_storage_authority_snapshot_payload(record_count, optional_flags, &payload)?;
    Ok(Some(StorageAuthorityDiskSnapshot {
        generation,
        file_records,
    }))
}

fn decode_storage_authority_snapshot_payload(
    record_count: usize,
    optional_flags: u32,
    payload: &[u8],
) -> Result<Vec<StorageFileRecordView>> {
    if record_count > payload.len() / STORAGE_JOURNAL_RECORD_V1_BYTES {
        bail!(
            "storage authority disk snapshot truncated StorageJournalRecordV1: record_count={record_count} payload_len={}",
            payload.len()
        );
    }
    let mut offset = 0usize;
    let mut records = Vec::with_capacity(record_count);
    for index in 0..record_count {
        let record = take_snapshot_segment(
            payload,
            &mut offset,
            STORAGE_JOURNAL_RECORD_V1_BYTES,
            "StorageJournalRecordV1",
        )
        .with_context(|| format!("decode journal record {index}"))?;
        let version = le_u32(&record, 0)?;
        if version != STORAGE_JOURNAL_RECORD_VERSION_V1 {
            bail!("storage authority journal record {index} version must be 1");
        }
        records.push(record);
    }
    validate_raw_journal_records(&records)?;
    let commit_witness = if optional_flags & STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS != 0 {
        let witness = take_snapshot_segment(
            payload,
            &mut offset,
            STORAGE_COMMIT_WITNESS_V1_BYTES,
            "StorageCommitWitnessV1",
        )?;
        if le_u32(&witness, 0)? != STORAGE_COMMIT_WITNESS_VERSION_V1 {
            bail!("storage authority commit witness version must be 1");
        }
        Some(witness)
    } else {
        None
    };
    let commit_receipt = if optional_flags & STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT != 0 {
        let receipt = take_snapshot_segment(
            payload,
            &mut offset,
            STORAGE_COMMIT_RECEIPT_V1_BYTES,
            "StorageCommitReceiptV1",
        )?;
        if le_u32(&receipt, 0)? != STORAGE_COMMIT_RECEIPT_VERSION_V1 {
            bail!("storage authority commit receipt version must be 1");
        }
        if le_u16(&receipt, 4)? != STORAGE_COMPLETION_STATUS_OK {
            bail!("storage authority commit receipt status must be ok");
        }
        Some(receipt)
    } else {
        None
    };
    if optional_flags & STORAGE_AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT != 0 {
        take_snapshot_segment(
            payload,
            &mut offset,
            STORAGE_CORRUPTION_REPORT_V1_BYTES,
            "StorageCorruptionReportV1",
        )?;
    }
    if optional_flags & STORAGE_AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT != 0 {
        let receipt = take_snapshot_segment(
            payload,
            &mut offset,
            STORAGE_REPLAY_RECEIPT_V1_BYTES,
            "StorageReplayReceiptV1",
        )?;
        if le_u32(&receipt, 0)? != STORAGE_REPLAY_RECEIPT_VERSION_V1 {
            bail!("storage authority replay receipt version must be 1");
        }
        if le_u16(&receipt, 4)? != STORAGE_REPLAY_STATUS_ACCEPTED {
            bail!("storage authority replay receipt status must be accepted");
        }
    }
    let file_records = if optional_flags & STORAGE_AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS != 0 {
        let count_bytes = take_snapshot_segment(payload, &mut offset, 4, "file record count")?;
        let count = le_u32(&count_bytes, 0)? as usize;
        if count > (payload.len() - offset) / STORAGE_FILE_RECORD_ENCODED_BYTES_V1 {
            bail!("storage file record count exceeds snapshot payload");
        }
        let mut views: Vec<StorageFileRecordView> = Vec::with_capacity(count);
        for index in 0..count {
            let bytes = take_snapshot_segment(
                payload,
                &mut offset,
                STORAGE_FILE_RECORD_ENCODED_BYTES_V1,
                "StorageFileRecordV1",
            )
            .with_context(|| format!("decode file record {index}"))?;
            let file = StorageFileRecordV1::decode(&bytes)
                .with_context(|| format!("storage file record {index} shape invalid"))?;
            if views.iter().any(|view| {
                view.record.namespace_id == file.namespace_id
                    && view.record.name_digest == file.name_digest
            }) {
                bail!("storage file record {index} duplicates a name in its namespace");
            }
            let digest = file.digest();
            let bound = records.iter().rev().find(|commit| {
                le_u16(commit, 4).ok() == Some(STORAGE_JOURNAL_RECORD_FILE_COMMIT)
                    && le_u32(commit, 8).ok() == Some(file.namespace_id)
                    && commit.get(80..112) == Some(&digest[..])
            });
            let commit = bound.with_context(|| {
                format!("storage file record {index} is not bound by a FILE_COMMIT journal record")
            })?;
            views.push(StorageFileRecordView {
                record: file,
                save_receipt_digest: file.save_receipt_digest(&digest_at(commit, 112)?),
            });
        }
        views
    } else {
        Vec::new()
    };
    if offset != payload.len() {
        bail!(
            "storage authority disk snapshot payload has trailing bytes: {}",
            payload.len() - offset
        );
    }
    if let (Some(witness), Some(receipt)) = (commit_witness.as_ref(), commit_receipt.as_ref()) {
        validate_commit_witness_binding(witness, receipt)?;
    }
    Ok(file_records)
}

fn encode_disk_snapshot_header(
    flags: u32,
    record_count: u32,
    optional_flags: u32,
    plane_lba: u64,
    generation: u64,
    payload: &[u8],
) -> [u8; STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES] {
    let header_len = STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES as u32;
    let total_len = header_len + payload.len() as u32;
    let digest = storage_authority_snapshot_digest(
        flags,
        record_count,
        optional_flags,
        total_len,
        plane_lba,
        generation,
        payload,
    );
    let mut header = [0; STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES];
    header[0..8].copy_from_slice(STORAGE_AUTHORITY_SNAPSHOT_MAGIC);
    header[8..12].copy_from_slice(&STORAGE_AUTHORITY_SNAPSHOT_VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&flags.to_le_bytes());
    header[16..20].copy_from_slice(&total_len.to_le_bytes());
    header[20..24].copy_from_slice(&header_len.to_le_bytes());
    header[24..28].copy_from_slice(&record_count.to_le_bytes());
    header[28..32].copy_from_slice(&optional_flags.to_le_bytes());
    header[32..40].copy_from_slice(&plane_lba.to_le_bytes());
    header[40..44].copy_from_slice(&(STORAGE_AUTHORITY_SNAPSHOT_BYTE_BUDGET as u32).to_le_bytes());
    header[48..80].copy_from_slice(&digest);
    header[80..88].copy_from_slice(&generation.to_le_bytes());
    header
}

fn storage_authority_snapshot_digest(
    flags: u32,
    record_count: u32,
    optional_flags: u32,
    total_len: u32,
    plane_lba: u64,
    generation: u64,
    payload: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.authority.snapshot.v2");
    hasher.update(STORAGE_AUTHORITY_SNAPSHOT_MAGIC);
    hasher.update(STORAGE_AUTHORITY_SNAPSHOT_VERSION.to_le_bytes());
    hasher.update(flags.to_le_bytes());
    hasher.update(total_len.to_le_bytes());
    hasher.update((STORAGE_AUTHORITY_SNAPSHOT_HEADER_BYTES as u32).to_le_bytes());
    hasher.update(record_count.to_le_bytes());
    hasher.update(optional_flags.to_le_bytes());
    hasher.update(plane_lba.to_le_bytes());
    hasher.update((STORAGE_AUTHORITY_SNAPSHOT_BYTE_BUDGET as u32).to_le_bytes());
    hasher.update(generation.to_le_bytes());
    hasher.update(payload);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

fn validate_raw_journal_records(records: &[Vec<u8>]) -> Result<()> {
    let mut expected_prev = [0u8; 32];
    let mut expected_seq = 1u64;
    let mut namespace_epoch = None;
    for (index, record) in records.iter().enumerate() {
        if record.len() != STORAGE_JOURNAL_RECORD_V1_BYTES {
            bail!(
                "storage authority journal record {index} size must be {}",
                STORAGE_JOURNAL_RECORD_V1_BYTES
            );
        }
        let version = le_u32(record, 0)?;
        if version != STORAGE_JOURNAL_RECORD_VERSION_V1 {
            bail!("storage authority journal record {index} version must be 1");
        }
        let record_namespace_epoch = (le_u32(record, 8)?, le_u64(record, 16)?);
        if let Some(expected_namespace_epoch) = namespace_epoch {
            if record_namespace_epoch != expected_namespace_epoch {
                bail!("storage authority journal record {index} namespace epoch mismatch");
            }
        } else {
            namespace_epoch = Some(record_namespace_epoch);
        }
        let record_seq = le_u64(record, 24)?;
        if record_seq != expected_seq {
            bail!(
                "storage authority journal record {index} sequence gap: expected={} actual={}",
                expected_seq,
                record_seq
            );
        }
        let prev_record_hash = digest_at(record, 48)?;
        if prev_record_hash != expected_prev {
            bail!("storage authority journal record {index} previous hash mismatch");
        }
        let expected_hash = digest_journal_record_bytes(record)?;
        let record_hash = digest_at(record, 112)?;
        if record_hash != expected_hash {
            bail!("storage authority journal record {index} hash mismatch");
        }
        expected_prev = record_hash;
        expected_seq = expected_seq
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("storage authority journal record sequence overflow"))?;
    }
    Ok(())
}

fn validate_commit_witness_binding(witness: &[u8], receipt: &[u8]) -> Result<()> {
    if witness.len() != STORAGE_COMMIT_WITNESS_V1_BYTES {
        bail!(
            "storage authority commit witness size must be {}",
            STORAGE_COMMIT_WITNESS_V1_BYTES
        );
    }
    if receipt.len() != STORAGE_COMMIT_RECEIPT_V1_BYTES {
        bail!(
            "storage authority commit receipt size must be {}",
            STORAGE_COMMIT_RECEIPT_V1_BYTES
        );
    }
    if le_u32(witness, 0)? != STORAGE_COMMIT_WITNESS_VERSION_V1 {
        bail!("storage authority commit witness version must be 1");
    }
    if le_u32(receipt, 0)? != STORAGE_COMMIT_RECEIPT_VERSION_V1 {
        bail!("storage authority commit receipt version must be 1");
    }
    if le_u16(receipt, 4)? != STORAGE_COMPLETION_STATUS_OK {
        bail!("storage authority commit receipt status must be ok");
    }
    let witness_identity = (
        le_u32(witness, 8)?,
        le_u64(witness, 16)?,
        le_u64(witness, 24)?,
    );
    let receipt_identity = (
        le_u32(receipt, 8)?,
        le_u64(receipt, 16)?,
        le_u64(receipt, 24)?,
    );
    if receipt_identity != witness_identity {
        bail!("storage authority commit receipt identity does not match witness");
    }
    let expected_witness_digest = digest_commit_witness_bytes(witness)?;
    let receipt_witness_digest = digest_at(receipt, 32)?;
    if receipt_witness_digest != expected_witness_digest {
        bail!("storage authority commit receipt witness digest mismatch");
    }
    let witness_payload_digest = digest_at(witness, 80)?;
    let receipt_committed_digest = digest_at(receipt, 64)?;
    if receipt_committed_digest != witness_payload_digest {
        bail!("storage authority commit receipt committed digest mismatch");
    }
    Ok(())
}

fn digest_journal_record_bytes(record: &[u8]) -> Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.journal.record.v1");
    hasher.update(le_u32(record, 0)?.to_le_bytes());
    hasher.update(le_u16(record, 4)?.to_le_bytes());
    hasher.update(le_u16(record, 6)?.to_le_bytes());
    hasher.update(le_u32(record, 8)?.to_le_bytes());
    hasher.update(le_u64(record, 16)?.to_le_bytes());
    hasher.update(le_u64(record, 24)?.to_le_bytes());
    hasher.update(le_u64(record, 32)?.to_le_bytes());
    hasher.update(le_u64(record, 40)?.to_le_bytes());
    hasher.update(digest_at(record, 48)?);
    hasher.update(digest_at(record, 80)?);
    Ok(finalize_sha256(hasher))
}

fn digest_commit_witness_bytes(witness: &[u8]) -> Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(le_u32(witness, 0)?.to_le_bytes());
    hasher.update(le_u32(witness, 4)?.to_le_bytes());
    hasher.update(le_u32(witness, 8)?.to_le_bytes());
    hasher.update(le_u32(witness, 12)?.to_le_bytes());
    hasher.update(le_u64(witness, 16)?.to_le_bytes());
    hasher.update(le_u64(witness, 24)?.to_le_bytes());
    hasher.update(le_u64(witness, 32)?.to_le_bytes());
    hasher.update(le_u32(witness, 40)?.to_le_bytes());
    hasher.update(le_u32(witness, 44)?.to_le_bytes());
    hasher.update(digest_at(witness, 48)?);
    hasher.update(digest_at(witness, 80)?);
    Ok(finalize_sha256(hasher))
}

fn digest_at(bytes: &[u8], offset: usize) -> Result<[u8; 32]> {
    let end = offset
        .checked_add(32)
        .ok_or_else(|| anyhow::anyhow!("digest offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| anyhow::anyhow!("truncated digest at offset {offset}"))?;
    let mut out = [0u8; 32];
    out.copy_from_slice(slice);
    Ok(out)
}

fn finalize_sha256(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

fn take_snapshot_segment(
    payload: &[u8],
    offset: &mut usize,
    len: usize,
    type_name: &str,
) -> Result<Vec<u8>> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| anyhow::anyhow!("{type_name} offset overflow"))?;
    let segment = payload.get(*offset..end).ok_or_else(|| {
        anyhow::anyhow!(
            "storage authority disk snapshot truncated {type_name}: offset={} len={} payload_len={}",
            *offset,
            len,
            payload.len()
        )
    })?;
    *offset = end;
    Ok(segment.to_vec())
}

fn le_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| anyhow::anyhow!("u16 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| anyhow::anyhow!("truncated u16 at offset {offset}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| anyhow::anyhow!("u32 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| anyhow::anyhow!("truncated u32 at offset {offset}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn le_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| anyhow::anyhow!("u64 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| anyhow::anyhow!("truncated u64 at offset {offset}"))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_journal_record(record_seq: u64, prev_record_hash: [u8; 32]) -> Vec<u8> {
        let mut raw = vec![0u8; STORAGE_JOURNAL_RECORD_V1_BYTES];
        raw[0..4].copy_from_slice(&STORAGE_JOURNAL_RECORD_VERSION_V1.to_le_bytes());
        raw[4..6].copy_from_slice(&(1u16).to_le_bytes());
        raw[8..12].copy_from_slice(&(7u32).to_le_bytes());
        raw[16..24].copy_from_slice(&(3u64).to_le_bytes());
        raw[24..32].copy_from_slice(&record_seq.to_le_bytes());
        raw[32..40].copy_from_slice(&(10u64).to_le_bytes());
        raw[40..48].copy_from_slice(&(20u64).to_le_bytes());
        raw[48..80].copy_from_slice(&prev_record_hash);
        raw[80..112].copy_from_slice(&[record_seq as u8; 32]);
        let record_hash = digest_journal_record_bytes(&raw).expect("journal hash");
        raw[112..144].copy_from_slice(&record_hash);
        raw
    }

    #[test]
    fn named_file_snapshot_rejects_an_out_of_lane_record_and_duplicate_name() {
        let data_start = STORAGE_AUTHORITY_PLANE_B_LBA + STORAGE_AUTHORITY_SNAPSHOT_BLOCKS as u64;
        let parse = |lba: u64, count: u32| {
            let mut file = [0; STORAGE_FILE_RECORD_ENCODED_BYTES_V1];
            file[..4].copy_from_slice(&1u32.to_le_bytes());
            file[4..8].copy_from_slice(&7u32.to_le_bytes());
            file[8..16].copy_from_slice(&lba.to_le_bytes());
            file[16..20].copy_from_slice(&1u32.to_le_bytes());
            file[20..24].copy_from_slice(&9u32.to_le_bytes());
            file[24..32].copy_from_slice(&1u64.to_le_bytes());
            file[32..64].copy_from_slice(&[9; 32]);
            file[64..96].copy_from_slice(&[8; 32]);

            let mut hasher = Sha256::new();
            hasher.update(b"kagiroi.storage.file_record.v1\0");
            hasher.update(file);
            let mut journal = valid_journal_record(1, [0; 32]);
            journal[4..6].copy_from_slice(&STORAGE_JOURNAL_RECORD_FILE_COMMIT.to_le_bytes());
            journal[80..112].copy_from_slice(&hasher.finalize());
            let record_hash = digest_journal_record_bytes(&journal).unwrap();
            journal[112..144].copy_from_slice(&record_hash);
            let mut payload = journal;
            payload.extend_from_slice(&count.to_le_bytes());
            for _ in 0..count {
                payload.extend_from_slice(&file);
            }
            decode_storage_authority_snapshot_payload(
                1,
                STORAGE_AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS,
                &payload,
            )
        };
        let valid = parse(data_start, 1).unwrap();
        assert_eq!(valid.len(), 1);
        assert_eq!(
            hex::encode(valid[0].save_receipt_digest),
            "cae60a2a8ccadb8d7635d2ffab2b763fdc30cfca26e15cedcfc53978e4bd5d40"
        );
        assert!(parse(data_start - 1, 1).is_err());
        assert!(parse(u64::MAX, 1).is_err());
        assert!(parse(data_start, 2).is_err());
    }

    /// Journal record, commit witness and commit receipt which bind to each other.
    fn valid_payload() -> Vec<u8> {
        let mut witness = vec![0u8; STORAGE_COMMIT_WITNESS_V1_BYTES];
        witness[0..4].copy_from_slice(&STORAGE_COMMIT_WITNESS_VERSION_V1.to_le_bytes());
        witness[8..12].copy_from_slice(&7u32.to_le_bytes());
        witness[16..24].copy_from_slice(&10u64.to_le_bytes());
        witness[24..32].copy_from_slice(&20u64.to_le_bytes());
        witness[80..112].copy_from_slice(&[5; 32]);
        let mut receipt = vec![0u8; STORAGE_COMMIT_RECEIPT_V1_BYTES];
        receipt[0..4].copy_from_slice(&STORAGE_COMMIT_RECEIPT_VERSION_V1.to_le_bytes());
        receipt[8..32].copy_from_slice(&witness[8..32]);
        receipt[32..64].copy_from_slice(&digest_commit_witness_bytes(&witness).unwrap());
        receipt[64..96].copy_from_slice(&witness[80..112]);
        [valid_journal_record(1, [0; 32]), witness, receipt].concat()
    }

    fn write_plane(
        disk: &mut fs::File,
        plane_lba: u64,
        generation: u64,
        records: u32,
        plane: &[u8],
    ) {
        use std::io::Write;
        let header = encode_disk_snapshot_header(
            STORAGE_AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED,
            records,
            STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS
                | STORAGE_AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT,
            plane_lba,
            generation,
            plane,
        );
        disk.seek(SeekFrom::Start(
            plane_lba * STORAGE_AUTHORITY_DISK_SECTOR_BYTES,
        ))
        .unwrap();
        disk.write_all(&header).unwrap();
        disk.write_all(plane).unwrap();
    }

    fn flip(disk: &mut fs::File, plane_lba: u64, offset: u64) {
        use std::io::Write;
        let at = SeekFrom::Start(plane_lba * STORAGE_AUTHORITY_DISK_SECTOR_BYTES + offset);
        let mut byte = [0];
        disk.seek(at).unwrap();
        disk.read_exact(&mut byte).unwrap();
        disk.seek(at).unwrap();
        disk.write_all(&[byte[0] ^ 0xff]).unwrap();
    }

    #[test]
    fn disk_snapshot_reader_rejects_every_kind_of_damage() {
        const A: u64 = STORAGE_AUTHORITY_DISK_REGION_LBA;
        let read = |records: u32, payload: &[u8], damaged_byte: Option<u64>| {
            let mut disk = tempfile::tempfile().unwrap();
            disk.set_len((STORAGE_AUTHORITY_PLANE_B_LBA + 1) * STORAGE_AUTHORITY_DISK_SECTOR_BYTES)
                .unwrap();
            write_plane(&mut disk, A, 1, records, payload);
            if let Some(offset) = damaged_byte {
                flip(&mut disk, A, offset);
            }
            let len = disk.metadata().unwrap().len();
            read_storage_authority_plane(&mut disk, len, A)
        };
        let valid = valid_payload();
        assert_eq!(read(1, &valid, None).unwrap().unwrap().generation, 1);
        let receipt = STORAGE_JOURNAL_RECORD_V1_BYTES + STORAGE_COMMIT_WITNESS_V1_BYTES;
        let changed = |offset: usize| {
            let mut payload = valid.clone();
            payload[offset] ^= 0x55;
            payload
        };
        let mut sequence_gap = valid.clone();
        sequence_gap[..STORAGE_JOURNAL_RECORD_V1_BYTES]
            .copy_from_slice(&valid_journal_record(2, [0; 32]));
        for (records, payload, damaged_byte, expected) in [
            (1, valid.clone(), Some(0), "invalid magic"),
            (1, valid.clone(), Some(60), "invalid digest"),
            (1, valid.clone(), Some(96 + 3), "invalid digest"),
            (9, valid.clone(), None, "truncated StorageJournalRecordV1"),
            (1, changed(112), None, "hash mismatch"),
            (1, sequence_gap, None, "sequence gap"),
            (1, changed(receipt + 32), None, "witness digest mismatch"),
            (1, changed(receipt + 64), None, "committed digest mismatch"),
        ] {
            let error = format!("{:#}", read(records, &payload, damaged_byte).unwrap_err());
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn disk_snapshot_selection_takes_only_the_newer_of_two_adjacent_generations() {
        const A: u64 = STORAGE_AUTHORITY_DISK_REGION_LBA;
        const B: u64 = STORAGE_AUTHORITY_PLANE_B_LBA;
        // Each plane: LBA, generation, torn.
        let select = |planes: &[(u64, u64, bool)]| {
            let mut disk = tempfile::NamedTempFile::new().unwrap();
            let file = disk.as_file_mut();
            file.set_len((B + 1) * STORAGE_AUTHORITY_DISK_SECTOR_BYTES)
                .unwrap();
            for &(lba, generation, torn) in planes {
                write_plane(file, lba, generation, 1, &valid_payload());
                if torn {
                    flip(file, lba, 60);
                }
            }
            match select_storage_authority_disk_snapshot(disk.path()) {
                Ok(DiskSnapshotSelection::Selected(snapshot)) => snapshot.generation.to_string(),
                Ok(DiskSnapshotSelection::Empty) => "empty".into(),
                Ok(DiskSnapshotSelection::UncommittedTornPlane) => "uncommitted".into(),
                Err(error) => format!("{error:#}"),
            }
        };
        assert_eq!(select(&[]), "empty");
        assert_eq!(select(&[(A, 1, true)]), "uncommitted");
        assert_eq!(select(&[(A, 1, false), (B, 2, false)]), "2");
        assert_eq!(select(&[(A, 1, false), (B, 2, true)]), "1");
        assert!(select(&[(A, 3, false), (B, 3, false)]).contains("same generation"));
        assert!(select(&[(A, 3, false), (B, 7, false)]).contains("not adjacent"));
        assert!(select(&[(A, 1, true), (B, 2, true)]).contains("no valid plane"));
    }
}

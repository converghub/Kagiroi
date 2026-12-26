use crate::StorageOs;
use crate::storage_core::backend::PRIMARY_PERSISTENT_NAMESPACE_ID;
use crate::storage_core::block_io::BlockIo;
use crate::storage_core::file_store::SnapshotCarry;
use crate::storage_core::runtime::{try_copy, try_zeroed};
use crate::storage_core::{authority, evidence, journal, recovery};
use abi::storage::file_record::{
    AUTHORITY_SNAPSHOT_BLOCKS, AUTHORITY_SNAPSHOT_START_LBA,
    FILE_BLOCK_BYTES as AUTHORITY_SNAPSHOT_SECTOR_BYTES, STORAGE_FILE_RECORD_ENCODED_BYTES_V1,
    StorageFileRecordV1,
};
use abi::storage::{
    StorageCommitReceiptV1, StorageCommitWitnessV1, StorageCorruptionReportV1,
    StorageJournalRecordV1, StorageReplayReceiptV1,
};
use alloc::vec::Vec;
use core::fmt::Write;
use heapless::String;
use libos_common::{Error, Result as StorageResult};
use sha2::{Digest, Sha256};

// DisplayOS LogFS owns the first 4 MiB by DEFAULT_STORAGE_CAPACITY.
// StorageOS authority evidence starts at LBA 8192 (8192 * 512 = 4 MiB) as two
// fixed 64 KiB planes (A at 8192, B at 8320). A new snapshot is written only to
// the plane that does not hold the committed generation, so a stop mid-write
// leaves the previous committed generation readable.
pub const AUTHORITY_SNAPSHOT_PLANE_B_LBA: u64 =
    AUTHORITY_SNAPSHOT_START_LBA + AUTHORITY_SNAPSHOT_BLOCKS as u64;
pub const AUTHORITY_SNAPSHOT_BYTE_BUDGET: usize =
    AUTHORITY_SNAPSHOT_BLOCKS as usize * AUTHORITY_SNAPSHOT_SECTOR_BYTES;
const AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS: u32 = 8;

pub const AUTHORITY_SNAPSHOT_MAGIC: &[u8; 8] = b"KGAUTH01";
/// Version 2: two planes, nonzero `generation` (u64 at header offset 80)
/// bound into the digest together with the plane LBA.
pub const AUTHORITY_SNAPSHOT_VERSION: u32 = 2;
const AUTHORITY_SNAPSHOT_GENERATION_OFFSET: usize = 80;
pub const AUTHORITY_SNAPSHOT_HEADER_LEN: usize = 96;
pub const AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED: u32 = 1 << 0;
pub const AUTHORITY_SNAPSHOT_FLAG_ACCEPTANCE_ELIGIBLE: u32 = 1 << 1;
pub const AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS: u32 = 1 << 0;
pub const AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT: u32 = 1 << 1;
pub const AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT: u32 = 1 << 2;
/// Named-file records, each bound by one FILE_COMMIT journal record.
pub const AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS: u32 = 1 << 4;
pub const AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT: u32 = 1 << 3;

type SnapshotResult<T> = core::result::Result<T, AuthoritySnapshotError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotPlane {
    A,
    B,
}

impl SnapshotPlane {
    pub const fn start_lba(self) -> u64 {
        match self {
            Self::A => AUTHORITY_SNAPSHOT_START_LBA,
            Self::B => AUTHORITY_SNAPSHOT_PLANE_B_LBA,
        }
    }

    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub const fn from_start_lba(lba: u64) -> Option<Self> {
        if lba == AUTHORITY_SNAPSHOT_START_LBA {
            Some(Self::A)
        } else if lba == AUTHORITY_SNAPSHOT_PLANE_B_LBA {
            Some(Self::B)
        } else {
            None
        }
    }
}

/// Plane and generation of one encoded snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotLocation {
    pub plane: SnapshotPlane,
    pub generation: u64,
}

impl SnapshotLocation {
    pub const FIRST: Self = Self {
        plane: SnapshotPlane::A,
        generation: 1,
    };
}

/// Committed snapshot custody. `quarantined` blocks snapshot writes after an
/// uncertain device outcome or a fail-closed selection result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotState {
    pub current: Option<SnapshotLocation>,
    pub quarantined: bool,
}

impl SnapshotState {
    /// The plane not holding the committed generation, with generation + 1.
    pub fn next_location(&self) -> SnapshotResult<SnapshotLocation> {
        if self.quarantined {
            return Err(AuthoritySnapshotError::SelectionQuarantined);
        }
        match self.current {
            None => Ok(SnapshotLocation::FIRST),
            Some(current) => Ok(SnapshotLocation {
                plane: current.plane.other(),
                generation: current
                    .generation
                    .checked_add(1)
                    .ok_or(AuthoritySnapshotError::TooLarge)?,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AuthoritySnapshotIoChunk {
    lba: u64,
    blocks: u32,
    byte_offset: usize,
    byte_len: usize,
}

struct AuthoritySnapshotIoChunks {
    next_lba: u64,
    remaining_blocks: u32,
    byte_offset: usize,
}

impl Iterator for AuthoritySnapshotIoChunks {
    type Item = AuthoritySnapshotIoChunk;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining_blocks == 0 {
            return None;
        }
        let blocks = core::cmp::min(self.remaining_blocks, AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS);
        let byte_len = blocks as usize * 512;
        let chunk = AuthoritySnapshotIoChunk {
            lba: self.next_lba,
            blocks,
            byte_offset: self.byte_offset,
            byte_len,
        };
        self.next_lba = self.next_lba.saturating_add(blocks as u64);
        self.remaining_blocks -= blocks;
        self.byte_offset += byte_len;
        Some(chunk)
    }
}

#[cfg(test)]
fn authority_snapshot_io_chunks() -> AuthoritySnapshotIoChunks {
    authority_snapshot_io_chunks_for_blocks(AUTHORITY_SNAPSHOT_BLOCKS)
}

#[cfg(test)]
fn authority_snapshot_io_chunks_for_blocks(blocks: u32) -> AuthoritySnapshotIoChunks {
    plane_io_chunks_from_block(SnapshotPlane::A, 0, blocks)
}

#[cfg(test)]
fn authority_snapshot_io_chunks_from_block(
    block_offset: u32,
    blocks: u32,
) -> AuthoritySnapshotIoChunks {
    plane_io_chunks_from_block(SnapshotPlane::A, block_offset, blocks)
}

fn plane_io_chunks_from_block(
    plane: SnapshotPlane,
    block_offset: u32,
    blocks: u32,
) -> AuthoritySnapshotIoChunks {
    AuthoritySnapshotIoChunks {
        next_lba: plane.start_lba() + block_offset as u64,
        remaining_blocks: blocks,
        byte_offset: block_offset as usize * AUTHORITY_SNAPSHOT_SECTOR_BYTES,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthoritySnapshotSource {
    DeviceBacked,
    InMemoryDiagnostic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthoritySnapshotError {
    Empty,
    TooLarge,
    InvalidMagic,
    InvalidVersion,
    InvalidLength,
    DigestMismatch,
    JournalInvalid,
    MissingCommitReceipt,
    MissingCommitWitness,
    InvalidCommitReceipt,
    /// Header plane LBA or generation is not a valid A/B location.
    InvalidLocation,
    /// A fail-closed plane selection blocked further snapshot writes.
    SelectionQuarantined,
    /// A file record is malformed, duplicated, or not bound by a FILE_COMMIT
    /// journal record with the same digest.
    FileRecordUnbound,
    /// The heap cannot hold the bytes or records. This says nothing about the
    /// snapshot itself, so it must never be taken for an undecodable plane.
    OutOfMemory,
}

/// Encoded sizes, so that a snapshot that does not fit its plane is refused
/// before anything is allocated for it.
const JOURNAL_RECORD_ENCODED_BYTES: usize = 144;
const COMMIT_WITNESS_ENCODED_BYTES: usize = 112;
const COMMIT_RECEIPT_ENCODED_BYTES: usize = 96;
const CORRUPTION_REPORT_ENCODED_BYTES: usize = 104;
const REPLAY_RECEIPT_ENCODED_BYTES: usize = 104;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritySnapshotEvidenceLane {
    pub disk_backed: bool,
    pub acceptance_eligible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageAuthoritySnapshot {
    pub records: Vec<StorageJournalRecordV1>,
    pub commit_witness: Option<StorageCommitWitnessV1>,
    pub commit_receipt: Option<StorageCommitReceiptV1>,
    pub quarantine_report: Option<StorageCorruptionReportV1>,
    pub replay_receipt: Option<StorageReplayReceiptV1>,
    pub files: Vec<StorageFileRecordV1>,
    pub location: SnapshotLocation,
    pub evidence_lane: AuthoritySnapshotEvidenceLane,
}

/// Borrowed parts of one snapshot. A save encodes from the candidate journal
/// and file table in place, so its peak holds no further copy of either.
#[derive(Clone, Copy, Debug)]
pub(super) struct SnapshotParts<'a> {
    records: &'a [StorageJournalRecordV1],
    carry: SnapshotCarry,
    files: &'a [StorageFileRecordV1],
    location: SnapshotLocation,
}

impl<'a> SnapshotParts<'a> {
    pub(super) fn new(
        records: &'a [StorageJournalRecordV1],
        carry: SnapshotCarry,
        files: &'a [StorageFileRecordV1],
        location: SnapshotLocation,
    ) -> Self {
        let mut carry = carry;
        if carry.quarantine_report.is_some() {
            carry.commit_witness = None;
            carry.commit_receipt = None;
        }
        Self {
            records,
            carry,
            files,
            location,
        }
    }

    /// Exact encoded length without the zero padding of the plane.
    fn encoded_len(&self) -> Option<usize> {
        let part = |present: bool, bytes: usize| if present { bytes } else { 0 };
        let records = self
            .records
            .len()
            .checked_mul(JOURNAL_RECORD_ENCODED_BYTES)?;
        let files = if self.files.is_empty() {
            0
        } else {
            self.files
                .len()
                .checked_mul(STORAGE_FILE_RECORD_ENCODED_BYTES_V1)?
                .checked_add(core::mem::size_of::<u32>())?
        };
        AUTHORITY_SNAPSHOT_HEADER_LEN
            .checked_add(records)?
            .checked_add(files)?
            .checked_add(
                part(
                    self.carry.commit_witness.is_some(),
                    COMMIT_WITNESS_ENCODED_BYTES,
                ) + part(
                    self.carry.commit_receipt.is_some(),
                    COMMIT_RECEIPT_ENCODED_BYTES,
                ) + part(
                    self.carry.quarantine_report.is_some(),
                    CORRUPTION_REPORT_ENCODED_BYTES,
                ) + part(
                    self.carry.replay_receipt.is_some(),
                    REPLAY_RECEIPT_ENCODED_BYTES,
                ),
            )
    }

    fn optional_flags(&self) -> u32 {
        let flag = |present: bool, flag: u32| if present { flag } else { 0 };
        flag(
            self.carry.commit_witness.is_some(),
            AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS,
        ) | flag(
            self.carry.commit_receipt.is_some(),
            AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT,
        ) | flag(
            self.carry.quarantine_report.is_some(),
            AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT,
        ) | flag(
            self.carry.replay_receipt.is_some(),
            AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT,
        ) | flag(!self.files.is_empty(), AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS)
    }

    fn encode_for_device(&self) -> SnapshotResult<Vec<u8>> {
        let total_len = self
            .encoded_len()
            .filter(|len| *len <= AUTHORITY_SNAPSHOT_BYTE_BUDGET)
            .ok_or(AuthoritySnapshotError::TooLarge)?;
        let flags =
            AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED | AUTHORITY_SNAPSHOT_FLAG_ACCEPTANCE_ELIGIBLE;
        if self.location.generation == 0 {
            return Err(AuthoritySnapshotError::InvalidLocation);
        }
        let optional_flags = self.optional_flags();
        let mut out = Vec::new();
        out.try_reserve_exact(AUTHORITY_SNAPSHOT_BYTE_BUDGET)
            .map_err(|_| AuthoritySnapshotError::OutOfMemory)?;
        out.extend_from_slice(AUTHORITY_SNAPSHOT_MAGIC);
        put_u32(&mut out, AUTHORITY_SNAPSHOT_VERSION);
        put_u32(&mut out, flags);
        put_u32(&mut out, total_len as u32);
        put_u32(&mut out, AUTHORITY_SNAPSHOT_HEADER_LEN as u32);
        put_u32(&mut out, self.records.len() as u32);
        put_u32(&mut out, optional_flags);
        put_u64(&mut out, self.location.plane.start_lba());
        put_u32(&mut out, AUTHORITY_SNAPSHOT_BYTE_BUDGET as u32);
        put_u32(&mut out, 0);
        // The digest covers the payload, which is written after the header.
        put_digest(&mut out, &[0; 32]);
        debug_assert_eq!(out.len(), AUTHORITY_SNAPSHOT_GENERATION_OFFSET);
        put_u64(&mut out, self.location.generation);
        out.resize(AUTHORITY_SNAPSHOT_HEADER_LEN, 0);
        for record in self.records {
            encode_journal_record(&mut out, record);
        }
        if let Some(witness) = self.carry.commit_witness {
            encode_commit_witness(&mut out, &witness);
        }
        if let Some(receipt) = self.carry.commit_receipt {
            encode_commit_receipt(&mut out, &receipt);
        }
        if let Some(report) = self.carry.quarantine_report {
            encode_corruption_report(&mut out, &report);
        }
        if let Some(receipt) = self.carry.replay_receipt {
            encode_replay_receipt(&mut out, &receipt);
        }
        if !self.files.is_empty() {
            put_u32(&mut out, self.files.len() as u32);
            for record in self.files {
                out.extend_from_slice(&record.encode());
            }
        }
        if out.len() != total_len {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let digest = digest_snapshot(
            flags,
            self.records.len() as u32,
            optional_flags,
            total_len as u32,
            self.location,
            &out[AUTHORITY_SNAPSHOT_HEADER_LEN..],
        );
        out[AUTHORITY_SNAPSHOT_GENERATION_OFFSET - digest.len()
            ..AUTHORITY_SNAPSHOT_GENERATION_OFFSET]
            .copy_from_slice(&digest);
        out.resize(AUTHORITY_SNAPSHOT_BYTE_BUDGET, 0);
        Ok(out)
    }

    /// Apply the boot reader's chain, file table and replay checks before
    /// submitting any data or plane writes.
    pub(super) fn encode_recoverable(&self) -> SnapshotResult<Vec<u8>> {
        let encoded = self.encode_for_device()?;
        let decoded = StorageAuthoritySnapshot::decode(
            &encoded,
            AuthoritySnapshotSource::InMemoryDiagnostic,
        )?;
        if decoded.commit_receipt.is_some() {
            decoded.accepted_replay_from_validated_snapshot()?;
        }
        Ok(encoded)
    }
}

/// Owned snapshots are only built to be encoded by tests; production encodes
/// `SnapshotParts`.
#[cfg(test)]
impl StorageAuthoritySnapshot {
    pub fn from_parts(
        records: &[StorageJournalRecordV1],
        commit_witness: Option<StorageCommitWitnessV1>,
        commit_receipt: Option<StorageCommitReceiptV1>,
        quarantine_report: Option<StorageCorruptionReportV1>,
        replay_receipt: Option<StorageReplayReceiptV1>,
    ) -> Self {
        Self {
            records: records.to_vec(),
            commit_witness,
            commit_receipt,
            quarantine_report,
            replay_receipt,
            files: Vec::new(),
            location: SnapshotLocation::FIRST,
            evidence_lane: AuthoritySnapshotEvidenceLane {
                disk_backed: false,
                acceptance_eligible: false,
            },
        }
    }

    pub fn with_location(mut self, location: SnapshotLocation) -> Self {
        self.location = location;
        self
    }

    pub fn encode_for_device(&self) -> SnapshotResult<Vec<u8>> {
        SnapshotParts::new(
            &self.records,
            SnapshotCarry {
                commit_witness: self.commit_witness,
                commit_receipt: self.commit_receipt,
                quarantine_report: self.quarantine_report,
                replay_receipt: self.replay_receipt,
            },
            &self.files,
            self.location,
        )
        .encode_for_device()
    }
}

impl StorageAuthoritySnapshot {
    pub fn decode(bytes: &[u8], source: AuthoritySnapshotSource) -> SnapshotResult<Self> {
        if bytes.iter().all(|byte| *byte == 0) {
            return Err(AuthoritySnapshotError::Empty);
        }
        if bytes.len() < AUTHORITY_SNAPSHOT_HEADER_LEN {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let mut reader = ByteReader::new(bytes);
        let magic = reader.take(8)?;
        if magic != AUTHORITY_SNAPSHOT_MAGIC {
            return Err(AuthoritySnapshotError::InvalidMagic);
        }
        let version = reader.u32()?;
        if version != AUTHORITY_SNAPSHOT_VERSION {
            return Err(AuthoritySnapshotError::InvalidVersion);
        }
        let flags = reader.u32()?;
        let total_len = reader.u32()? as usize;
        let header_len = reader.u32()? as usize;
        let record_count = reader.u32()? as usize;
        let optional_flags = reader.u32()?;
        let start_lba = reader.u64()?;
        let byte_budget = reader.u32()? as usize;
        let _reserved = reader.u32()?;
        let digest = reader.digest()?;
        let generation = reader.u64()?;
        if header_len != AUTHORITY_SNAPSHOT_HEADER_LEN
            || total_len < AUTHORITY_SNAPSHOT_HEADER_LEN
            || total_len > bytes.len()
            || byte_budget != AUTHORITY_SNAPSHOT_BYTE_BUDGET
        {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let plane = SnapshotPlane::from_start_lba(start_lba)
            .ok_or(AuthoritySnapshotError::InvalidLocation)?;
        if generation == 0 {
            return Err(AuthoritySnapshotError::InvalidLocation);
        }
        let location = SnapshotLocation { plane, generation };
        let payload = &bytes[AUTHORITY_SNAPSHOT_HEADER_LEN..total_len];
        let expected = digest_snapshot(
            flags,
            record_count as u32,
            optional_flags,
            total_len as u32,
            location,
            payload,
        );
        if digest != expected {
            return Err(AuthoritySnapshotError::DigestMismatch);
        }

        let mut payload_reader = ByteReader::new(payload);
        if record_count > payload.len() / JOURNAL_RECORD_ENCODED_BYTES {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let mut records = Vec::new();
        records
            .try_reserve_exact(record_count)
            .map_err(|_| AuthoritySnapshotError::OutOfMemory)?;
        for _ in 0..record_count {
            records.push(decode_journal_record(&mut payload_reader)?);
        }
        journal::validate_journal_chain(&records)
            .map_err(|_| AuthoritySnapshotError::JournalInvalid)?;

        let commit_witness = if (optional_flags & AUTHORITY_SNAPSHOT_OPT_COMMIT_WITNESS) != 0 {
            Some(decode_commit_witness(&mut payload_reader)?)
        } else {
            None
        };
        let mut commit_receipt = if (optional_flags & AUTHORITY_SNAPSHOT_OPT_COMMIT_RECEIPT) != 0 {
            Some(decode_commit_receipt(&mut payload_reader)?)
        } else {
            None
        };
        let quarantine_report = if (optional_flags & AUTHORITY_SNAPSHOT_OPT_QUARANTINE_REPORT) != 0
        {
            Some(decode_corruption_report(&mut payload_reader)?)
        } else {
            None
        };
        let replay_receipt = if (optional_flags & AUTHORITY_SNAPSHOT_OPT_REPLAY_RECEIPT) != 0 {
            Some(decode_replay_receipt(&mut payload_reader)?)
        } else {
            None
        };
        let files = if (optional_flags & AUTHORITY_SNAPSHOT_OPT_FILE_RECORDS) != 0 {
            let count = payload_reader.u32()? as usize;
            if count > payload_reader.remaining() / STORAGE_FILE_RECORD_ENCODED_BYTES_V1 {
                return Err(AuthoritySnapshotError::InvalidLength);
            }
            let mut files = Vec::new();
            files
                .try_reserve_exact(count)
                .map_err(|_| AuthoritySnapshotError::OutOfMemory)?;
            for _ in 0..count {
                let bytes = payload_reader.take(STORAGE_FILE_RECORD_ENCODED_BYTES_V1)?;
                let record = StorageFileRecordV1::decode(bytes)
                    .ok_or(AuthoritySnapshotError::FileRecordUnbound)?;
                files.push(record);
            }
            validate_file_records_bound(&records, &files)?;
            files
        } else {
            Vec::new()
        };
        if payload_reader.remaining() != 0 {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let mut commit_witness = commit_witness;
        if quarantine_report.is_some() {
            commit_witness = None;
            commit_receipt = None;
        }
        let commit_receipt_bound =
            validate_commit_receipt_binding(commit_witness.as_ref(), commit_receipt.as_ref())?;

        let disk_backed = source == AuthoritySnapshotSource::DeviceBacked
            && (flags & AUTHORITY_SNAPSHOT_FLAG_DISK_BACKED) != 0;
        let replay_accepted = replay_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.status == abi::storage::STORAGE_REPLAY_STATUS_ACCEPTED);
        let acceptance_eligible = disk_backed
            && (flags & AUTHORITY_SNAPSHOT_FLAG_ACCEPTANCE_ELIGIBLE) != 0
            && commit_receipt_bound
            && replay_accepted
            && recovery::accepted_replay_receipt_from_journal(&records).is_ok();

        Ok(Self {
            records,
            commit_witness,
            commit_receipt,
            quarantine_report,
            replay_receipt,
            files,
            location,
            evidence_lane: AuthoritySnapshotEvidenceLane {
                disk_backed,
                acceptance_eligible,
            },
        })
    }

    pub fn accepted_replay_from_validated_snapshot(
        &self,
    ) -> SnapshotResult<StorageReplayReceiptV1> {
        let receipt = self
            .commit_receipt
            .as_ref()
            .ok_or(AuthoritySnapshotError::MissingCommitReceipt)?;
        let witness = self
            .commit_witness
            .as_ref()
            .ok_or(AuthoritySnapshotError::MissingCommitWitness)?;
        evidence::validate_commit_receipt(receipt, witness)
            .map_err(|_| AuthoritySnapshotError::InvalidCommitReceipt)?;
        recovery::accepted_replay_receipt_from_journal(&self.records)
            .map_err(|_| AuthoritySnapshotError::JournalInvalid)
    }
}

pub fn snapshot_journal_evidence_lane(
    snapshot: &StorageAuthoritySnapshot,
) -> journal::StorageJournalEvidenceLane {
    if snapshot.evidence_lane.disk_backed && snapshot.evidence_lane.acceptance_eligible {
        journal::StorageJournalEvidenceLane {
            backing: journal::STORAGE_JOURNAL_BACKING_VIRTIO_AUTHORITY_SNAPSHOT,
            role: journal::STORAGE_JOURNAL_ROLE_AUTHORITY_SNAPSHOT,
            acceptance_eligible: true,
        }
    } else {
        journal::StorageJournalEvidenceLane {
            backing: journal::STORAGE_JOURNAL_BACKING_IN_MEMORY_HASH_CHAIN,
            role: journal::STORAGE_JOURNAL_ROLE_DIAGNOSTIC_FALLBACK,
            acceptance_eligible: false,
        }
    }
}

impl StorageOs {
    pub(crate) fn restore_authority_snapshot_from_device_best_effort(&mut self) {
        let selection = match self.virtio_runtimes.get_mut(0) {
            Some(runtime) => select_authority_snapshot(runtime),
            None => {
                log_snapshot_status("restore_no_runtime", None, None);
                return;
            }
        };
        let persist_replay_receipt = self.apply_snapshot_selection(selection);
        if persist_replay_receipt {
            self.persist_authority_snapshot_to_device_best_effort(PRIMARY_PERSISTENT_NAMESPACE_ID);
        }
    }

    /// Apply a plane selection. Any fail-closed outcome quarantines snapshot
    /// writes so a later save can never overwrite the only evidence left.
    /// Returns whether an accepted replay receipt should be persisted.
    pub(crate) fn apply_snapshot_selection(
        &mut self,
        selection: Result<SnapshotSelection, SnapshotSelectError>,
    ) -> bool {
        match selection {
            Ok(SnapshotSelection::Empty) => {
                self.snapshot_state = SnapshotState::default();
                self.fallback_file_table = Vec::new();
                log_snapshot_status("restore_empty", None, None);
                false
            }
            Ok(SnapshotSelection::UncommittedTornPlane) => {
                // Only one plane was ever written and it never completed: no
                // generation was committed. The next write starts at plane A.
                self.snapshot_state = SnapshotState::default();
                self.fallback_file_table = Vec::new();
                log_snapshot_status("restore_uncommitted_torn_plane", None, None);
                false
            }
            Ok(SnapshotSelection::Selected {
                mut snapshot,
                fallback_files,
            }) => {
                let location = snapshot.location;
                match self.apply_authority_snapshot(&mut snapshot) {
                    Ok(()) => {
                        self.snapshot_state = SnapshotState {
                            current: Some(location),
                            quarantined: false,
                        };
                        self.fallback_file_table = fallback_files;
                        log_snapshot_status("restore_ok", None, Some(snapshot.records.len()));
                        snapshot.replay_receipt.is_some()
                    }
                    Err(err) => {
                        self.snapshot_state.quarantined = true;
                        log_snapshot_status("restore_apply_err_quarantined", Some(err), None);
                        false
                    }
                }
            }
            Err(err) => {
                self.snapshot_state.quarantined = true;
                log_snapshot_select_error(err);
                false
            }
        }
    }

    pub(crate) fn persist_authority_snapshot_to_device_best_effort(&mut self, namespace_id: u32) {
        if namespace_id != PRIMARY_PERSISTENT_NAMESPACE_ID || self.virtio_runtimes.is_empty() {
            return;
        }
        match self.persist_authority_snapshot_to_device() {
            Ok(()) => log_snapshot_status(
                "persist_ok",
                None,
                Some(self.authority_journal.records().len()),
            ),
            Err(err) => log_snapshot_status("persist_err", Some(err), None),
        }
    }

    fn persist_authority_snapshot_to_device(&mut self) -> StorageResult<()> {
        let namespace_id = PRIMARY_PERSISTENT_NAMESPACE_ID;
        let epoch = authority::descriptor_for_namespace(namespace_id, self.virtio_runtimes.len())
            .map_err(|_| Error::NotFound)?
            .journal_epoch;
        let location = self
            .snapshot_state
            .next_location()
            .map_err(map_snapshot_error)?;
        let journal = self
            .authority_journal
            .try_clone_with_room(namespace_id, epoch, 0)
            .map_err(|_| Error::IOError)?;
        let fallback_files = try_copy(&self.file_table, 0).map_err(|_| Error::IOError)?;
        let prepared = crate::storage_core::file_store::prepare_snapshot(
            journal,
            self.authority_journal.records_for(namespace_id, epoch),
            &self.file_table,
            self.snapshot_carry(namespace_id, epoch),
            location,
            namespace_id,
            epoch,
        )
        .map_err(|_| Error::IOError)?;
        let runtime = self.virtio_runtimes.get_mut(0).ok_or(Error::NotFound)?;
        if let Err(error) = write_authority_snapshot_plane(runtime, &prepared.encoded)
            .and_then(|()| runtime.flush_device())
        {
            self.snapshot_state.quarantined = true;
            return Err(error);
        }
        // The other plane still holds the previous generation until now.
        if prepared.compacted {
            self.authority_journal = prepared.journal;
            self.forget_compacted_evidence(namespace_id, epoch);
        }
        // Both planes now hold the same file table.
        self.fallback_file_table = fallback_files;
        self.snapshot_state.current = Some(location);
        Ok(())
    }

    pub(crate) fn apply_authority_snapshot(
        &mut self,
        snapshot: &mut StorageAuthoritySnapshot,
    ) -> StorageResult<()> {
        if snapshot.quarantine_report.is_some() {
            snapshot.commit_witness = None;
            snapshot.commit_receipt = None;
        }
        let replay = if snapshot.commit_receipt.is_some() {
            Some(
                snapshot
                    .accepted_replay_from_validated_snapshot()
                    .map_err(map_snapshot_error)?,
            )
        } else {
            None
        };
        let lane = snapshot_journal_evidence_lane(snapshot);
        self.authority_journal =
            journal::StorageJournal::from_validated_records(&snapshot.records, lane)?;
        self.last_write_quarantine_report = snapshot.quarantine_report;
        self.file_table = core::mem::take(&mut snapshot.files);
        self.last_commit_witness = snapshot.commit_witness;
        self.last_commit_receipt = snapshot.commit_receipt;
        self.last_accepted_replay_receipt = None;
        if let Some(replay) = replay {
            self.last_accepted_replay_receipt = Some(replay);
            snapshot.replay_receipt = Some(replay);
        }
        Ok(())
    }
}

/// Outcome of reading both planes.
#[derive(Debug)]
pub enum SnapshotSelection {
    /// Both planes are all zero: nothing was ever committed.
    Empty,
    /// One plane is empty and the other never decoded: the first write was
    /// interrupted before it committed any generation.
    UncommittedTornPlane,
    Selected {
        snapshot: StorageAuthoritySnapshot,
        /// File table of the other plane while that plane still decodes. Its
        /// blocks are what a later unreadable newer plane falls back to.
        fallback_files: Vec<StorageFileRecordV1>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotSelectError {
    Device(Error),
    /// Both planes hold bytes and neither decodes.
    NoValidPlane,
    /// Both planes decode with the same generation.
    GenerationAmbiguous,
    /// Both planes decode but their generations are not adjacent.
    GenerationGap,
}

/// Read and decode both planes and select the committed generation.
/// Fail-closed: ambiguous or non-adjacent generations, or two undecodable
/// planes, never select anything.
pub(crate) fn select_authority_snapshot(
    io: &mut dyn BlockIo,
) -> Result<SnapshotSelection, SnapshotSelectError> {
    let mut valid: [Option<StorageAuthoritySnapshot>; 2] = [None, None];
    let mut undecodable = 0usize;
    for (slot, plane) in valid.iter_mut().zip([SnapshotPlane::A, SnapshotPlane::B]) {
        let bytes =
            read_authority_snapshot_plane(io, plane).map_err(SnapshotSelectError::Device)?;
        match StorageAuthoritySnapshot::decode(&bytes, AuthoritySnapshotSource::DeviceBacked) {
            Ok(snapshot) if snapshot.location.plane == plane => *slot = Some(snapshot),
            Ok(_) => undecodable += 1,
            Err(AuthoritySnapshotError::Empty) => {}
            // Not a fact about the plane: selecting without it could restore
            // the older generation over a readable newer one.
            Err(AuthoritySnapshotError::OutOfMemory) => {
                return Err(SnapshotSelectError::Device(Error::IOError));
            }
            Err(_) => undecodable += 1,
        }
    }
    match valid {
        [None, None] if undecodable == 0 => Ok(SnapshotSelection::Empty),
        [None, None] if undecodable == 1 => Ok(SnapshotSelection::UncommittedTornPlane),
        [None, None] => Err(SnapshotSelectError::NoValidPlane),
        [Some(snapshot), None] | [None, Some(snapshot)] => Ok(SnapshotSelection::Selected {
            snapshot,
            fallback_files: Vec::new(),
        }),
        [Some(first), Some(second)] => {
            let (a, b) = (first.location.generation, second.location.generation);
            if a == b {
                Err(SnapshotSelectError::GenerationAmbiguous)
            } else if a.abs_diff(b) != 1 {
                Err(SnapshotSelectError::GenerationGap)
            } else {
                let (snapshot, fallback) = if a > b {
                    (first, second)
                } else {
                    (second, first)
                };
                Ok(SnapshotSelection::Selected {
                    snapshot,
                    fallback_files: fallback.files,
                })
            }
        }
    }
}

/// Raw bytes of one plane. A header that cannot bound the read returns only
/// its first block, which the decoder then rejects; a torn header never
/// extends a read into the other plane.
pub(crate) fn read_authority_snapshot_plane(
    runtime: &mut dyn BlockIo,
    plane: SnapshotPlane,
) -> StorageResult<Vec<u8>> {
    let mut out = try_zeroed(AUTHORITY_SNAPSHOT_BYTE_BUDGET).map_err(|_| Error::IOError)?;
    let first_chunk = plane_io_chunks_from_block(plane, 0, 1)
        .next()
        .ok_or(Error::InvalidArgument)?;
    read_authority_snapshot_chunk(runtime, &mut out, first_chunk)?;
    if out[..first_chunk.byte_len].iter().all(|byte| *byte == 0) {
        return Ok(out);
    }
    let Ok(active_blocks) = authority_snapshot_active_blocks(&out) else {
        return Ok(out);
    };
    for chunk in plane_io_chunks_from_block(plane, 1, active_blocks.saturating_sub(1)) {
        read_authority_snapshot_chunk(runtime, &mut out, chunk)?;
    }
    Ok(out)
}

fn read_authority_snapshot_chunk(
    runtime: &mut dyn BlockIo,
    out: &mut [u8],
    chunk: AuthoritySnapshotIoChunk,
) -> StorageResult<()> {
    let bytes = runtime.read_blocks(chunk.lba, chunk.blocks)?;
    if bytes.len() < chunk.byte_len {
        return Err(Error::IOError);
    }
    let end = chunk
        .byte_offset
        .checked_add(chunk.byte_len)
        .ok_or(Error::InvalidArgument)?;
    if end > out.len() {
        return Err(Error::InvalidArgument);
    }
    out[chunk.byte_offset..end].copy_from_slice(&bytes[..chunk.byte_len]);
    Ok(())
}

/// Write an encoded snapshot into the plane named by its own header:
/// payload chunks first, header chunk (with digest, length, generation) last.
/// The caller flushes and only then treats the generation as committed.
pub(crate) fn write_authority_snapshot_plane(
    runtime: &mut dyn BlockIo,
    encoded: &[u8],
) -> StorageResult<()> {
    let active_blocks = authority_snapshot_active_blocks(encoded)?;
    let plane = SnapshotPlane::from_start_lba(read_snapshot_u64(encoded, 32)?)
        .ok_or(Error::InvalidArgument)?;
    let mut first_chunk = None;
    for chunk in plane_io_chunks_from_block(plane, 0, active_blocks) {
        if first_chunk.is_none() {
            first_chunk = Some(chunk);
            continue;
        }
        write_authority_snapshot_chunk(runtime, encoded, chunk)?;
    }
    if let Some(chunk) = first_chunk {
        write_authority_snapshot_chunk(runtime, encoded, chunk)?;
    }
    Ok(())
}

fn write_authority_snapshot_chunk(
    runtime: &mut dyn BlockIo,
    encoded: &[u8],
    chunk: AuthoritySnapshotIoChunk,
) -> StorageResult<()> {
    let end = chunk
        .byte_offset
        .checked_add(chunk.byte_len)
        .ok_or(Error::InvalidArgument)?;
    if end > encoded.len() {
        return Err(Error::InvalidArgument);
    }
    runtime.write_blocks(chunk.lba, chunk.blocks, &encoded[chunk.byte_offset..end])
}

fn authority_snapshot_active_blocks(encoded: &[u8]) -> StorageResult<u32> {
    let active_bytes = authority_snapshot_active_bytes(encoded)?;
    let blocks = active_bytes
        .checked_add(AUTHORITY_SNAPSHOT_SECTOR_BYTES - 1)
        .ok_or(Error::InvalidArgument)?
        / AUTHORITY_SNAPSHOT_SECTOR_BYTES;
    let blocks = u32::try_from(blocks).map_err(|_| Error::InvalidArgument)?;
    if blocks == 0 || blocks > AUTHORITY_SNAPSHOT_BLOCKS {
        return Err(Error::InvalidArgument);
    }
    Ok(blocks)
}

fn authority_snapshot_active_bytes(encoded: &[u8]) -> StorageResult<usize> {
    validate_authority_snapshot_region_len(encoded)?;
    if &encoded[0..8] != AUTHORITY_SNAPSHOT_MAGIC {
        return Err(Error::InvalidArgument);
    }
    let version = read_snapshot_u32(encoded, 8)?;
    let total_len = read_snapshot_u32(encoded, 16)? as usize;
    let header_len = read_snapshot_u32(encoded, 20)? as usize;
    let start_lba = read_snapshot_u64(encoded, 32)?;
    let byte_budget = read_snapshot_u32(encoded, 40)? as usize;
    if version != AUTHORITY_SNAPSHOT_VERSION
        || header_len != AUTHORITY_SNAPSHOT_HEADER_LEN
        || !(AUTHORITY_SNAPSHOT_HEADER_LEN..=AUTHORITY_SNAPSHOT_BYTE_BUDGET).contains(&total_len)
        || SnapshotPlane::from_start_lba(start_lba).is_none()
        || byte_budget != AUTHORITY_SNAPSHOT_BYTE_BUDGET
    {
        return Err(Error::InvalidArgument);
    }
    Ok(total_len)
}

fn read_snapshot_u32(encoded: &[u8], offset: usize) -> StorageResult<u32> {
    let end = offset.checked_add(4).ok_or(Error::InvalidArgument)?;
    if end > encoded.len() {
        return Err(Error::InvalidArgument);
    }
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&encoded[offset..end]);
    Ok(u32::from_le_bytes(bytes))
}

fn read_snapshot_u64(encoded: &[u8], offset: usize) -> StorageResult<u64> {
    let end = offset.checked_add(8).ok_or(Error::InvalidArgument)?;
    if end > encoded.len() {
        return Err(Error::InvalidArgument);
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&encoded[offset..end]);
    Ok(u64::from_le_bytes(bytes))
}

fn validate_authority_snapshot_region_len(encoded: &[u8]) -> StorageResult<()> {
    if encoded.len() != AUTHORITY_SNAPSHOT_BYTE_BUDGET {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

#[cfg(test)]
fn authority_snapshot_write_order(encoded: &[u8]) -> StorageResult<Vec<AuthoritySnapshotIoChunk>> {
    let active_blocks = authority_snapshot_active_blocks(encoded)?;
    let mut ordered = Vec::new();
    let mut first_chunk = None;
    for chunk in authority_snapshot_io_chunks_for_blocks(active_blocks) {
        if first_chunk.is_none() {
            first_chunk = Some(chunk);
            continue;
        }
        ordered.push(chunk);
    }
    if let Some(chunk) = first_chunk {
        ordered.push(chunk);
    }
    Ok(ordered)
}

#[cfg(test)]
fn authority_snapshot_read_order(encoded: &[u8]) -> StorageResult<Vec<AuthoritySnapshotIoChunk>> {
    let first_chunk = authority_snapshot_io_chunks_for_blocks(1)
        .next()
        .ok_or(Error::InvalidArgument)?;
    let mut ordered = Vec::new();
    ordered.push(first_chunk);
    if encoded[..first_chunk.byte_len]
        .iter()
        .all(|byte| *byte == 0)
    {
        return Ok(ordered);
    }
    let active_blocks = authority_snapshot_active_blocks(encoded)?;
    for chunk in authority_snapshot_io_chunks_from_block(1, active_blocks.saturating_sub(1)) {
        ordered.push(chunk);
    }
    Ok(ordered)
}

fn map_snapshot_error(error: AuthoritySnapshotError) -> Error {
    match error {
        AuthoritySnapshotError::Empty => Error::NotFound,
        AuthoritySnapshotError::TooLarge
        | AuthoritySnapshotError::InvalidMagic
        | AuthoritySnapshotError::InvalidVersion
        | AuthoritySnapshotError::InvalidLength
        | AuthoritySnapshotError::DigestMismatch
        | AuthoritySnapshotError::JournalInvalid
        | AuthoritySnapshotError::MissingCommitReceipt
        | AuthoritySnapshotError::MissingCommitWitness
        | AuthoritySnapshotError::InvalidCommitReceipt
        | AuthoritySnapshotError::InvalidLocation
        | AuthoritySnapshotError::FileRecordUnbound
        | AuthoritySnapshotError::OutOfMemory => Error::IOError,
        AuthoritySnapshotError::SelectionQuarantined => Error::PermissionDenied,
    }
}

/// Decoded files must be unique per (namespace, name) and each bound by a
/// FILE_COMMIT journal record carrying its exact digest.
fn validate_file_records_bound(
    records: &[StorageJournalRecordV1],
    files: &[StorageFileRecordV1],
) -> SnapshotResult<()> {
    for (index, file) in files.iter().enumerate() {
        if files[..index]
            .iter()
            .any(|old| old.namespace_id == file.namespace_id && old.name_digest == file.name_digest)
        {
            return Err(AuthoritySnapshotError::FileRecordUnbound);
        }
        let digest = file.digest();
        let bound = records.iter().any(|record| {
            record.record_type == abi::storage::STORAGE_JOURNAL_RECORD_FILE_COMMIT
                && record.namespace_id == file.namespace_id
                && record.payload_digest == digest
        });
        if !bound {
            return Err(AuthoritySnapshotError::FileRecordUnbound);
        }
    }
    Ok(())
}

fn validate_commit_receipt_binding(
    commit_witness: Option<&StorageCommitWitnessV1>,
    commit_receipt: Option<&StorageCommitReceiptV1>,
) -> SnapshotResult<bool> {
    match (commit_witness, commit_receipt) {
        (_, None) => Ok(false),
        (None, Some(_)) => Err(AuthoritySnapshotError::MissingCommitWitness),
        (Some(witness), Some(receipt)) => evidence::validate_commit_receipt(receipt, witness)
            .map(|_| true)
            .map_err(|_| AuthoritySnapshotError::InvalidCommitReceipt),
    }
}

fn log_snapshot_status(event: &str, err: Option<Error>, records: Option<usize>) {
    let mut msg: String<160> = String::new();
    match (err, records) {
        (Some(err), _) => {
            let _ = write!(
                msg,
                "[STORAGEOS][AUTHORITY_SNAPSHOT] event={} err={:?} lba={} blocks={}",
                event, err, AUTHORITY_SNAPSHOT_START_LBA, AUTHORITY_SNAPSHOT_BLOCKS
            );
        }
        (None, Some(records)) => {
            let _ = write!(
                msg,
                "[STORAGEOS][AUTHORITY_SNAPSHOT] event={} records={} lba={} blocks={}",
                event, records, AUTHORITY_SNAPSHOT_START_LBA, AUTHORITY_SNAPSHOT_BLOCKS
            );
        }
        (None, None) => {
            let _ = write!(
                msg,
                "[STORAGEOS][AUTHORITY_SNAPSHOT] event={} lba={} blocks={}",
                event, AUTHORITY_SNAPSHOT_START_LBA, AUTHORITY_SNAPSHOT_BLOCKS
            );
        }
    }
    crate::log_str(msg.as_str());
}

fn log_snapshot_select_error(error: SnapshotSelectError) {
    serial_println!(
        "[STORAGEOS][AUTHORITY_SNAPSHOT] event=restore_select_fail_closed error={:?} quarantined=true acceptance_eligible=false",
        error
    );
}

fn digest_snapshot(
    flags: u32,
    record_count: u32,
    optional_flags: u32,
    total_len: u32,
    location: SnapshotLocation,
    payload: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.authority.snapshot.v2");
    hasher.update(AUTHORITY_SNAPSHOT_MAGIC);
    hasher.update(AUTHORITY_SNAPSHOT_VERSION.to_le_bytes());
    hasher.update(flags.to_le_bytes());
    hasher.update(total_len.to_le_bytes());
    hasher.update((AUTHORITY_SNAPSHOT_HEADER_LEN as u32).to_le_bytes());
    hasher.update(record_count.to_le_bytes());
    hasher.update(optional_flags.to_le_bytes());
    hasher.update(location.plane.start_lba().to_le_bytes());
    hasher.update((AUTHORITY_SNAPSHOT_BYTE_BUDGET as u32).to_le_bytes());
    hasher.update(location.generation.to_le_bytes());
    hasher.update(payload);
    finalize_digest(hasher)
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_digest(out: &mut Vec<u8>, value: &[u8; 32]) {
    out.extend_from_slice(value);
}

fn encode_journal_record(out: &mut Vec<u8>, record: &StorageJournalRecordV1) {
    put_u32(out, record.version);
    put_u16(out, record.record_type);
    put_u16(out, record.flags);
    put_u32(out, record.namespace_id);
    put_u32(out, record.reserved0);
    put_u64(out, record.journal_epoch);
    put_u64(out, record.record_seq);
    put_u64(out, record.storage_seq_no);
    put_u64(out, record.token);
    put_digest(out, &record.prev_record_hash);
    put_digest(out, &record.payload_digest);
    put_digest(out, &record.record_hash);
}

fn encode_commit_witness(out: &mut Vec<u8>, witness: &StorageCommitWitnessV1) {
    put_u32(out, witness.version);
    put_u32(out, witness.flags);
    put_u32(out, witness.namespace_id);
    put_u32(out, witness.opcode);
    put_u64(out, witness.seq_no);
    put_u64(out, witness.token);
    put_u64(out, witness.lba);
    put_u32(out, witness.block_count);
    put_u32(out, witness.evidence_count);
    put_digest(out, &witness.precondition_digest);
    put_digest(out, &witness.payload_digest);
}

fn encode_commit_receipt(out: &mut Vec<u8>, receipt: &StorageCommitReceiptV1) {
    put_u32(out, receipt.version);
    put_u16(out, receipt.status);
    put_u16(out, receipt.corruption_code);
    put_u32(out, receipt.namespace_id);
    put_u32(out, receipt.reserved0);
    put_u64(out, receipt.seq_no);
    put_u64(out, receipt.token);
    put_digest(out, &receipt.witness_digest);
    put_digest(out, &receipt.committed_digest);
}

fn encode_replay_receipt(out: &mut Vec<u8>, receipt: &StorageReplayReceiptV1) {
    put_u32(out, receipt.version);
    put_u16(out, receipt.status);
    put_u16(out, receipt.rejection_code);
    put_u32(out, receipt.namespace_id);
    put_u32(out, receipt.reserved0);
    put_u64(out, receipt.journal_epoch);
    put_u32(out, receipt.replayed_record_count);
    put_u32(out, receipt.rejected_record_count);
    put_u64(out, receipt.last_record_seq);
    put_digest(out, &receipt.replay_digest);
    put_digest(out, &receipt.evidence_digest);
}

fn encode_corruption_report(out: &mut Vec<u8>, report: &StorageCorruptionReportV1) {
    put_u32(out, report.version);
    put_u16(out, report.corruption_code);
    put_u16(out, report.reserved0);
    put_u32(out, report.namespace_id);
    put_u64(out, report.journal_epoch);
    put_u64(out, report.seq_no);
    put_u64(out, report.token);
    put_digest(out, &report.expected_digest);
    put_digest(out, &report.observed_digest);
    put_u32(out, 0);
}

fn decode_journal_record(reader: &mut ByteReader<'_>) -> SnapshotResult<StorageJournalRecordV1> {
    Ok(StorageJournalRecordV1 {
        version: reader.u32()?,
        record_type: reader.u16()?,
        flags: reader.u16()?,
        namespace_id: reader.u32()?,
        reserved0: reader.u32()?,
        journal_epoch: reader.u64()?,
        record_seq: reader.u64()?,
        storage_seq_no: reader.u64()?,
        token: reader.u64()?,
        prev_record_hash: reader.digest()?,
        payload_digest: reader.digest()?,
        record_hash: reader.digest()?,
    })
}

fn decode_commit_witness(reader: &mut ByteReader<'_>) -> SnapshotResult<StorageCommitWitnessV1> {
    Ok(StorageCommitWitnessV1 {
        version: reader.u32()?,
        flags: reader.u32()?,
        namespace_id: reader.u32()?,
        opcode: reader.u32()?,
        seq_no: reader.u64()?,
        token: reader.u64()?,
        lba: reader.u64()?,
        block_count: reader.u32()?,
        evidence_count: reader.u32()?,
        precondition_digest: reader.digest()?,
        payload_digest: reader.digest()?,
    })
}

fn decode_commit_receipt(reader: &mut ByteReader<'_>) -> SnapshotResult<StorageCommitReceiptV1> {
    Ok(StorageCommitReceiptV1 {
        version: reader.u32()?,
        status: reader.u16()?,
        corruption_code: reader.u16()?,
        namespace_id: reader.u32()?,
        reserved0: reader.u32()?,
        seq_no: reader.u64()?,
        token: reader.u64()?,
        witness_digest: reader.digest()?,
        committed_digest: reader.digest()?,
    })
}

fn decode_replay_receipt(reader: &mut ByteReader<'_>) -> SnapshotResult<StorageReplayReceiptV1> {
    Ok(StorageReplayReceiptV1 {
        version: reader.u32()?,
        status: reader.u16()?,
        rejection_code: reader.u16()?,
        namespace_id: reader.u32()?,
        reserved0: reader.u32()?,
        journal_epoch: reader.u64()?,
        replayed_record_count: reader.u32()?,
        rejected_record_count: reader.u32()?,
        last_record_seq: reader.u64()?,
        replay_digest: reader.digest()?,
        evidence_digest: reader.digest()?,
    })
}

fn decode_corruption_report(
    reader: &mut ByteReader<'_>,
) -> SnapshotResult<StorageCorruptionReportV1> {
    let report = StorageCorruptionReportV1 {
        version: reader.u32()?,
        corruption_code: reader.u16()?,
        reserved0: reader.u16()?,
        namespace_id: reader.u32()?,
        journal_epoch: reader.u64()?,
        seq_no: reader.u64()?,
        token: reader.u64()?,
        expected_digest: reader.digest()?,
        observed_digest: reader.digest()?,
    };
    if reader.u32()? != 0 {
        return Err(AuthoritySnapshotError::InvalidLength);
    }
    Ok(report)
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn take(&mut self, len: usize) -> SnapshotResult<&'a [u8]> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(AuthoritySnapshotError::InvalidLength)?;
        if end > self.bytes.len() {
            return Err(AuthoritySnapshotError::InvalidLength);
        }
        let out = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(out)
    }

    fn u16(&mut self) -> SnapshotResult<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> SnapshotResult<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> SnapshotResult<u64> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn digest(&mut self) -> SnapshotResult<[u8; 32]> {
        let bytes = self.take(32)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(bytes);
        Ok(out)
    }
}

fn finalize_digest(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_core::evidence;
    use crate::storage_core::journal::StorageJournal;
    use abi::storage::{
        STORAGE_COMPLETION_STATUS_OK, STORAGE_CORRUPTION_PRECONDITION_MISSING,
        STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION, STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT,
        STORAGE_JOURNAL_RECORD_WRITE_INTENT, StorageOpcode,
    };

    fn accepted_records() -> Vec<StorageJournalRecordV1> {
        let mut journal = StorageJournal::new();
        journal.append(
            7,
            3,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        journal.append(7, 3, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);
        journal.append(7, 3, STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT, 10, 20, [3; 32]);
        journal.records().to_vec()
    }

    fn witness_and_receipt() -> (StorageCommitWitnessV1, StorageCommitReceiptV1) {
        let witness = StorageCommitWitnessV1 {
            version: abi::storage::STORAGE_COMMIT_WITNESS_VERSION_V1,
            flags: abi::storage::STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE
                | abi::storage::STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
            namespace_id: 7,
            opcode: StorageOpcode::Write as u32,
            seq_no: 10,
            token: 20,
            lba: 4,
            block_count: 1,
            evidence_count: 1,
            precondition_digest: [4; 32],
            payload_digest: [5; 32],
        };
        let receipt =
            evidence::build_commit_receipt(&witness, STORAGE_COMPLETION_STATUS_OK, [5; 32]);
        (witness, receipt)
    }

    #[test]
    fn snapshot_encode_decode_round_trips_structured_authority_state() {
        let records = accepted_records();
        let (witness, receipt) = witness_and_receipt();
        let replay = recovery::accepted_replay_receipt_from_journal(&records).expect("replay");
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            Some(replay),
        );

        let encoded = snapshot.encode_for_device().expect("encode");
        assert_eq!(encoded.len(), AUTHORITY_SNAPSHOT_BYTE_BUDGET);
        let decoded =
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked)
                .expect("decode");

        assert_eq!(decoded.records, records);
        assert_eq!(decoded.commit_witness, Some(witness));
        assert_eq!(decoded.commit_receipt, Some(receipt));
        assert_eq!(decoded.replay_receipt, Some(replay));
        assert!(decoded.evidence_lane.disk_backed);
        assert!(decoded.evidence_lane.acceptance_eligible);
    }

    #[test]
    fn snapshot_decode_rejects_invalid_magic_and_digest() {
        let records = accepted_records();
        let (witness, receipt) = witness_and_receipt();
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            None,
        );
        let mut encoded = snapshot.encode_for_device().expect("encode");

        encoded[0] = b'X';
        assert_eq!(
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked),
            Err(AuthoritySnapshotError::InvalidMagic)
        );

        let mut encoded = snapshot.encode_for_device().expect("encode");
        encoded[AUTHORITY_SNAPSHOT_HEADER_LEN] ^= 0x80;
        assert_eq!(
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked),
            Err(AuthoritySnapshotError::DigestMismatch)
        );
    }

    #[test]
    fn accepted_replay_is_generated_from_persisted_snapshot() {
        let records = accepted_records();
        let (witness, receipt) = witness_and_receipt();
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            None,
        );
        let encoded = snapshot.encode_for_device().expect("encode");
        let mut decoded =
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked)
                .expect("decode");

        let replay = decoded
            .accepted_replay_from_validated_snapshot()
            .expect("accepted replay");
        assert_eq!(replay.namespace_id, 7);
        assert_eq!(replay.journal_epoch, 3);
        assert_eq!(replay.replayed_record_count, records.len() as u32);
        assert!(!decoded.evidence_lane.acceptance_eligible);

        let mut storage = StorageOs::default();
        storage
            .apply_authority_snapshot(&mut decoded)
            .expect("apply snapshot");
        assert_eq!(storage.last_accepted_replay_receipt, Some(replay));
        assert_eq!(storage.last_commit_receipt, Some(receipt));
        assert!(
            !storage
                .authority_journal
                .evidence_lane()
                .acceptance_eligible
        );
    }

    #[test]
    fn snapshot_decode_and_apply_reject_receipt_without_witness() {
        let records = accepted_records();
        let (_witness, receipt) = witness_and_receipt();
        let replay = recovery::accepted_replay_receipt_from_journal(&records).expect("replay");
        let snapshot =
            StorageAuthoritySnapshot::from_parts(&records, None, Some(receipt), None, Some(replay));
        let encoded = snapshot.encode_for_device().expect("encode");

        assert_eq!(
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked),
            Err(AuthoritySnapshotError::MissingCommitWitness)
        );

        let mut decoded_like_snapshot =
            StorageAuthoritySnapshot::from_parts(&records, None, Some(receipt), None, Some(replay));
        let mut storage = StorageOs::default();
        assert!(
            storage
                .apply_authority_snapshot(&mut decoded_like_snapshot)
                .is_err()
        );
        assert!(storage.last_commit_witness.is_none());
        assert!(storage.last_commit_receipt.is_none());
        assert!(storage.last_accepted_replay_receipt.is_none());
        assert!(
            !storage
                .authority_journal
                .evidence_lane()
                .acceptance_eligible
        );
    }

    #[test]
    fn snapshot_decode_and_apply_reject_receipt_witness_mismatch() {
        let records = accepted_records();
        let (witness, mut receipt) = witness_and_receipt();
        receipt.committed_digest[0] ^= 0x5a;
        let replay = recovery::accepted_replay_receipt_from_journal(&records).expect("replay");
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            Some(replay),
        );
        let encoded = snapshot.encode_for_device().expect("encode");

        assert_eq!(
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked),
            Err(AuthoritySnapshotError::InvalidCommitReceipt)
        );

        let mut decoded_like_snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            Some(replay),
        );
        let mut storage = StorageOs::default();
        assert!(
            storage
                .apply_authority_snapshot(&mut decoded_like_snapshot)
                .is_err()
        );
        assert!(storage.last_commit_witness.is_none());
        assert!(storage.last_commit_receipt.is_none());
        assert!(storage.last_accepted_replay_receipt.is_none());
        assert!(
            !storage
                .authority_journal
                .evidence_lane()
                .acceptance_eligible
        );
    }

    #[test]
    fn quarantine_report_survives_encode_decode_and_clears_receipt() {
        let records = accepted_records();
        let (witness, receipt) = witness_and_receipt();
        let report = StorageCorruptionReportV1 {
            version: abi::storage::STORAGE_CORRUPTION_REPORT_VERSION_V1,
            corruption_code: STORAGE_CORRUPTION_PRECONDITION_MISSING,
            reserved0: 0,
            namespace_id: 7,
            journal_epoch: 3,
            seq_no: 10,
            token: 20,
            expected_digest: [6; 32],
            observed_digest: [7; 32],
        };
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            Some(report),
            None,
        );
        let encoded = snapshot.encode_for_device().expect("encode");
        let decoded =
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::DeviceBacked)
                .expect("decode");

        assert_eq!(decoded.quarantine_report, Some(report));
        assert!(decoded.commit_witness.is_none());
        assert!(decoded.commit_receipt.is_none());
        assert!(!decoded.evidence_lane.acceptance_eligible);
    }

    #[test]
    fn in_memory_diagnostic_lane_is_not_acceptance_eligible() {
        let records = accepted_records();
        let (witness, receipt) = witness_and_receipt();
        let snapshot = StorageAuthoritySnapshot::from_parts(
            &records,
            Some(witness),
            Some(receipt),
            None,
            None,
        );
        let encoded = snapshot.encode_for_device().expect("encode");
        let decoded =
            StorageAuthoritySnapshot::decode(&encoded, AuthoritySnapshotSource::InMemoryDiagnostic)
                .expect("decode");

        assert!(!decoded.evidence_lane.disk_backed);
        assert!(!decoded.evidence_lane.acceptance_eligible);
        assert!(!snapshot_journal_evidence_lane(&decoded).acceptance_eligible);
    }

    #[test]
    fn authority_snapshot_io_chunks_cover_fixed_region_with_bounded_requests() {
        let chunks: Vec<_> = authority_snapshot_io_chunks().collect();

        assert_eq!(
            chunks.len(),
            AUTHORITY_SNAPSHOT_BLOCKS as usize / AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS as usize
        );
        assert_eq!(chunks.first().expect("first chunk").lba, 8192);
        assert_eq!(chunks.last().expect("last chunk").lba, 8312);

        let mut expected_lba = AUTHORITY_SNAPSHOT_START_LBA;
        let mut expected_offset = 0usize;
        let mut total_blocks = 0u32;
        let mut total_bytes = 0usize;
        for chunk in chunks {
            assert_eq!(chunk.lba, expected_lba);
            assert_eq!(chunk.byte_offset, expected_offset);
            assert!(chunk.blocks > 0);
            assert!(chunk.blocks <= AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS);
            assert_eq!(chunk.byte_len, chunk.blocks as usize * 512);

            expected_lba += chunk.blocks as u64;
            expected_offset += chunk.byte_len;
            total_blocks += chunk.blocks;
            total_bytes += chunk.byte_len;
        }

        assert_eq!(total_blocks, AUTHORITY_SNAPSHOT_BLOCKS);
        assert_eq!(total_bytes, AUTHORITY_SNAPSHOT_BYTE_BUDGET);
        assert_eq!(expected_lba, AUTHORITY_SNAPSHOT_START_LBA + 128);
    }

    #[test]
    fn snapshot_encoding_keeps_fixed_region_abi_while_io_is_chunked() {
        let records = accepted_records();
        let snapshot = StorageAuthoritySnapshot::from_parts(&records, None, None, None, None);
        let encoded = snapshot.encode_for_device().expect("encode");
        let first_chunk = authority_snapshot_io_chunks()
            .next()
            .expect("first authority snapshot chunk");

        assert_eq!(encoded.len(), 64 * 1024);
        assert_eq!(AUTHORITY_SNAPSHOT_START_LBA, 8192);
        assert_eq!(AUTHORITY_SNAPSHOT_BLOCKS, 128);
        assert_eq!(AUTHORITY_SNAPSHOT_BYTE_BUDGET, 64 * 1024);
        assert_eq!(first_chunk.blocks, 8);
        assert_eq!(first_chunk.byte_len, 4 * 1024);
    }

    #[test]
    fn authority_snapshot_region_write_requires_exact_fixed_length() {
        let exact = vec![0u8; AUTHORITY_SNAPSHOT_BYTE_BUDGET];
        let short = vec![0u8; AUTHORITY_SNAPSHOT_BYTE_BUDGET - 1];
        let long = vec![0u8; AUTHORITY_SNAPSHOT_BYTE_BUDGET + 1];

        assert_eq!(validate_authority_snapshot_region_len(&exact), Ok(()));
        assert_eq!(
            validate_authority_snapshot_region_len(&short),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            validate_authority_snapshot_region_len(&long),
            Err(Error::InvalidArgument)
        );
    }

    #[test]
    fn authority_snapshot_active_blocks_follow_header_total_len() {
        let records = accepted_records();
        let snapshot = StorageAuthoritySnapshot::from_parts(&records, None, None, None, None);
        let encoded = snapshot.encode_for_device().expect("encode");

        assert_eq!(
            authority_snapshot_active_bytes(&encoded),
            Ok(AUTHORITY_SNAPSHOT_HEADER_LEN + records.len() * 144)
        );
        assert_eq!(authority_snapshot_active_blocks(&encoded), Ok(2));
        assert!(
            authority_snapshot_active_bytes(&encoded).unwrap() < AUTHORITY_SNAPSHOT_BYTE_BUDGET
        );
    }

    #[test]
    fn authority_snapshot_active_blocks_reject_invalid_header_shape() {
        let records = accepted_records();
        let snapshot = StorageAuthoritySnapshot::from_parts(&records, None, None, None, None);
        let encoded = snapshot.encode_for_device().expect("encode");

        let mut bad_magic = encoded.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            authority_snapshot_active_blocks(&bad_magic),
            Err(Error::InvalidArgument)
        );

        let mut bad_total_len = encoded.clone();
        bad_total_len[16..20]
            .copy_from_slice(&((AUTHORITY_SNAPSHOT_BYTE_BUDGET as u32) + 1).to_le_bytes());
        assert_eq!(
            authority_snapshot_active_blocks(&bad_total_len),
            Err(Error::InvalidArgument)
        );

        let mut bad_budget = encoded;
        bad_budget[40..44].copy_from_slice(&(4096u32).to_le_bytes());
        assert_eq!(
            authority_snapshot_active_blocks(&bad_budget),
            Err(Error::InvalidArgument)
        );
    }

    #[test]
    fn authority_snapshot_write_order_commits_header_chunk_last() {
        let seed = accepted_records();
        let mut records = Vec::new();
        for idx in 0..40u64 {
            let mut record = seed[(idx as usize) % seed.len()];
            record.record_seq = idx + 1;
            record.storage_seq_no = idx + 1;
            records.push(record);
        }
        let snapshot = StorageAuthoritySnapshot::from_parts(&records, None, None, None, None);
        let encoded = snapshot.encode_for_device().expect("encode");
        let order = authority_snapshot_write_order(&encoded).expect("write order");

        assert!(
            authority_snapshot_active_blocks(&encoded).unwrap()
                > AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS
        );
        assert_eq!(
            order.last().expect("header chunk is written last").lba,
            AUTHORITY_SNAPSHOT_START_LBA
        );
        assert_eq!(order.last().expect("header chunk").byte_offset, 0);
        assert!(
            order
                .iter()
                .take(order.len().saturating_sub(1))
                .all(|chunk| chunk.lba > AUTHORITY_SNAPSHOT_START_LBA)
        );
    }

    #[test]
    fn authority_snapshot_read_order_uses_header_before_active_payload() {
        let records = accepted_records();
        let snapshot = StorageAuthoritySnapshot::from_parts(&records, None, None, None, None);
        let encoded = snapshot.encode_for_device().expect("encode");
        let order = authority_snapshot_read_order(&encoded).expect("read order");

        assert_eq!(authority_snapshot_active_blocks(&encoded), Ok(2));
        assert_eq!(order.len(), 2);
        assert_eq!(order[0].lba, AUTHORITY_SNAPSHOT_START_LBA);
        assert_eq!(order[0].blocks, 1);
        assert_eq!(order[1].lba, AUTHORITY_SNAPSHOT_START_LBA + 1);
        assert_eq!(order[1].blocks, 1);

        let seed = accepted_records();
        let mut larger_records = Vec::new();
        for idx in 0..40u64 {
            let mut record = seed[(idx as usize) % seed.len()];
            record.record_seq = idx + 1;
            record.storage_seq_no = idx + 1;
            larger_records.push(record);
        }
        let larger = StorageAuthoritySnapshot::from_parts(&larger_records, None, None, None, None);
        let larger_encoded = larger.encode_for_device().expect("encode larger");
        let larger_order = authority_snapshot_read_order(&larger_encoded).expect("read order");

        assert!(
            authority_snapshot_active_blocks(&larger_encoded).unwrap()
                > AUTHORITY_SNAPSHOT_IO_CHUNK_BLOCKS
        );
        assert_eq!(larger_order[0].lba, AUTHORITY_SNAPSHOT_START_LBA);
        assert_eq!(larger_order[0].blocks, 1);
        assert!(
            larger_order
                .iter()
                .skip(1)
                .all(|chunk| chunk.lba > AUTHORITY_SNAPSHOT_START_LBA)
        );
    }
}

use crate::storage_core::runtime::try_copy;
use crate::storage_log;
use abi::storage::{
    STORAGE_FLUSH_SEAL_FLAG_DURABLE_MUTATION, STORAGE_FLUSH_SEAL_FLAG_EMPTY,
    STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS, STORAGE_FLUSH_SEAL_VERSION_V1,
    STORAGE_JOURNAL_RECORD_VERSION_V1, STORAGE_JOURNAL_SEGMENT_HEADER_VERSION_V1,
    StorageFlushSealV1, StorageJournalRecordV1, StorageJournalSegmentHeaderV1,
};
use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use heapless::String;
use libos_common::Error;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageJournalError {
    InvalidVersion,
    NamespaceEpochMismatch,
    SequenceGap,
    PreviousHashMismatch,
    RecordHashMismatch,
    EmptySealMismatch,
    SealDigestMismatch,
}

pub const STORAGE_JOURNAL_BACKING_IN_MEMORY_HASH_CHAIN: &str = "in_memory_hash_chain";
pub const STORAGE_JOURNAL_BACKING_VIRTIO_AUTHORITY_SNAPSHOT: &str = "virtio_blk_authority_snapshot";
pub const STORAGE_JOURNAL_ROLE_AUTHORITY_SNAPSHOT: &str = "authority_snapshot";
pub const STORAGE_JOURNAL_ROLE_DIAGNOSTIC_FALLBACK: &str = "diagnostic_fallback";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageJournalEvidenceLane {
    pub backing: &'static str,
    pub role: &'static str,
    pub acceptance_eligible: bool,
}

#[derive(Clone, Debug)]
pub struct StorageJournal {
    chains: Vec<StorageJournalChain>,
    records: Vec<StorageJournalRecordV1>,
    evidence_lane: StorageJournalEvidenceLane,
}

#[derive(Clone, Debug)]
struct StorageJournalChain {
    header: StorageJournalSegmentHeaderV1,
    records: Vec<StorageJournalRecordV1>,
    last_hash: [u8; 32],
    sealed_record_count: u64,
    next_record_seq: u64,
    next_flush_seq: u64,
}

impl Default for StorageJournal {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageJournal {
    pub fn new() -> Self {
        Self {
            chains: Vec::new(),
            records: Vec::new(),
            evidence_lane: StorageJournalEvidenceLane {
                backing: STORAGE_JOURNAL_BACKING_IN_MEMORY_HASH_CHAIN,
                role: STORAGE_JOURNAL_ROLE_DIAGNOSTIC_FALLBACK,
                acceptance_eligible: false,
            },
        }
    }

    /// Room for `additional` records of one chain. After `Ok` that many
    /// appends to the chain do not allocate, so work that passed this check is
    /// never cut short between two of its records.
    pub(super) fn try_reserve(
        &mut self,
        namespace_id: u32,
        journal_epoch: u64,
        additional: usize,
    ) -> Result<(), TryReserveError> {
        self.records.try_reserve(additional)?;
        self.chains.try_reserve(1)?;
        self.chain_mut(namespace_id, journal_epoch)
            .records
            .try_reserve(additional)
    }

    /// A copy with room for `additional` records of one chain and no other
    /// spare capacity: a save holds the committed journal and this copy at the
    /// same time, so doubled capacities would multiply its peak.
    pub(super) fn try_clone_with_room(
        &self,
        namespace_id: u32,
        journal_epoch: u64,
        additional: usize,
    ) -> Result<Self, TryReserveError> {
        let mut chains = Vec::new();
        chains.try_reserve_exact(self.chains.len() + 1)?;
        for chain in &self.chains {
            let grows = chain.header.namespace_id == namespace_id
                && chain.header.journal_epoch == journal_epoch;
            chains.push(StorageJournalChain {
                records: try_copy(&chain.records, if grows { additional } else { 0 })?,
                ..*chain
            });
        }
        let mut copy = Self {
            chains,
            records: try_copy(&self.records, additional)?,
            evidence_lane: self.evidence_lane,
        };
        if additional > 0 {
            copy.chain_mut(namespace_id, journal_epoch)
                .records
                .try_reserve_exact(additional)?;
        }
        Ok(copy)
    }

    pub fn append(
        &mut self,
        namespace_id: u32,
        journal_epoch: u64,
        record_type: u16,
        storage_seq_no: u64,
        token: u64,
        payload_digest: [u8; 32],
    ) -> StorageJournalRecordV1 {
        let record = self.chain_mut(namespace_id, journal_epoch).append(
            record_type,
            storage_seq_no,
            token,
            payload_digest,
        );
        self.records.push(record);
        record
    }

    pub fn seal_flush(
        &mut self,
        namespace_id: u32,
        journal_epoch: u64,
        storage_seq_no: u64,
    ) -> Result<StorageFlushSealV1, StorageJournalError> {
        self.chain_mut(namespace_id, journal_epoch)
            .seal_flush(storage_seq_no)
    }

    pub fn records(&self) -> &[StorageJournalRecordV1] {
        &self.records
    }

    pub fn records_for(&self, namespace_id: u32, journal_epoch: u64) -> &[StorageJournalRecordV1] {
        self.chain(namespace_id, journal_epoch)
            .map(|chain| chain.records())
            .unwrap_or(&[])
    }

    /// Replace only the compacted chain. Other namespaces keep their records
    /// and their in-memory sequence and flush cursors.
    pub(super) fn remove_chain(&mut self, namespace_id: u32, journal_epoch: u64) {
        self.chains.retain(|chain| {
            chain.header.namespace_id != namespace_id || chain.header.journal_epoch != journal_epoch
        });
        self.records.retain(|record| {
            record.namespace_id != namespace_id || record.journal_epoch != journal_epoch
        });
    }

    pub fn evidence_lane(&self) -> StorageJournalEvidenceLane {
        self.evidence_lane
    }

    /// Restore one chain. A chain that does not validate and a heap that
    /// cannot hold it are the same to the caller: nothing is restored.
    pub fn from_validated_records(
        records: &[StorageJournalRecordV1],
        evidence_lane: StorageJournalEvidenceLane,
    ) -> libos_common::Result<Self> {
        validate_journal_chain(records).map_err(|_| Error::IOError)?;
        if records.is_empty() {
            return Ok(Self {
                chains: Vec::new(),
                records: Vec::new(),
                evidence_lane,
            });
        }

        let first = records[0];
        let mut chain = StorageJournalChain::new(first.namespace_id, first.journal_epoch);
        chain.records = try_copy(records, 0).map_err(|_| Error::IOError)?;
        chain.last_hash = records
            .last()
            .map(|record| record.record_hash)
            .unwrap_or([0; 32]);
        chain.next_record_seq = records
            .last()
            .map(|record| record.record_seq.saturating_add(1))
            .unwrap_or(1);

        let mut chains = Vec::new();
        chains.try_reserve_exact(1).map_err(|_| Error::IOError)?;
        chains.push(chain);
        Ok(Self {
            chains,
            records: try_copy(records, 0).map_err(|_| Error::IOError)?,
            evidence_lane,
        })
    }

    pub fn last_hash(&self) -> [u8; 32] {
        self.records
            .last()
            .map(|record| record.record_hash)
            .unwrap_or([0; 32])
    }

    fn chain(&self, namespace_id: u32, journal_epoch: u64) -> Option<&StorageJournalChain> {
        self.chains.iter().find(|chain| {
            chain.header.namespace_id == namespace_id && chain.header.journal_epoch == journal_epoch
        })
    }

    fn chain_mut(&mut self, namespace_id: u32, journal_epoch: u64) -> &mut StorageJournalChain {
        if let Some(index) = self.chains.iter().position(|chain| {
            chain.header.namespace_id == namespace_id && chain.header.journal_epoch == journal_epoch
        }) {
            return &mut self.chains[index];
        }
        self.chains
            .push(StorageJournalChain::new(namespace_id, journal_epoch));
        self.chains
            .last_mut()
            .expect("journal chain was just pushed")
    }
}

impl StorageJournalChain {
    fn new(namespace_id: u32, journal_epoch: u64) -> Self {
        Self {
            header: StorageJournalSegmentHeaderV1 {
                version: STORAGE_JOURNAL_SEGMENT_HEADER_VERSION_V1,
                flags: 0,
                namespace_id,
                reserved0: 0,
                journal_epoch,
                segment_seq: 1,
                base_record_seq: 1,
                prev_segment_hash: [0; 32],
            },
            records: Vec::new(),
            last_hash: [0; 32],
            sealed_record_count: 0,
            next_record_seq: 1,
            next_flush_seq: 1,
        }
    }

    fn append(
        &mut self,
        record_type: u16,
        storage_seq_no: u64,
        token: u64,
        payload_digest: [u8; 32],
    ) -> StorageJournalRecordV1 {
        let mut record = StorageJournalRecordV1 {
            version: STORAGE_JOURNAL_RECORD_VERSION_V1,
            record_type,
            flags: 0,
            namespace_id: self.header.namespace_id,
            reserved0: 0,
            journal_epoch: self.header.journal_epoch,
            record_seq: self.next_record_seq,
            storage_seq_no,
            token,
            prev_record_hash: self.last_hash,
            payload_digest,
            record_hash: [0; 32],
        };
        record.record_hash = digest_journal_record(&record);
        self.last_hash = record.record_hash;
        self.next_record_seq = self.next_record_seq.saturating_add(1);
        self.records.push(record);
        record
    }

    fn seal_flush(
        &mut self,
        storage_seq_no: u64,
    ) -> Result<StorageFlushSealV1, StorageJournalError> {
        validate_journal_chain(&self.records)?;
        let durable_count = self.records.len() as u64;
        let unsealed_count = durable_count.saturating_sub(self.sealed_record_count);
        let flags = if unsealed_count == 0 {
            STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS
        } else {
            STORAGE_FLUSH_SEAL_FLAG_DURABLE_MUTATION
        };
        let segment_root = if durable_count == 0 {
            [0; 32]
        } else {
            self.last_hash
        };
        let mut seal = StorageFlushSealV1 {
            version: STORAGE_FLUSH_SEAL_VERSION_V1,
            flags,
            namespace_id: self.header.namespace_id,
            reserved0: 0,
            journal_epoch: self.header.journal_epoch,
            segment_seq: self.header.segment_seq,
            device_flush_seq: storage_seq_no,
            sealed_record_count: durable_count,
            segment_root,
            seal_digest: [0; 32],
        };
        seal.seal_digest = digest_flush_seal(&seal);
        validate_flush_seal(&seal, &self.records)?;
        self.sealed_record_count = durable_count;
        self.next_flush_seq = self.next_flush_seq.saturating_add(1);
        Ok(seal)
    }

    fn records(&self) -> &[StorageJournalRecordV1] {
        &self.records
    }
}

pub fn validate_journal_chain(
    records: &[StorageJournalRecordV1],
) -> Result<[u8; 32], StorageJournalError> {
    let mut expected_prev = [0u8; 32];
    let mut expected_seq = 1u64;
    let mut last_hash = [0u8; 32];
    let mut namespace_epoch = None;
    for record in records {
        if record.version != STORAGE_JOURNAL_RECORD_VERSION_V1 {
            return Err(StorageJournalError::InvalidVersion);
        }
        let record_namespace_epoch = (record.namespace_id, record.journal_epoch);
        if let Some(expected_namespace_epoch) = namespace_epoch {
            if record_namespace_epoch != expected_namespace_epoch {
                return Err(StorageJournalError::NamespaceEpochMismatch);
            }
        } else {
            namespace_epoch = Some(record_namespace_epoch);
        }
        if record.record_seq != expected_seq {
            return Err(StorageJournalError::SequenceGap);
        }
        if record.prev_record_hash != expected_prev {
            return Err(StorageJournalError::PreviousHashMismatch);
        }
        let expected_hash = digest_journal_record(record);
        if record.record_hash != expected_hash {
            return Err(StorageJournalError::RecordHashMismatch);
        }
        expected_prev = record.record_hash;
        last_hash = record.record_hash;
        expected_seq = expected_seq
            .checked_add(1)
            .ok_or(StorageJournalError::SequenceGap)?;
    }
    Ok(last_hash)
}

pub fn validate_flush_seal(
    seal: &StorageFlushSealV1,
    records: &[StorageJournalRecordV1],
) -> Result<(), StorageJournalError> {
    if seal.version != STORAGE_FLUSH_SEAL_VERSION_V1 {
        return Err(StorageJournalError::InvalidVersion);
    }
    for record in records {
        if record.namespace_id != seal.namespace_id || record.journal_epoch != seal.journal_epoch {
            return Err(StorageJournalError::NamespaceEpochMismatch);
        }
    }
    let chain_root = validate_journal_chain(records)?;
    let expected_root = if records.is_empty() {
        [0; 32]
    } else {
        chain_root
    };
    if !records.is_empty() && seal.segment_root != expected_root {
        return Err(StorageJournalError::PreviousHashMismatch);
    }
    if records.is_empty() {
        if seal.segment_root != [0; 32]
            || (seal.flags & flush_seal_no_new_records_compat_mask()) == 0
        {
            return Err(StorageJournalError::EmptySealMismatch);
        }
    } else if (seal.flags
        & (flush_seal_no_new_records_compat_mask() | STORAGE_FLUSH_SEAL_FLAG_DURABLE_MUTATION))
        == 0
    {
        return Err(StorageJournalError::EmptySealMismatch);
    }
    if seal.sealed_record_count != records.len() as u64 {
        return Err(StorageJournalError::SequenceGap);
    }
    if seal.seal_digest != digest_flush_seal(seal) {
        return Err(StorageJournalError::SealDigestMismatch);
    }
    Ok(())
}

fn flush_seal_no_new_records_compat_mask() -> u32 {
    STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS | STORAGE_FLUSH_SEAL_FLAG_EMPTY
}

pub fn digest_journal_record(record: &StorageJournalRecordV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.journal.record.v1");
    hasher.update(record.version.to_le_bytes());
    hasher.update(record.record_type.to_le_bytes());
    hasher.update(record.flags.to_le_bytes());
    hasher.update(record.namespace_id.to_le_bytes());
    hasher.update(record.journal_epoch.to_le_bytes());
    hasher.update(record.record_seq.to_le_bytes());
    hasher.update(record.storage_seq_no.to_le_bytes());
    hasher.update(record.token.to_le_bytes());
    hasher.update(record.prev_record_hash);
    hasher.update(record.payload_digest);
    finalize_digest(hasher)
}

pub fn digest_flush_seal(seal: &StorageFlushSealV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.flush_seal.v1");
    hasher.update(seal.version.to_le_bytes());
    hasher.update(seal.flags.to_le_bytes());
    hasher.update(seal.namespace_id.to_le_bytes());
    hasher.update(seal.journal_epoch.to_le_bytes());
    hasher.update(seal.segment_seq.to_le_bytes());
    hasher.update(seal.device_flush_seq.to_le_bytes());
    hasher.update(seal.sealed_record_count.to_le_bytes());
    hasher.update(seal.segment_root);
    finalize_digest(hasher)
}

fn finalize_digest(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

fn digest_hex(digest: &[u8; 32]) -> String<64> {
    let mut out = String::<64>::new();
    for byte in digest {
        let _ = out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
        let _ = out.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

pub struct SwapArtifactLogInput<'a> {
    pub event: &'a str,
    pub namespace_id: u32,
    pub seq_no: u64,
    pub token: u64,
    pub offset: u64,
    pub len: usize,
    pub digest: Option<&'a [u8; 32]>,
    pub note: &'a str,
}

pub fn log_swap_artifact(input: SwapArtifactLogInput<'_>) {
    let SwapArtifactLogInput {
        event,
        namespace_id,
        seq_no,
        token,
        offset,
        len,
        digest,
        note,
    } = input;
    let line = storage_log::format_storage_log(storage_log::COMPONENT_STORAGEOS, event, |log| {
        log.namespace(namespace_id);
        log.seq(seq_no);
        log.token(token);
        log.hex("offset", offset);
        log.dec("len", len as u64);
        if let Some(digest) = digest {
            let digest = digest_hex(digest);
            log.note("digest", digest.as_str());
        }
        log.note("note", note);
    });
    crate::log_str(line.as_str());
}

pub fn log_backend_route(event: &str, namespace_id: u32, seq_no: u64, token: u64, note: &str) {
    let line = storage_log::format_storage_log(storage_log::COMPONENT_STORAGEOS, event, |log| {
        log.namespace(namespace_id);
        log.seq(seq_no);
        log.token(token);
        log.note("note", note);
    });
    crate::log_str(line.as_str());
}

pub fn log_recovery(event: &str, namespace_id: u32, seq_no: u64, token: u64, note: &str) {
    let line = storage_log::format_storage_log(storage_log::COMPONENT_STORAGEOS, event, |log| {
        log.namespace(namespace_id);
        log.seq(seq_no);
        log.token(token);
        log.note("note", note);
    });
    crate::log_str(line.as_str());
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::{
        STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION, STORAGE_JOURNAL_RECORD_WRITE_INTENT,
    };

    #[test]
    fn journal_new_reports_in_memory_diagnostic_lane_not_acceptance_eligible() {
        let journal = StorageJournal::new();

        assert_eq!(
            journal.evidence_lane(),
            StorageJournalEvidenceLane {
                backing: STORAGE_JOURNAL_BACKING_IN_MEMORY_HASH_CHAIN,
                role: STORAGE_JOURNAL_ROLE_DIAGNOSTIC_FALLBACK,
                acceptance_eligible: false,
            }
        );
    }

    #[test]
    fn journal_records_are_hash_chained() {
        let mut journal = StorageJournal::new();
        let first = journal.append(
            7,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        let second = journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);

        assert_eq!(second.prev_record_hash, first.record_hash);
        assert_eq!(
            validate_journal_chain(journal.records()).expect("chain"),
            second.record_hash
        );
    }

    #[test]
    fn journal_records_are_namespace_epoch_scoped() {
        let mut journal = StorageJournal::new();
        let ns7_first = journal.append(
            7,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        let ns8_first = journal.append(
            8,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            11,
            21,
            [2; 32],
        );
        let ns7_second = journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 12, 22, [3; 32]);

        assert_eq!(ns7_first.record_seq, 1);
        assert_eq!(ns8_first.record_seq, 1);
        assert_eq!(ns7_second.record_seq, 2);
        assert_eq!(ns8_first.prev_record_hash, [0; 32]);
        assert_eq!(ns7_second.prev_record_hash, ns7_first.record_hash);

        let ns7_records = journal.records_for(7, 1);
        let ns8_records = journal.records_for(8, 1);
        assert_eq!(ns7_records.len(), 2);
        assert_eq!(ns8_records.len(), 1);
        assert_eq!(
            validate_journal_chain(ns7_records).expect("ns7 chain"),
            ns7_second.record_hash
        );
        assert_eq!(
            validate_journal_chain(ns8_records).expect("ns8 chain"),
            ns8_first.record_hash
        );
        assert_eq!(
            validate_journal_chain(journal.records()),
            Err(StorageJournalError::NamespaceEpochMismatch)
        );
    }

    #[test]
    fn journal_validation_rejects_mixed_namespace_or_epoch_chain() {
        let mut journal = StorageJournal::new();
        journal.append(
            7,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);

        let mut records = journal.records_for(7, 1).to_vec();
        records[1].namespace_id = 8;
        records[1].record_hash = digest_journal_record(&records[1]);
        assert_eq!(
            validate_journal_chain(&records),
            Err(StorageJournalError::NamespaceEpochMismatch)
        );

        let mut records = journal.records_for(7, 1).to_vec();
        records[1].journal_epoch = 2;
        records[1].record_hash = digest_journal_record(&records[1]);
        assert_eq!(
            validate_journal_chain(&records),
            Err(StorageJournalError::NamespaceEpochMismatch)
        );
    }

    #[test]
    fn journal_validation_rejects_gap() {
        let mut journal = StorageJournal::new();
        journal.append(
            7,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        let mut records = journal.records().to_vec();
        records[0].record_seq = 2;
        records[0].record_hash = digest_journal_record(&records[0]);

        assert_eq!(
            validate_journal_chain(&records),
            Err(StorageJournalError::SequenceGap)
        );
    }

    #[test]
    fn journal_validation_rejects_prev_hash_mismatch() {
        let mut journal = StorageJournal::new();
        journal.append(
            7,
            1,
            STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
            10,
            20,
            [1; 32],
        );
        journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);
        let mut records = journal.records().to_vec();
        records[1].prev_record_hash = [9; 32];
        records[1].record_hash = digest_journal_record(&records[1]);

        assert_eq!(
            validate_journal_chain(&records),
            Err(StorageJournalError::PreviousHashMismatch)
        );
    }

    #[test]
    fn flush_seal_binds_current_segment_root() {
        let mut journal = StorageJournal::new();
        journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);
        let seal = journal.seal_flush(7, 1, 10).expect("seal");

        assert_eq!(seal.segment_root, journal.last_hash());
        assert!(validate_flush_seal(&seal, journal.records()).is_ok());
    }

    #[test]
    fn flush_seal_rejects_tampered_digest() {
        let mut journal = StorageJournal::new();
        journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);
        let mut seal = journal.seal_flush(7, 1, 10).expect("seal");
        seal.seal_digest = [8; 32];

        assert_eq!(
            validate_flush_seal(&seal, journal.records()),
            Err(StorageJournalError::SealDigestMismatch)
        );
    }

    #[test]
    fn flush_seal_repeated_without_new_records_uses_no_new_records_and_stays_chain_bound() {
        let mut journal = StorageJournal::new();
        journal.append(7, 1, STORAGE_JOURNAL_RECORD_WRITE_INTENT, 10, 20, [2; 32]);
        let first = journal.seal_flush(7, 1, 10).expect("first seal");
        let second = journal.seal_flush(7, 1, 11).expect("second seal");

        assert_eq!(first.segment_root, second.segment_root);
        assert_eq!(second.flags, STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS);
        assert_eq!(second.flags & STORAGE_FLUSH_SEAL_FLAG_EMPTY, second.flags);
        assert!(validate_flush_seal(&second, journal.records()).is_ok());
    }
}

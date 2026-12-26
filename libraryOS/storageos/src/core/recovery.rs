use crate::storage_core::journal;
use abi::storage::{
    STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT, STORAGE_REPLAY_RECEIPT_VERSION_V1,
    STORAGE_REPLAY_STATUS_ACCEPTED, StorageJournalRecordV1, StorageReplayReceiptV1,
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageReplayError {
    MissingPrecondition,
    DigestMismatch,
    JournalGap,
    NamespaceEpochMismatch,
}

pub fn accepted_replay_receipt_from_journal(
    records: &[StorageJournalRecordV1],
) -> Result<StorageReplayReceiptV1, StorageReplayError> {
    let first = records
        .first()
        .ok_or(StorageReplayError::MissingPrecondition)?;
    let chain_root = journal::validate_journal_chain(records).map_err(map_journal_error)?;
    if chain_root == [0; 32] {
        return Err(StorageReplayError::DigestMismatch);
    }
    let namespace_id = first.namespace_id;
    let journal_epoch = first.journal_epoch;
    let mut has_commit_receipt = false;
    for record in records {
        if record.namespace_id != namespace_id || record.journal_epoch != journal_epoch {
            return Err(StorageReplayError::NamespaceEpochMismatch);
        }
        if record.record_type == STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT {
            if record.payload_digest == [0; 32] {
                return Err(StorageReplayError::MissingPrecondition);
            }
            has_commit_receipt = true;
        }
    }
    if !has_commit_receipt {
        return Err(StorageReplayError::MissingPrecondition);
    }
    let last_record_seq = records
        .last()
        .ok_or(StorageReplayError::MissingPrecondition)?
        .record_seq;
    let replayed_record_count =
        u32::try_from(records.len()).map_err(|_| StorageReplayError::JournalGap)?;
    let evidence_digest = accepted_replay_evidence_digest(
        namespace_id,
        journal_epoch,
        last_record_seq,
        replayed_record_count,
        &chain_root,
    );
    let replay_digest = accepted_replay_digest(
        namespace_id,
        journal_epoch,
        last_record_seq,
        replayed_record_count,
        &evidence_digest,
    );
    Ok(StorageReplayReceiptV1 {
        version: STORAGE_REPLAY_RECEIPT_VERSION_V1,
        status: STORAGE_REPLAY_STATUS_ACCEPTED,
        rejection_code: 0,
        namespace_id,
        reserved0: 0,
        journal_epoch,
        replayed_record_count,
        rejected_record_count: 0,
        last_record_seq,
        replay_digest,
        evidence_digest,
    })
}

/// Typed fail-closed replay receipt for `(namespace_id, seq_no, token)` work
/// whose effect cannot be proven from journal evidence.
pub fn fail_closed_replay_receipt(
    work: Option<(u32, u64, u64)>,
    status: u16,
) -> StorageReplayReceiptV1 {
    let (namespace_id, seq_no, token) = work.unwrap_or((0, 0, 0));
    let evidence_digest = replay_evidence_digest(namespace_id, seq_no, token, status);
    StorageReplayReceiptV1 {
        version: STORAGE_REPLAY_RECEIPT_VERSION_V1,
        status,
        rejection_code: status,
        namespace_id,
        reserved0: 0,
        journal_epoch: 0,
        replayed_record_count: 0,
        rejected_record_count: 1,
        last_record_seq: 0,
        replay_digest: evidence_digest,
        evidence_digest,
    }
}

fn map_journal_error(error: journal::StorageJournalError) -> StorageReplayError {
    match error {
        journal::StorageJournalError::SequenceGap
        | journal::StorageJournalError::PreviousHashMismatch => StorageReplayError::JournalGap,
        journal::StorageJournalError::NamespaceEpochMismatch => {
            StorageReplayError::NamespaceEpochMismatch
        }
        journal::StorageJournalError::InvalidVersion
        | journal::StorageJournalError::RecordHashMismatch
        | journal::StorageJournalError::EmptySealMismatch
        | journal::StorageJournalError::SealDigestMismatch => StorageReplayError::DigestMismatch,
    }
}

fn accepted_replay_evidence_digest(
    namespace_id: u32,
    journal_epoch: u64,
    last_record_seq: u64,
    replayed_record_count: u32,
    chain_root: &[u8; 32],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.recovery.accepted.evidence.v1");
    hasher.update(namespace_id.to_le_bytes());
    hasher.update(journal_epoch.to_le_bytes());
    hasher.update(last_record_seq.to_le_bytes());
    hasher.update(replayed_record_count.to_le_bytes());
    hasher.update(chain_root);
    finalize_digest(hasher)
}

fn accepted_replay_digest(
    namespace_id: u32,
    journal_epoch: u64,
    last_record_seq: u64,
    replayed_record_count: u32,
    evidence_digest: &[u8; 32],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.recovery.accepted.replay.v1");
    hasher.update(namespace_id.to_le_bytes());
    hasher.update(journal_epoch.to_le_bytes());
    hasher.update(last_record_seq.to_le_bytes());
    hasher.update(replayed_record_count.to_le_bytes());
    hasher.update(STORAGE_REPLAY_STATUS_ACCEPTED.to_le_bytes());
    hasher.update(evidence_digest);
    finalize_digest(hasher)
}

fn replay_evidence_digest(namespace_id: u32, seq_no: u64, token: u64, status: u16) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.recovery.fail_closed.v1");
    hasher.update(namespace_id.to_le_bytes());
    hasher.update(seq_no.to_le_bytes());
    hasher.update(token.to_le_bytes());
    hasher.update(status.to_le_bytes());
    finalize_digest(hasher)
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
    use crate::storage_core::journal::StorageJournal;
    use abi::storage::{
        STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION, STORAGE_JOURNAL_RECORD_WRITE_INTENT,
        STORAGE_REPLAY_STATUS_REJECTED_MISSING_PRECONDITION,
    };

    fn accepted_replay_records() -> Vec<StorageJournalRecordV1> {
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

    #[test]
    fn accepted_replay_receipt_is_bound_to_valid_journal_chain() {
        let records = accepted_replay_records();
        let receipt = accepted_replay_receipt_from_journal(&records).expect("accepted replay");

        assert_eq!(receipt.version, STORAGE_REPLAY_RECEIPT_VERSION_V1);
        assert_eq!(receipt.status, STORAGE_REPLAY_STATUS_ACCEPTED);
        assert_eq!(receipt.rejection_code, 0);
        assert_eq!(receipt.namespace_id, 7);
        assert_eq!(receipt.journal_epoch, 3);
        assert_eq!(receipt.replayed_record_count, records.len() as u32);
        assert_eq!(receipt.rejected_record_count, 0);
        assert_eq!(receipt.last_record_seq, 3);
        assert_ne!(receipt.replay_digest, [0; 32]);
        assert_ne!(receipt.evidence_digest, [0; 32]);
        assert_ne!(receipt.replay_digest, receipt.evidence_digest);
    }

    #[test]
    fn accepted_replay_rejects_empty_records() {
        assert_eq!(
            accepted_replay_receipt_from_journal(&[]),
            Err(StorageReplayError::MissingPrecondition)
        );
    }

    #[test]
    fn accepted_replay_rejects_missing_commit_receipt() {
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

        assert_eq!(
            accepted_replay_receipt_from_journal(journal.records()),
            Err(StorageReplayError::MissingPrecondition)
        );
    }

    #[test]
    fn accepted_replay_rejects_journal_gap() {
        let mut records = accepted_replay_records();
        records[1].record_seq = 3;
        records[1].record_hash = journal::digest_journal_record(&records[1]);
        records[2].prev_record_hash = records[1].record_hash;
        records[2].record_seq = 4;
        records[2].record_hash = journal::digest_journal_record(&records[2]);

        assert_eq!(
            accepted_replay_receipt_from_journal(&records),
            Err(StorageReplayError::JournalGap)
        );
    }

    #[test]
    fn accepted_replay_rejects_mixed_namespace_or_epoch() {
        let mut records = accepted_replay_records();
        records[1].namespace_id = 9;
        records[1].record_hash = journal::digest_journal_record(&records[1]);
        records[2].prev_record_hash = records[1].record_hash;
        records[2].record_hash = journal::digest_journal_record(&records[2]);

        assert_eq!(
            accepted_replay_receipt_from_journal(&records),
            Err(StorageReplayError::NamespaceEpochMismatch)
        );

        let mut records = accepted_replay_records();
        records[1].journal_epoch = 4;
        records[1].record_hash = journal::digest_journal_record(&records[1]);
        records[2].prev_record_hash = records[1].record_hash;
        records[2].record_hash = journal::digest_journal_record(&records[2]);

        assert_eq!(
            accepted_replay_receipt_from_journal(&records),
            Err(StorageReplayError::NamespaceEpochMismatch)
        );
    }

    #[test]
    fn fail_closed_replay_receipt_is_typed_and_digest_bound() {
        let receipt =
            fail_closed_replay_receipt(None, STORAGE_REPLAY_STATUS_REJECTED_MISSING_PRECONDITION);

        assert_eq!(receipt.version, STORAGE_REPLAY_RECEIPT_VERSION_V1);
        assert_eq!(
            receipt.status,
            STORAGE_REPLAY_STATUS_REJECTED_MISSING_PRECONDITION
        );
        assert_eq!(receipt.replayed_record_count, 0);
        assert_eq!(receipt.rejected_record_count, 1);
        assert_ne!(receipt.evidence_digest, [0; 32]);
    }
}

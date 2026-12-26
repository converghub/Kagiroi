#![allow(dead_code)]

use abi::storage::{
    STORAGE_COMMIT_RECEIPT_VERSION_V1, STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE,
    STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND, STORAGE_COMMIT_WITNESS_VERSION_V1,
    STORAGE_COMPLETION_STATUS_OK, STORAGE_CORRUPTION_DIGEST_MISMATCH,
    STORAGE_CORRUPTION_LENGTH_MISMATCH, STORAGE_CORRUPTION_NONE,
    STORAGE_CORRUPTION_PRECONDITION_MISSING, STORAGE_CORRUPTION_REPORT_VERSION_V1,
    STORAGE_EVIDENCE_KIND_JOURNAL_ENTRY, STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST,
    STORAGE_EVIDENCE_KIND_RECOVERY_SCAN, STORAGE_EVIDENCE_OBJECT_VERSION_V1,
    STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT, STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED,
    STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE, STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1,
    StorageCommitReceiptV1, StorageCommitWitnessV1, StorageCorruptionReportV1,
    StorageEvidenceObjectV1, StorageJournalRecordV1, StorageRecoverabilityPreconditionV1,
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageEvidenceError {
    InvalidVersion,
    InvalidKind,
    MissingTrace,
    MissingDigest,
    LengthMismatch,
    DigestMismatch,
    MissingPrecondition,
    EvidenceCountMismatch,
    SequenceRegression,
    NamespaceMismatch,
    InclusionMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageEvidenceInclusionProof<'a> {
    pub leaf_index: u64,
    pub root: [u8; 32],
    pub siblings: &'a [[u8; 32]],
}

pub fn payload_digest(payload: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(payload);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn digest_storage_evidence(object: &StorageEvidenceObjectV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(object.version.to_le_bytes());
    hasher.update(object.kind.to_le_bytes());
    hasher.update(object.flags.to_le_bytes());
    hasher.update(object.namespace_id.to_le_bytes());
    hasher.update(object.seq_no.to_le_bytes());
    hasher.update(object.token.to_le_bytes());
    hasher.update(object.len.to_le_bytes());
    hasher.update(object.digest);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn storage_evidence_leaf_digest(object: &StorageEvidenceObjectV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.evidence.leaf.v1");
    hasher.update(digest_storage_evidence(object));
    finalize_digest(hasher)
}

pub fn storage_evidence_merkle_parent(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.evidence.node.v1");
    hasher.update(left);
    hasher.update(right);
    finalize_digest(hasher)
}

pub fn storage_evidence_merkle_root_from_path(
    object: &StorageEvidenceObjectV1,
    mut leaf_index: u64,
    siblings: &[[u8; 32]],
) -> Result<[u8; 32], StorageEvidenceError> {
    validate_evidence_object(object)?;
    let mut root = storage_evidence_leaf_digest(object);
    for sibling in siblings {
        root = if (leaf_index & 1) == 0 {
            storage_evidence_merkle_parent(&root, sibling)
        } else {
            storage_evidence_merkle_parent(sibling, &root)
        };
        leaf_index >>= 1;
    }
    Ok(root)
}

pub fn storage_evidence_merkle_root_ordered(
    evidence: &[StorageEvidenceObjectV1],
) -> Result<[u8; 32], StorageEvidenceError> {
    if evidence.is_empty() {
        return Err(StorageEvidenceError::MissingPrecondition);
    }
    validate_evidence_sequence(evidence)?;
    merkle_root_range(evidence)
}

pub fn verify_storage_evidence_inclusion(
    object: &StorageEvidenceObjectV1,
    proof: StorageEvidenceInclusionProof<'_>,
) -> Result<(), StorageEvidenceError> {
    if proof.root.iter().all(|byte| *byte == 0) {
        return Err(StorageEvidenceError::InclusionMismatch);
    }
    let root = storage_evidence_merkle_root_from_path(object, proof.leaf_index, proof.siblings)?;
    if root != proof.root {
        return Err(StorageEvidenceError::InclusionMismatch);
    }
    Ok(())
}

pub fn digest_precondition(precondition: &StorageRecoverabilityPreconditionV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(precondition.version.to_le_bytes());
    hasher.update(precondition.flags.to_le_bytes());
    hasher.update(precondition.namespace_id.to_le_bytes());
    hasher.update(precondition.required_evidence_count.to_le_bytes());
    hasher.update(precondition.last_seq_no.to_le_bytes());
    hasher.update(precondition.queue_head.to_le_bytes());
    hasher.update(precondition.queue_tail.to_le_bytes());
    hasher.update(precondition.evidence_root);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn digest_witness(witness: &StorageCommitWitnessV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(witness.version.to_le_bytes());
    hasher.update(witness.flags.to_le_bytes());
    hasher.update(witness.namespace_id.to_le_bytes());
    hasher.update(witness.opcode.to_le_bytes());
    hasher.update(witness.seq_no.to_le_bytes());
    hasher.update(witness.token.to_le_bytes());
    hasher.update(witness.lba.to_le_bytes());
    hasher.update(witness.block_count.to_le_bytes());
    hasher.update(witness.evidence_count.to_le_bytes());
    hasher.update(witness.precondition_digest);
    hasher.update(witness.payload_digest);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn digest_commit_receipt(receipt: &StorageCommitReceiptV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(receipt.version.to_le_bytes());
    hasher.update(receipt.status.to_le_bytes());
    hasher.update(receipt.corruption_code.to_le_bytes());
    hasher.update(receipt.namespace_id.to_le_bytes());
    hasher.update(receipt.seq_no.to_le_bytes());
    hasher.update(receipt.token.to_le_bytes());
    hasher.update(receipt.witness_digest);
    hasher.update(receipt.committed_digest);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn digest_corruption_report(report: &StorageCorruptionReportV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.corruption_report.v1");
    hasher.update(report.version.to_le_bytes());
    hasher.update(report.corruption_code.to_le_bytes());
    hasher.update(report.namespace_id.to_le_bytes());
    hasher.update(report.journal_epoch.to_le_bytes());
    hasher.update(report.seq_no.to_le_bytes());
    hasher.update(report.token.to_le_bytes());
    hasher.update(report.expected_digest);
    hasher.update(report.observed_digest);
    finalize_digest(hasher)
}

pub fn build_payload_evidence(
    namespace_id: u32,
    seq_no: u64,
    token: u64,
    payload: &[u8],
) -> StorageEvidenceObjectV1 {
    StorageEvidenceObjectV1 {
        version: STORAGE_EVIDENCE_OBJECT_VERSION_V1,
        kind: STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST,
        flags: 0,
        namespace_id,
        reserved0: 0,
        seq_no,
        token,
        len: payload.len() as u64,
        digest: payload_digest(payload),
    }
}

pub fn build_journal_evidence(
    namespace_id: u32,
    seq_no: u64,
    token: u64,
    record: &StorageJournalRecordV1,
) -> StorageEvidenceObjectV1 {
    StorageEvidenceObjectV1 {
        version: STORAGE_EVIDENCE_OBJECT_VERSION_V1,
        kind: STORAGE_EVIDENCE_KIND_JOURNAL_ENTRY,
        flags: 0,
        namespace_id,
        reserved0: 0,
        seq_no,
        token,
        len: core::mem::size_of::<StorageJournalRecordV1>() as u64,
        digest: record.record_hash,
    }
}

pub fn build_uncommitted_device_mutation_report(
    namespace_id: u32,
    journal_epoch: u64,
    seq_no: u64,
    token: u64,
    payload_digest: [u8; 32],
) -> StorageCorruptionReportV1 {
    let mut marker = Sha256::new();
    marker.update(b"kagiroi.storage.uncommitted_device_mutation.v1");
    marker.update(namespace_id.to_le_bytes());
    marker.update(journal_epoch.to_le_bytes());
    marker.update(seq_no.to_le_bytes());
    marker.update(token.to_le_bytes());
    marker.update(payload_digest);
    StorageCorruptionReportV1 {
        version: STORAGE_CORRUPTION_REPORT_VERSION_V1,
        corruption_code: STORAGE_CORRUPTION_PRECONDITION_MISSING,
        reserved0: 0,
        namespace_id,
        journal_epoch,
        seq_no,
        token,
        expected_digest: payload_digest,
        observed_digest: finalize_digest(marker),
    }
}

pub fn verify_payload_evidence(
    object: &StorageEvidenceObjectV1,
    payload: &[u8],
) -> Result<(), StorageEvidenceError> {
    validate_evidence_object(object)?;
    if object.len != payload.len() as u64 {
        return Err(StorageEvidenceError::LengthMismatch);
    }
    if object.digest != payload_digest(payload) {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    Ok(())
}

pub fn build_recoverability_precondition(
    namespace_id: u32,
    last_seq_no: u64,
    queue_head: u32,
    queue_tail: u32,
    evidence: &[StorageEvidenceObjectV1],
) -> Result<StorageRecoverabilityPreconditionV1, StorageEvidenceError> {
    if evidence.is_empty() {
        return Err(StorageEvidenceError::MissingPrecondition);
    }
    let evidence_root = evidence_root(evidence)?;
    Ok(StorageRecoverabilityPreconditionV1 {
        version: STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1,
        flags: STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE
            | STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT
            | STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED,
        namespace_id,
        required_evidence_count: evidence.len() as u32,
        last_seq_no,
        queue_head,
        queue_tail,
        evidence_root,
    })
}

pub fn validate_recoverability_precondition(
    precondition: &StorageRecoverabilityPreconditionV1,
    evidence: &[StorageEvidenceObjectV1],
) -> Result<(), StorageEvidenceError> {
    if precondition.version != STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1 {
        return Err(StorageEvidenceError::InvalidVersion);
    }
    let required_flags = STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE
        | STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT
        | STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED;
    if (precondition.flags & required_flags) != required_flags {
        return Err(StorageEvidenceError::MissingPrecondition);
    }
    if precondition.required_evidence_count != evidence.len() as u32 {
        return Err(StorageEvidenceError::EvidenceCountMismatch);
    }
    if precondition.evidence_root != evidence_root(evidence)? {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    validate_evidence_sequence(evidence)?;
    for object in evidence {
        validate_evidence_object(object)?;
        if object.namespace_id != precondition.namespace_id {
            return Err(StorageEvidenceError::NamespaceMismatch);
        }
        if object.seq_no > precondition.last_seq_no {
            return Err(StorageEvidenceError::SequenceRegression);
        }
    }
    Ok(())
}

pub fn validate_storage_commit_witness(
    witness: &StorageCommitWitnessV1,
    precondition: &StorageRecoverabilityPreconditionV1,
    evidence: &[StorageEvidenceObjectV1],
) -> Result<(), StorageEvidenceError> {
    if witness.version != STORAGE_COMMIT_WITNESS_VERSION_V1 {
        return Err(StorageEvidenceError::InvalidVersion);
    }
    if (witness.flags & STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND) == 0 {
        return Err(StorageEvidenceError::MissingTrace);
    }
    if (witness.flags & STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE) == 0 {
        return Err(StorageEvidenceError::MissingPrecondition);
    }
    validate_recoverability_precondition(precondition, evidence)?;
    if witness.namespace_id != precondition.namespace_id {
        return Err(StorageEvidenceError::NamespaceMismatch);
    }
    if witness.seq_no > precondition.last_seq_no {
        return Err(StorageEvidenceError::SequenceRegression);
    }
    if witness.evidence_count != evidence.len() as u32 {
        return Err(StorageEvidenceError::EvidenceCountMismatch);
    }
    if witness.precondition_digest != digest_precondition(precondition) {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    if digest_is_zero(&witness.payload_digest) {
        return Err(StorageEvidenceError::MissingDigest);
    }
    let payload_bound = evidence.iter().any(|object| {
        object.kind == STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST
            && object.namespace_id == witness.namespace_id
            && object.seq_no == witness.seq_no
            && object.token == witness.token
            && object.digest == witness.payload_digest
    });
    if !payload_bound {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    Ok(())
}

pub fn validate_storage_commit_witness_with_inclusion(
    witness: &StorageCommitWitnessV1,
    precondition: &StorageRecoverabilityPreconditionV1,
    evidence: &[StorageEvidenceObjectV1],
    inclusion: StorageEvidenceInclusionProof<'_>,
) -> Result<(), StorageEvidenceError> {
    validate_storage_commit_witness(witness, precondition, evidence)?;
    if inclusion.root != precondition.evidence_root {
        return Err(StorageEvidenceError::InclusionMismatch);
    }
    let payload_object = evidence
        .iter()
        .find(|object| {
            object.kind == STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST
                && object.namespace_id == witness.namespace_id
                && object.seq_no == witness.seq_no
                && object.token == witness.token
                && object.digest == witness.payload_digest
        })
        .ok_or(StorageEvidenceError::DigestMismatch)?;
    verify_storage_evidence_inclusion(payload_object, inclusion)
}

pub fn validate_storage_commit_witness_strict(
    witness: &StorageCommitWitnessV1,
    precondition: &StorageRecoverabilityPreconditionV1,
    evidence: &[StorageEvidenceObjectV1],
    inclusion: StorageEvidenceInclusionProof<'_>,
) -> Result<(), StorageEvidenceError> {
    validate_storage_commit_witness_with_inclusion(witness, precondition, evidence, inclusion)
}

pub fn validate_storage_commit_witness_release_acceptance(
    witness: &StorageCommitWitnessV1,
    precondition: &StorageRecoverabilityPreconditionV1,
    evidence: &[StorageEvidenceObjectV1],
    inclusion: StorageEvidenceInclusionProof<'_>,
) -> Result<(), StorageEvidenceError> {
    validate_storage_commit_witness_strict(witness, precondition, evidence, inclusion)
}

pub fn build_commit_receipt(
    witness: &StorageCommitWitnessV1,
    status: u16,
    committed_digest: [u8; 32],
) -> StorageCommitReceiptV1 {
    StorageCommitReceiptV1 {
        version: STORAGE_COMMIT_RECEIPT_VERSION_V1,
        status,
        corruption_code: STORAGE_CORRUPTION_NONE,
        namespace_id: witness.namespace_id,
        reserved0: 0,
        seq_no: witness.seq_no,
        token: witness.token,
        witness_digest: digest_witness(witness),
        committed_digest,
    }
}

pub fn validate_commit_receipt(
    receipt: &StorageCommitReceiptV1,
    witness: &StorageCommitWitnessV1,
) -> Result<(), StorageEvidenceError> {
    if receipt.version != STORAGE_COMMIT_RECEIPT_VERSION_V1 {
        return Err(StorageEvidenceError::InvalidVersion);
    }
    if receipt.status != STORAGE_COMPLETION_STATUS_OK {
        return Err(StorageEvidenceError::MissingPrecondition);
    }
    if receipt.corruption_code != STORAGE_CORRUPTION_NONE {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    if receipt.namespace_id != witness.namespace_id
        || receipt.seq_no != witness.seq_no
        || receipt.token != witness.token
    {
        return Err(StorageEvidenceError::NamespaceMismatch);
    }
    if receipt.witness_digest != digest_witness(witness) {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    if digest_is_zero(&receipt.committed_digest) {
        return Err(StorageEvidenceError::MissingDigest);
    }
    if receipt.committed_digest != witness.payload_digest {
        return Err(StorageEvidenceError::DigestMismatch);
    }
    Ok(())
}

pub fn detect_payload_corruption(
    expected_digest: &[u8; 32],
    expected_len: u64,
    payload: &[u8],
) -> u16 {
    if expected_len != payload.len() as u64 {
        return STORAGE_CORRUPTION_LENGTH_MISMATCH;
    }
    if expected_digest != &payload_digest(payload) {
        return STORAGE_CORRUPTION_DIGEST_MISMATCH;
    }
    STORAGE_CORRUPTION_NONE
}

fn validate_evidence_object(object: &StorageEvidenceObjectV1) -> Result<(), StorageEvidenceError> {
    if object.version != STORAGE_EVIDENCE_OBJECT_VERSION_V1 {
        return Err(StorageEvidenceError::InvalidVersion);
    }
    if !matches!(
        object.kind,
        STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST
            | STORAGE_EVIDENCE_KIND_JOURNAL_ENTRY
            | STORAGE_EVIDENCE_KIND_RECOVERY_SCAN
    ) {
        return Err(StorageEvidenceError::InvalidKind);
    }
    if object.seq_no == 0 || object.token == 0 || object.len == 0 || digest_is_zero(&object.digest)
    {
        return Err(StorageEvidenceError::MissingDigest);
    }
    Ok(())
}

fn evidence_root(evidence: &[StorageEvidenceObjectV1]) -> Result<[u8; 32], StorageEvidenceError> {
    storage_evidence_merkle_root_ordered(evidence)
}

fn validate_evidence_sequence(
    evidence: &[StorageEvidenceObjectV1],
) -> Result<(), StorageEvidenceError> {
    let Some(first) = evidence.first() else {
        return Err(StorageEvidenceError::MissingPrecondition);
    };
    let mut expected = first.seq_no;
    for object in evidence {
        if object.seq_no != expected {
            return Err(StorageEvidenceError::SequenceRegression);
        }
        expected = expected
            .checked_add(1)
            .ok_or(StorageEvidenceError::SequenceRegression)?;
    }
    Ok(())
}

fn digest_is_zero(digest: &[u8; 32]) -> bool {
    digest.iter().all(|byte| *byte == 0)
}

fn merkle_root_range(
    evidence: &[StorageEvidenceObjectV1],
) -> Result<[u8; 32], StorageEvidenceError> {
    match evidence.len() {
        0 => Err(StorageEvidenceError::MissingPrecondition),
        1 => {
            validate_evidence_object(&evidence[0])?;
            Ok(storage_evidence_leaf_digest(&evidence[0]))
        }
        len => {
            let mid = len.div_ceil(2);
            let left = merkle_root_range(&evidence[..mid])?;
            let right = merkle_root_range(&evidence[mid..])?;
            Ok(storage_evidence_merkle_parent(&left, &right))
        }
    }
}

fn finalize_digest(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn corruption_code_for_missing_precondition() -> u16 {
    STORAGE_CORRUPTION_PRECONDITION_MISSING
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::{
        STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE, STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
        STORAGE_COMPLETION_STATUS_OK, StorageOpcode,
    };
    use alloc::vec;

    fn witness_for(
        evidence: &[StorageEvidenceObjectV1],
        precondition: &StorageRecoverabilityPreconditionV1,
    ) -> StorageCommitWitnessV1 {
        StorageCommitWitnessV1 {
            version: STORAGE_COMMIT_WITNESS_VERSION_V1,
            flags: STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE
                | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
            namespace_id: precondition.namespace_id,
            opcode: StorageOpcode::Write as u32,
            seq_no: precondition.last_seq_no,
            token: evidence[0].token,
            lba: 4,
            block_count: 1,
            evidence_count: evidence.len() as u32,
            precondition_digest: digest_precondition(precondition),
            payload_digest: evidence[0].digest,
        }
    }

    #[test]
    fn payload_evidence_rejects_corruption() {
        let payload = vec![1u8, 2, 3, 4];
        let evidence = build_payload_evidence(7, 1, 9, &payload);
        assert!(verify_payload_evidence(&evidence, &payload).is_ok());

        let corrupted = vec![1u8, 2, 3, 5];
        assert_eq!(
            verify_payload_evidence(&evidence, &corrupted),
            Err(StorageEvidenceError::DigestMismatch)
        );
        assert_eq!(
            detect_payload_corruption(&evidence.digest, evidence.len, &corrupted),
            STORAGE_CORRUPTION_DIGEST_MISMATCH
        );
    }

    #[test]
    fn recoverability_precondition_requires_replayable_verified_artifacts() {
        let evidence = [build_payload_evidence(7, 3, 9, &[8, 8, 8])];
        let mut precondition =
            build_recoverability_precondition(7, 3, 1, 2, &evidence).expect("precondition");
        assert!(validate_recoverability_precondition(&precondition, &evidence).is_ok());

        precondition.flags &= !STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED;
        assert_eq!(
            validate_recoverability_precondition(&precondition, &evidence),
            Err(StorageEvidenceError::MissingPrecondition)
        );
    }

    #[test]
    fn storage_commit_witness_binds_precondition_and_receipt() {
        let evidence = [build_payload_evidence(7, 4, 10, &[1, 1, 2, 3])];
        let precondition =
            build_recoverability_precondition(7, 4, 2, 3, &evidence).expect("precondition");
        let witness = witness_for(&evidence, &precondition);
        assert!(validate_storage_commit_witness(&witness, &precondition, &evidence).is_ok());

        let receipt =
            build_commit_receipt(&witness, STORAGE_COMPLETION_STATUS_OK, evidence[0].digest);
        assert_eq!(receipt.version, STORAGE_COMMIT_RECEIPT_VERSION_V1);
        assert_eq!(receipt.corruption_code, STORAGE_CORRUPTION_NONE);
        assert_eq!(receipt.witness_digest, digest_witness(&witness));
        assert!(validate_commit_receipt(&receipt, &witness).is_ok());
        assert_ne!(digest_commit_receipt(&receipt), [0; 32]);
    }

    #[test]
    fn uncommitted_device_mutation_report_is_digest_bound() {
        let payload_digest = payload_digest(&[1, 2, 3, 4]);
        let report = build_uncommitted_device_mutation_report(7, 3, 11, 99, payload_digest);

        assert_eq!(report.version, STORAGE_CORRUPTION_REPORT_VERSION_V1);
        assert_eq!(
            report.corruption_code,
            STORAGE_CORRUPTION_PRECONDITION_MISSING
        );
        assert_eq!(report.namespace_id, 7);
        assert_eq!(report.journal_epoch, 3);
        assert_eq!(report.seq_no, 11);
        assert_eq!(report.token, 99);
        assert_eq!(report.expected_digest, payload_digest);
        assert_ne!(report.observed_digest, [0; 32]);
        assert_ne!(digest_corruption_report(&report), [0; 32]);

        let mut tampered = report;
        tampered.seq_no = 12;
        assert_ne!(
            digest_corruption_report(&report),
            digest_corruption_report(&tampered)
        );
    }

    #[test]
    fn storage_commit_witness_rejects_missing_recovery_safe_flag() {
        let evidence = [build_payload_evidence(7, 4, 10, &[1, 1, 2, 3])];
        let precondition =
            build_recoverability_precondition(7, 4, 2, 3, &evidence).expect("precondition");
        let mut witness = witness_for(&evidence, &precondition);
        witness.flags &= !STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE;

        assert_eq!(
            validate_storage_commit_witness(&witness, &precondition, &evidence),
            Err(StorageEvidenceError::MissingPrecondition)
        );
        assert_eq!(
            corruption_code_for_missing_precondition(),
            STORAGE_CORRUPTION_PRECONDITION_MISSING
        );
    }

    #[test]
    fn storage_commit_witness_requires_payload_evidence_binding() {
        let evidence = [build_payload_evidence(7, 4, 10, &[1, 1, 2, 3])];
        let precondition =
            build_recoverability_precondition(7, 4, 2, 3, &evidence).expect("precondition");
        let mut witness = witness_for(&evidence, &precondition);
        witness.payload_digest = [9; 32];

        assert_eq!(
            validate_storage_commit_witness(&witness, &precondition, &evidence),
            Err(StorageEvidenceError::DigestMismatch)
        );
    }

    #[test]
    fn recoverability_precondition_rejects_sequence_gap() {
        let evidence = [
            build_payload_evidence(7, 4, 10, &[1, 1, 2, 3]),
            build_payload_evidence(7, 6, 11, &[4, 5, 6, 7]),
        ];
        assert_eq!(
            build_recoverability_precondition(7, 6, 2, 3, &evidence),
            Err(StorageEvidenceError::SequenceRegression)
        );
    }
}

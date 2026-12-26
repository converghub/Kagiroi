use abi::storage::STORAGE_COMPLETION_STATUS_OK;
use abi::storage_commit::{
    EvidenceObjectV1, RecoverabilityPreconditionV1, StorageCommitWitnessV1, StorageErrorV1,
    StorageReceiptV1,
};

use crate::storage_core::evidence::{self, StorageEvidenceError};

pub fn write_object(
    obj: EvidenceObjectV1,
    pre: RecoverabilityPreconditionV1,
    cert: StorageCommitWitnessV1,
) -> Result<StorageReceiptV1, StorageErrorV1> {
    let evidence_objects = [obj];
    evidence::validate_storage_commit_witness(&cert, &pre, &evidence_objects)
        .map_err(storage_error_from_evidence)?;
    let receipt = evidence::build_commit_receipt(&cert, STORAGE_COMPLETION_STATUS_OK, obj.digest);
    evidence::validate_commit_receipt(&receipt, &cert).map_err(storage_error_from_evidence)?;
    Ok(receipt)
}

pub fn storage_error_from_evidence(error: StorageEvidenceError) -> StorageErrorV1 {
    match error {
        StorageEvidenceError::InvalidVersion => StorageErrorV1::InvalidVersion,
        StorageEvidenceError::MissingTrace => StorageErrorV1::MissingTraceId,
        StorageEvidenceError::MissingPrecondition
        | StorageEvidenceError::EvidenceCountMismatch
        | StorageEvidenceError::SequenceRegression => {
            StorageErrorV1::MissingRecoverabilityPrecondition
        }
        StorageEvidenceError::NamespaceMismatch => StorageErrorV1::NamespaceMismatch,
        StorageEvidenceError::MissingDigest
        | StorageEvidenceError::InvalidKind
        | StorageEvidenceError::LengthMismatch
        | StorageEvidenceError::DigestMismatch
        | StorageEvidenceError::InclusionMismatch => StorageErrorV1::DigestMismatch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::{
        STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE, STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
        STORAGE_COMMIT_WITNESS_VERSION_V1, StorageOpcode,
    };

    fn valid_write_fixture() -> (
        EvidenceObjectV1,
        RecoverabilityPreconditionV1,
        StorageCommitWitnessV1,
    ) {
        let payload = [1u8, 2, 3, 4];
        let object = evidence::build_payload_evidence(7, 4, 44, &payload);
        let precondition = evidence::build_recoverability_precondition(7, 4, 1, 2, &[object])
            .expect("precondition");
        let witness = StorageCommitWitnessV1 {
            version: STORAGE_COMMIT_WITNESS_VERSION_V1,
            flags: STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE
                | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
            namespace_id: precondition.namespace_id,
            opcode: StorageOpcode::Write as u32,
            seq_no: object.seq_no,
            token: object.token,
            lba: 4,
            block_count: 1,
            evidence_count: 1,
            precondition_digest: evidence::digest_precondition(&precondition),
            payload_digest: object.digest,
        };
        (object, precondition, witness)
    }

    #[test]
    fn write_object_returns_digest_bound_receipt() {
        let (object, precondition, witness) = valid_write_fixture();
        let receipt = write_object(object, precondition, witness).expect("receipt");

        assert_eq!(receipt.namespace_id, object.namespace_id);
        assert_eq!(receipt.seq_no, object.seq_no);
        assert_eq!(receipt.token, object.token);
        assert_eq!(receipt.committed_digest, object.digest);
    }

    #[test]
    fn write_object_rejects_missing_recoverability_precondition() {
        let (object, mut precondition, mut witness) = valid_write_fixture();
        precondition.flags = 0;
        witness.precondition_digest = evidence::digest_precondition(&precondition);

        assert_eq!(
            write_object(object, precondition, witness),
            Err(StorageErrorV1::MissingRecoverabilityPrecondition)
        );
    }
}

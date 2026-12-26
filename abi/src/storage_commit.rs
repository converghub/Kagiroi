//! Verified evidence-store ABI facade.
//!
//! The concrete wire structs live in `abi::storage`; this module names the P5
//! review surface and keeps local audit artifacts out of release proof.

pub const STORAGE_COMMIT_REVIEW_SCHEMA_V1: &str = "kagiroi.storage_commit.review_surface.v1";
pub const STORAGE_COMMIT_PROOF_SCHEMA_V1: &str = STORAGE_COMMIT_REVIEW_SCHEMA_V1;
pub const STORAGE_COMMIT_REVIEW_LINEAGE: &str = "local_review_lineage";
pub const STORAGE_COMMIT_RELEASE_PROOF: bool = false;
pub const STORAGE_COMMIT_ACCEPTANCE_ELIGIBLE: bool = false;
pub const STORAGE_COMMIT_DIRECT_MERGE: bool = false;

pub use crate::storage::{
    StorageCommitReceiptV1 as StorageReceiptV1, StorageCommitWitnessV1,
    StorageEvidenceObjectV1 as EvidenceObjectV1,
    StorageRecoverabilityPreconditionV1 as RecoverabilityPreconditionV1,
};

pub const STORAGE_COMMIT_REQUIRED_ARTIFACTS: [&str; 5] = [
    "evidence-object-ledger.json",
    "storage-commit-witness-report.json",
    "recoverability-precondition-report.json",
    "artifact-hash-tree.json",
    "rollback-anchor-ledger.json",
];

pub const STORAGE_COMMIT_NEGATIVE_CASES: [&str; 6] = [
    "write_without_recoverability_precondition",
    "receipt_without_hash_tree",
    "rollback_anchor_missing",
    "old_artifact_mixed_into_fresh_proof",
    "corruption_detected_but_marked_success",
    "storage_commit_without_trace_id",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageCommitReviewSurfaceV1 {
    pub schema: &'static str,
    pub required_artifacts: [&'static str; 5],
    pub negative_cases: [&'static str; 6],
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const STORAGE_COMMIT_REVIEW_SURFACE_V1: StorageCommitReviewSurfaceV1 =
    StorageCommitReviewSurfaceV1 {
        schema: STORAGE_COMMIT_REVIEW_SCHEMA_V1,
        required_artifacts: STORAGE_COMMIT_REQUIRED_ARTIFACTS,
        negative_cases: STORAGE_COMMIT_NEGATIVE_CASES,
        release_proof: STORAGE_COMMIT_RELEASE_PROOF,
        acceptance_eligible: STORAGE_COMMIT_ACCEPTANCE_ELIGIBLE,
        direct_merge: STORAGE_COMMIT_DIRECT_MERGE,
    };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageErrorV1 {
    InvalidVersion,
    MissingRecoverabilityPrecondition,
    MissingHashTree,
    MissingRollbackAnchor,
    OldArtifactMixedIntoFreshProof,
    CorruptionMarkedSuccess,
    MissingTraceId,
    DigestMismatch,
    NamespaceMismatch,
}

---
doc_id: SPEC-EVIDENCE-STORE-V1
type: spec
status: active
owner:
  - abi
  - proof
  - storageos
  - xtask
version: 2026-06-15-p5-evidence-store
source_of_truth: docs/specs/evidence_store_v1.md
applies_to:
  - abi/src/storage_commit.rs
  - libraryOS/storageos/src/evidence_store/mod.rs
related_tests:
  - abi/src/storage_commit.rs
  - libraryOS/storageos/src/evidence_store/mod.rs
supersedes: []
validated_at:
  commit: local-working-tree
  ci_job: manual-p5-evidence-store-2026-06-15
replaced_by: null
generated_from: docs/goal.md#p5-verified-evidence-store
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# Evidence Store V1

Evidence Store V1 is the P5 local review-lineage surface for StorageOS
recoverability-checked evidence writes.

The local gate verifies that an evidence object is accepted only when a
recoverability precondition, storage commit witness, artifact hash tree, and
rollback anchor are all present and digest-bound.

## API

```rust
fn write_object(
    obj: EvidenceObjectV1,
    pre: RecoverabilityPreconditionV1,
    cert: StorageCommitWitnessV1,
) -> Result<StorageReceiptV1, StorageErrorV1>;
```

## Negative Corpus

- `write_without_recoverability_precondition`
- `receipt_without_hash_tree`
- `rollback_anchor_missing`
- `old_artifact_mixed_into_fresh_proof`
- `corruption_detected_but_marked_success`
- `storage_commit_without_trace_id`

## Artifacts

- `evidence-object-ledger.json`
- `storage-commit-witness-report.json`
- `recoverability-precondition-report.json`
- `artifact-hash-tree.json`
- `rollback-anchor-ledger.json`

All P5 artifacts are local review evidence only and must keep
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

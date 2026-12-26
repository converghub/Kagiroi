---
doc_id: SPEC-STORAGE-EVIDENCE-V1
type: spec
status: draft
owner:
  - storageos
  - abi
version: v1
source_of_truth: docs
applies_to:
  - abi/src/storage.rs
  - libraryOS/storageos/src/core/evidence.rs
  - libraryOS/storageos/src/core/swap.rs
related_tests:
  - abi/src/storage.rs
  - libraryOS/storageos/src/core/evidence.rs
  - libraryOS/storageos/src/core/swap.rs
supersedes: []
validated_at:
  commit: local-eck-a2-storage-evidence
  ci_job: local-eck-a2-storage-evidence
replaced_by: null
generated_from: null
---
# Storage Evidence v1

ECK-A2 makes StorageOS commits evidence-carrying without moving filesystem, journal, crash recovery, or corruption policy into Kernel.

## Objects

- `StorageEvidenceObjectV1`: typed payload/journal/recovery evidence with namespace, sequence, token, length, and digest.
- `StorageRecoverabilityPreconditionV1`: queue replayability, artifact presence, digest verification, queue cursor, and evidence root.
- `StorageCommitWitnessV1`: commit-time binding to namespace, opcode, sequence, token, LBA, block count, payload digest, and precondition digest.
- `StorageCommitReceiptV1`: completion status, corruption code, witness digest, and committed digest.
- `StorageEvidenceInclusionProof`: verifier-side Merkle path for proving that the payload evidence object is included under the precondition evidence root.
- `validate_storage_commit_witness_strict`: acceptance verifier that requires the witness, precondition, payload evidence binding, and Merkle inclusion proof to agree.
- `validate_storage_commit_witness_release_acceptance`: release acceptance entrypoint; it delegates to the strict verifier and does not accept compatibility-only witness shape checks.

## Fail-Closed Rules

- missing digest, zero token/sequence, unknown evidence kind, and payload length/digest mismatch are corruption or validation failures.
- commit witnesses require both trace-bound and recovery-safe flags.
- recoverability preconditions require queue replayable, artifact present, and digest verified flags.
- evidence count, namespace, strict sequence order, precondition digest, and payload digest must match before a receipt is accepted.
- `StorageCommitWitnessV1.payload_digest` must be present as a payload-digest evidence object with the same namespace, sequence, token, and digest; a non-zero unrelated digest is rejected.
- the recoverability precondition evidence root is the domain-separated ordered Merkle root over strict sequence evidence; gap evidence is rejected before a precondition can be built.
- release and strict acceptance paths use `validate_storage_commit_witness_release_acceptance` / `validate_storage_commit_witness_strict`, which require the bound payload evidence object to verify against the precondition root with a Merkle inclusion path; forged siblings or root mismatches are rejected.
- `validate_storage_commit_witness` remains a compatibility/diagnostic shape verifier and is not sufficient for strict acceptance.

`libraryOS/storageos/src/core/swap.rs` verifies CAS payloads again on read, so a corrupted in-memory artifact keyed by an old digest is rejected as `IOError`.

## Recovery And Corruption Handling

- Recovery is replay of verified evidence, not best-effort queue repair. Kernel keeps DMA / page / capability mechanism only; StorageOS owns artifact digests, queue replayability, journal evidence, recovery preconditions, and corruption classification. Pending queue work is revived only when the recoverability precondition says the queue is replayable.
- Corruption is reported as `StorageCorruptionReportV1` (namespace, journal epoch, sequence, token, expected / observed digest, corruption code). `detect_payload_corruption` checks length before digest and returns `STORAGE_CORRUPTION_LENGTH_MISMATCH` or `STORAGE_CORRUPTION_DIGEST_MISMATCH`; stale or corrupted payloads are never served.
- A failed write commit appends a digest-bound uncommitted-device-mutation report (`build_uncommitted_device_mutation_report`, code `STORAGE_CORRUPTION_PRECONDITION_MISSING`) to the authority journal as `STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT` and completes with `CompletionReason::CorruptionQuarantineRequired`.
- `validate_commit_receipt` rejects a receipt whose status is not OK, whose `corruption_code` is not `STORAGE_CORRUPTION_NONE`, whose `witness_digest` does not match the witness, or whose `committed_digest` differs from the witness `payload_digest`.

---
doc_id: SPEC-COMMIT-TX-CERT-V1
type: spec
status: active
owner:
  - abi
  - kernel
  - runtime
version: 2026-05-07
source_of_truth: docs
applies_to:
  - abi/src/commit.rs
  - kernel/src/arch/x86_64/syscall/handlers/iommu_commit.rs
related_tests: []
supersedes: []
validated_at:
  commit: local-eck-s1-proof-commit
  ci_job: local-eck-s1-proof-commit
replaced_by: null
generated_from: null
---
# CommitTxCert V1/V2

`commit(tx, cert)` is the evidence-carrying mutation lane for privileged state transitions. It keeps policy, proof search, SMT, CEGIS, compatibility semantics, and optimization outside Kernel. Kernel accepts only a transaction byte stream plus a certificate header and optional linear witness header, then performs bounded shape and binding checks before applying an implemented transaction family.

## Kernel verifier budget

Kernel-side work is limited to:

- fixed-size header validation;
- `constitution_hash` equality against generated spec hash;
- V1 `tx_hash` equality against `SHA-256(tx_bytes)` computed inside the verifier;
- V2 `tx_hash` equality against `SHA-256("kagiroi.commit.tx.v2" || 0 || len || tx_bytes)` computed inside the verifier;
- V2 `witness_hash` equality against `SHA-256("kagiroi.commit.witness.v2" || 0 || len || witness_bytes)` computed inside the verifier;
- witness kind/version/tx-kind binding;
- O(n) counted-op shape checks for implemented families;
- fail-closed rejection for unsupported or malformed families.

Kernel must not infer policy, repair transactions, search for proofs, weaken witness requirements, or promote compatibility fallback into the primary lane.

## Certificate surface

The ABI surface is `abi::commit`:

- `CertHeaderV1` / `CommitCertHeaderV1`
- `TxKindV1` / `CommitKindV1`
- `WitnessKindV1` / `CommitWitnessKindV1`
- `ConstitutionHashV1`
- `TxHashV1`
- `WitnessHashV1`
- `CommitWitnessHeaderV1`
- `CommitCertHeaderV2` / `CommitCertV2`

`CommitCertV1.reserved0` is interpreted by V1 as `witness_kind` without changing the total `CommitCertV1` wire size. Existing MapTx callers with `reserved0=0` remain on the legacy cert-bound lane. Non-MapTx families require a matching non-zero witness kind.

`CommitCertV2` keeps V1 compatibility while moving the primary lane to verifier-computed domain-separated transaction and witness hashes. `abi::commit` exposes `commit_tx_hash_v2`, `commit_witness_hash_v2`, and `issue_commit_cert_v2` so producers and verifiers share the same domain-separated hash binding. Unknown V2 flags are rejected fail-closed. The x86_64 `exo_commit` syscall accepts both V1 and V2 certificates; current runtime producer coverage is the DisplayOS MapTx selftest, which emits V2 MapTx certificates through the ABI helper and checks bad constitution and bad witness hash rejection.

## Transaction families

| TxKind | WitnessKind | V1 shape |
| --- | --- | --- |
| `MapTx` | `None` or `MapTx` | `MapTxHeaderV1` plus counted `MapTxOpV1` entries |
| `CapGraphTx` | `CapGraphTx` | `CapGraphTxHeaderV1` plus counted `CapGraphOpV1` entries |
| `IommuTx` | `IommuTx` | `IommuTxHeaderV1` plus counted `IommuTxOpV1` entries |
| `EventTx` | `EventTx` | `EventTxHeaderV1` plus counted `EventTxOpV1` entries |
| `SchedReservationTx` | `SchedReservationTx` | `SchedReservationTxHeaderV1` plus counted `SchedReservationTxOpV1` entries |
| `StorageCommitTx` | `StorageCommitTx` | `StorageCommitTxHeaderV1` plus counted `StorageCommitOpV1` entries |

ECK-S1 freezes all six lanes as typed proof surfaces. Implementation of non-MapTx mutation semantics can remain fail-closed until the owning service or later milestone supplies the actual state transition.

The retired CapGraph experiment checked witness shape separately from the transition proof. The bounded V1 check covered witness shape. The `capgraph.transition.v1` contract required verification of domain-separated Merkle leaf/node hashes, before/after roots, grant/attenuate/revoke state transition constraints, trace binding, lease non-extension, and forged-path rejection. Kernel or libOS producers must not treat the shape verifier as a Merkle transition proof.

## Fail-closed rules

The verifier rejects:

- unknown `TxKind` or `WitnessKind`;
- wrong cert or witness version;
- wrong `constitution_hash`;
- mismatched `tx_hash`, including caller-supplied `input.tx_hash` that does not bind to the supplied transaction bytes;
- mismatched V2 `witness_hash`;
- witness length above `COMMIT_WITNESS_LEN_MAX_V1`;
- witness kind that does not match the transaction family;
- non-MapTx transaction without a witness;
- malformed counted-op lengths;
- unsupported op kinds inside a transaction family.

Timeouts, stale artifacts, serial-only evidence, and fallback success are not proofs for this lane.

## Verification

Focused gates:

- `cargo test -p abi commit`
- `cargo check -p kagiroi_kernel`
- `cargo check -p displayos --target aarch64-unknown-none`

The former host-side marker check was retired with the proof experiment. The ABI tests and builds above do not establish the CapGraph transition proof.

The broader roadmap gates remain `cargo fmt --check`, `cargo run --package xtask -- build-all`, and `cargo run --package xtask -- test` before release acceptance.

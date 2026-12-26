---
doc_id: SPEC-DECLARATIVE-EPISODE-V1
type: spec
status: draft
owner:
  - improvementd
  - diagnostics
  - remoteops
version: v1
source_of_truth: docs
applies_to:
  - tools/improvementd/src/episode.rs
  - tools/improvementd/src/mcp.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - tools/mcp_bridge/src/**
related_tests:
  - tools/improvementd/src/episode.rs
  - tools/improvementd/src/mcp.rs
supersedes: []
validated_at:
  commit: local-eck-b3-declarative-episode
  ci_job: local-eck-b3-declarative-episode
replaced_by: null
generated_from: null
---
# Declarative Episode v1

Declarative Episode v1 fixes the mutation surface for agent, RemoteOps, MCP, and WorkspaceOS flows. A mutating operation is promoted only after it is expressed as an episode contract with a policy token, an evidence bundle, allowed mutation paths, and a rollback receipt. Imperative tool success is evidence input, not product success.

## Required Contract

```rust
pub struct EpisodeContractV1 {
    pub schema_version: u32,
    pub episode_id: String,
    pub workspace_id: String,
    pub goal: String,
    pub policy_token: EpisodePolicyTokenV1,
    pub allowed_mutations: Vec<String>,
    pub evidence_bundle: EpisodeEvidenceBundleV1,
    pub rollback_receipt: EpisodeRollbackReceiptV1,
}
```

The validator lives in `tools/improvementd/src/episode.rs`. The MCP-facing entrypoint is `improvementd mcp episode-validate --input <contract.json> --now-ms <ms>`.

## Fail-Closed Rules

- `schema_version` must be `1`.
- `episode_id`, `workspace_id`, and `goal` must be non-empty.
- `policy_token.token_id` and `policy_token.issuer` must be non-empty.
- `policy_token.trace_id` and `policy_token.policy_rev` must be non-zero.
- `policy_token.expires_ms` must be greater than the validator clock.
- `allowed_mutations` must be non-empty and must not contain absolute paths, traversal, empty components, `.git`, or NUL bytes.
- `evidence_bundle.bundle_id` must be non-empty.
- `evidence_bundle.trace_id` must match `policy_token.trace_id`.
- `evidence_bundle.artifacts` must be non-empty.
- each evidence artifact must have a non-empty kind, URI, and non-zero digest.
- `rollback_receipt.receipt_id`, `strategy`, and `target_baseline` must be non-empty.

Any violation returns `blocked=true` and a concrete `blocking_reason`.

## Boundary Position

- Kernel remains outside this contract. It only receives lower-level tx + witness facts.
- RemoteOps and MCP may observe or request work, but mutating promotion is gated by the episode validator.
- WorkspaceOS owns workspace identity, allowed mutation scope, and evidence root.
- StorageOS / DiagnosticsOS provide evidence artifacts and receipts used by the bundle.

## Acceptance Signal

A self-improvement run can be promoted only when:

1. the episode validation report has `accepted=true`, `blocked=false`, and `blocking_reason="not_applicable"`;
2. every mutating diff path is covered by `allowed_mutations`;
3. every claimed verification artifact is digest-bound in the evidence bundle;
4. rollback has a concrete receipt and baseline;
5. RemoteOps success is not used as a substitute for product or runtime acceptance.

## Episode v2 Readiness

`schema_version=2` keeps the v1 shape and adds fail-closed cryptographic
bindings for the self-improvement path. The current validator treats signature
verification as a digest-bound placeholder until policy key distribution exists,
but it already rejects unsigned / unbound v2 contracts.

Required v2 fields:

- `policy_token.signature_digest`: non-zero 64-hex placeholder for signed policy token verification.
- `evidence_bundle.merkle_root`: domain-separated Merkle root over sorted evidence artifact leaves.
- `evidence_bundle.artifacts[*].merkle_leaf_digest`: non-zero 64-hex leaf digest matching the artifact's `kind`, `uri`, and `digest`; missing or mismatched leaf binding is rejected.
- `actual_diff_paths`: concrete diff paths, each covered by `allowed_mutations`.
- `required_contracts`: contract verdict bindings with `verdict="pass"`, `acceptance_eligible=true`, and non-zero 64-hex report digests.
- `rollback_receipt.baseline_digest` and top-level `rollback_baseline_digest`: must match.
- `verifier_transcript_digest`: non-zero 64-hex verifier transcript binding.

`klog2.artifact_stream.v1` is mandatory in v2 required contracts. If it is
missing, invalid, or not acceptance eligible, the validator returns
`artifact_stream_incomplete`.

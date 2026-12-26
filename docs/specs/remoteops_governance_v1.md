---
doc_id: SPEC-REMOTEOPS-GOVERNANCE-V1
type: spec
status: draft
owner:
  - remoteops
  - orchestrator
  - proof
  - xtask
version: 2026-07-22
source_of_truth: docs/specs/remoteops_governance_v1.md
applies_to:
  - docs/architecture/as-is/remote_ops.md
  - crates/remoteops_auth_protocol/src/**
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - tools/mcp_bridge/src/**
  - xtask/src/cmd/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/remote_ops.rs
  - xtask/tests/remoteops_security_floor_cli.rs
  - tools/mcp_bridge/tests/probe_security_floor.rs
supersedes: []
validated_at:
  commit: pending-0.14.0-release-closeout
  ci_job: pending
replaced_by: null
generated_from: local docs/goal.md
---
# RemoteOps Governance v1

## Purpose

RemoteOps governance separates control-plane reachability from accepted
mutation. An operation can reach a future RemoteOps transport and still fail
release acceptance unless governance receipts are complete.

## Current Security Boundary

No callable RemoteOps transport currently exists. DiagnosticsOS, xtask, app /
Autogenesis, and MCP probe entrypoints return the exact
`kagiroi.remoteops.security_floor.v1` blocked report with
`migration_disabled=true`, `attempted=false`, `network_write_attempted=false`,
`mutation_allowed=false`, `acceptance_eligible=false`, and
`release_proof=false`.

Wayland/presentable-surface + XChan2 ArtifactStream is a separate generic plane. It neither
returns nor consumes the RemoteOps floor unless an explicit app launch requests
a RemoteOps operation.

The former UDP / JSON-RPC / Obs / cap-session / receipt surfaces are deleted
and guarded caller-zero. The protocol crate provides bounded cryptographic
mechanism only; it is not a production origin and cannot make this spec active.

## Future Object Model

| Object | Role |
| --- | --- |
| `GovernedMutationIntentV1` | operation, effect class, target namespace, requested mutation |
| `ApprovalRecordV1` | policy token, approver, scope, expiry, digest |
| `IdempotencyKeyV1` | duplicate detection and replay-safe operation key |
| `CanaryAssessReceiptV1` | pre-apply canary verdict and observed risk |
| `PromoteReceiptV1` | promotion from canary to apply lane |
| `RollbackReceiptV1` | executable rollback path and verification receipt |
| `AuditReceiptV1` | persisted mutation audit with release/run identity |

## Primary Acceptance Semantics

A future RemoteOps mutation may be accepted only when authenticated transport,
source/run identity, intent, approval, idempotency, canary, apply/promote,
rollback, and audit receipts bind to the same operation digest.

## Non-Acceptance / Diagnostic-Only Semantics

RemoteOps response success, UDP reachability, read-only preview, source-symbol
proof, serial output, and missing rollback are not mutation acceptance.

## Negative Corpus

Required cases include mutation without approval, duplicate mutation without
idempotency, skipped canary, apply without rollback, admin through legacy UDP,
readonly preview promoted, wrong policy token, and expired approval.

## Release Binding

`0.14.0` is the planned closeout target, not a current pass. It remains blocked
until a production authenticated transport origin and governed same-run
receipts exist and strict verification succeeds.

## Deferred Items

Operator approval UX and external policy backends are deferred. The release
contract requires evidence shape and fail-closed semantics first.

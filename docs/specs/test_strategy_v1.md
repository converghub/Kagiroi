---
doc_id: SPEC-TEST-STRATEGY-V1
type: spec
status: active
owner:
  - docs
  - xtask
  - verification
version: test-strategy-v1
source_of_truth: docs
applies_to:
  - AGENTS.md
  - docs/specs/**
  - docs/ops/runbooks/workflow-gates.md
  - xtask/src/cmd/**
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - libraryOS/networkos/src/net/**
  - tools/improvementd/src/**
related_tests:
  - xtask/src/cmd/klog2.rs
  - xtask/src/cmd/boundary_policy.rs
  - tools/improvementd/src/episode.rs
supersedes: []
validated_at:
  commit: pending-test-strategy-v1
  ci_job: local-docs-governance
replaced_by: null
generated_from: null
---
# Kagiroi Test Strategy v1
最終更新: 2026-12-24 (JST)

## 目的
`test_strategy.v1` は、Kagiroi の contract / transport / proof / self-improvement work に対して、局所 happy-path test ではなく contract matrix から生成されるテスト体系を要求する。

Kagiroi では、テストは実装の副産物ではない。テストは contract の一部であり、state transition、artifact completeness、transport loss、legacy fallback rejection、performance budget を検証する source-of-truth である。

## Core Rule
AI は opportunistic にテストを追加しない。contract / transport / proof work では、まず以下を定義してから test code を書く。

- Contract ID
- State transition under test
- Structured event
- Artifact path
- Completeness condition
- Invalidation condition
- Fixture type
- Expected verdict

For every positive test, include at least one negative or invalidation test. For every fallback path, include a test proving it cannot affect acceptance. For every ACK, include wrong digest, wrong stream, duplicate, and regression tests. For every transport, include loss / backpressure / sequence gap tests.

Happy-path-only test additions are not sufficient for Done.

## Required Test Families
Every important contract should be covered by these families as risk and maturity require:

1. Contract test
2. Model-based test
3. Property-based test
4. Mutation / fault injection test
5. Coverage-guided fuzz test
6. Differential test
7. Replay test
8. Artifact completeness test
9. Boundary policy static test
10. Performance regression test
11. Self-improvement episode test
12. Live acceptance simulation test

## Contract Matrix
Every active contract must define this matrix.

| Test class | Required oracle |
|---|---|
| Positive | valid event chain returns `Pass` |
| Missing transition | required transition absence returns `Fail` or a contract-defined blocker |
| Synthetic edge rejection | fabricated edge / synthetic event cannot produce `Pass` |
| Legacy fallback rejection | legacy marker / serial fallback cannot affect strict acceptance |
| Loss / invalidation | trace loss / network loss / artifact loss returns `Invalid` |
| Reordering / sequence gap | event reorder / sequence gap is detected |
| Duplicate | duplicate event / duplicate ACK is idempotent or a conflict |
| Wrong digest | digest mismatch returns `Invalid` |
| Wrong lane | lane / stream / endpoint mismatch is rejected |
| Timeout | timeout survival is not `Pass` |
| Diagnostic fallback | diagnostic fallback cannot change acceptance verdict |
| Performance | fast path budget is preserved |

## Test Gate Promotion Levels
Having tests is not enough. Every contract must report a readiness level, and release / strict acceptance must not treat a lower level as complete.

| Level | Meaning | Release implication |
|---|---|---|
| L0 Declared | contract id / state machine / required evidence are documented | planning only |
| L1 Matrix-defined | positive / negative / invalidation / fallback / perf matrix exists | implementation may start |
| L2 Test-backed | the matrix rows are ordinary tests that run the contract's production code and pass | local gate eligible |
| L3 Corpus-backed | negative corpus / golden artifact / replay fixture fixes expected verdicts | regression gate eligible |
| L4 Model-checked | model-based / property / differential / fuzz / fault-injection checks major invariants | pre-release gate eligible |
| Strict live acceptance | live artifact and completeness report are composed into acceptance gates | strict acceptance eligible |

Important contracts are not `done` until at least L3. Contracts that participate in release / strict acceptance must reach strict live acceptance. Passing host tests are not a substitute for live artifacts.

A level is judged from the results of the tests themselves. A tool that only
looks for test names or symbols in the source does not count for any level: the
former `test contract-matrix`, `check test-matrix`, `check test-architecture`,
`test golden-artifacts`, `test perf-contract` and `fault inject` commands were
removed on 2026-12-24. They did that, replayed hand-written samples mostly
through a model of their own, or ran one ordinary test a second time.

## Model-Based Testing
State-machine contracts must have a pure host-side model. Runtime implementation and model should converge on the same verdict for the same action sequence.

ArtifactStream model:

```rust
enum ArtifactModelState {
    Closed,
    DescriptorPublished,
    DescriptorVerified,
    Ready,
    Streaming,
    Draining,
    Complete,
    Invalidated,
}

enum ArtifactAction {
    OpenDescriptor,
    VerifyDescriptor,
    PublishChunk { seq: u64, digest: Digest256 },
    DuplicateChunkSameDigest,
    DuplicateChunkDifferentDigest,
    Ack { seq: u64, digest: Digest256, offset: u32 },
    BadAckWrongDigest,
    NetworkLoss,
    Complete,
}
```

Required properties:

- `Complete` is reachable only if all chunks are digest-verified and ACKed.
- Bad ACK never advances the KLog2 consumer cursor.
- Duplicate frame with different digest invalidates the stream.
- Network loss during streaming invalidates the stream.
- Payload generation does not advance the KLog2 consumer cursor.

## Stateful Differential Testing
The model and implementation must agree on verdict and cursor progress.

```rust
let model = ArtifactModel::run(actions.clone());
let implementation = ArtifactStreamRuntime::run(actions);
assert_eq!(implementation.verdict(), model.verdict());
assert_eq!(implementation.acked_offset(), model.acked_offset());
```

## Fault Injection
Fault injection uses contract verdict as the oracle, not diagnostic logs.

Required fault classes:

- KLog2: sequence gap, chunk rotation loss, corrupted event header, wrong payload len, duplicate event seq, wrong producer id
- ArtifactStream: missing chunk, duplicate different digest, wrong ACK, ACK regression, network loss overlap, stream reset without invalidation
- NetworkOS: RX queue overflow, dropped datagram, stuck backpressure, port mismatch, namespace mismatch
- presentable-surface: missing kernel write, WindowReady-only terminal, derived state ahead of event log, legacy fallback used
- RemoteOps: stale token, bad cap session, artifact ACK without stream, artifact close before complete
- Episode: diff outside allowed paths, missing rollback, evidence digest missing from bundle, invalid artifact report

Each fault is an ordinary test that feeds the damaged input to the production
verifier and asserts its verdict and primary reason. A model-only test does not
count. A fault test is still not a substitute for live artifact acceptance.

## Coverage-Guided Fuzzing
Fuzzing targets host-side parsers and verifiers for ABI / report / witness formats.

Required fuzz targets:

- KLog2 parser
- ArtifactStream descriptor parser
- ArtifactChunkFrame parser
- ArtifactAck parser
- presentable-surface event converter
- Episode contract parser
- Storage evidence parser
- CapGraph witness parser
- MapTx witness parser
- XChan2 descriptor validator

Fuzz invariants:

- parser never panics
- invalid payload never returns `Pass`
- unknown flags fail closed
- offset + len overflow is rejected
- all-zero digest is rejected
- wrong lane is rejected

## Metamorphic Testing
Contract verdicts must be stable under safe transformations.

- ArtifactStream: duplicate chunk with same digest does not change verdict.
- ArtifactStream: duplicate chunk with different digest changes verdict to `Invalid`.
- ArtifactStream: post-ACK diagnostic recapture can report guest-side ACK /
  completion events, but it remains `acceptance_eligible=false` and cannot
  replace the primary XChan2 ArtifactStream report.
- presentable-surface: adding diagnostic events does not change strict verdict.
- presentable-surface: adding legacy `WindowReady` does not make strict presentable-surface pass.
- Episode: adding diagnostic fallback artifact does not make `accepted=true`.
- EvidenceBundle: reordering artifacts after canonical sort does not change bundle root.

## Golden Artifact Tests
Kagiroi maintains small golden episodes and expected reports for replay.

A fixture is worth keeping only when a test feeds it to the production verifier.
Each fixture must contain input events, expected report JSON, expected verdict,
and expected primary reason. No such corpus is stored today:
ArtifactStream traces are built inside the tests of
`xtask/src/cmd/klog2.rs` instead of being stored.

Fixture reports are regression evidence only; they are not live acceptance
artifacts and must keep `acceptance_eligible=false`.

## Performance Regression Tests
Fast path performance is part of correctness.

Required budgets:

- KLog2 emit: no allocation, no formatting, max ns per event, max bytes overhead
- ArtifactStream: max chunk publish time, max ACK processing time, max report build time
- presentable-surface audit: max parse time per event, max contract evaluation time
- NetworkOS: bounded RX ingest time and bounded structured overflow event emit

The fast path must not start doing JSON, serial I/O, unbounded allocation, or
unbounded locking. Speed is judged by measuring a run, not by searching the
source for forbidden words.

## Static Boundary Tests
Boundary policy is a test class, not only a lint.

Target command:

```bash
out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
```

Required forbidden active-path patterns:

- `serial_println` in fast path
- `serde_json` in binary artifact fast path
- `String` / `Vec` allocation from unbounded user input in fast path
- new `starts_with(...)` / `contains(...)` blocker matching in acceptance logic
- `WindowReady` accepted as strict presentable-surface terminal
- RemoteOps `klog2_trace_dump` with `acceptance_eligible=true`
- advancing the acceptance artifact cursor without a digest-verified `ArtifactAckV1` for the matching chunk

## Feature-Specific Required Tests
### ArtifactStream

```rust
#[test]
fn artifact_descriptor_digest_rejects_tampered_ring_magic() {}
#[test]
fn artifact_descriptor_digest_rejects_wrong_xchan2_lane() {}
#[test]
fn artifact_frame_rejects_offset_len_overflow() {}
#[test]
fn duplicate_frame_same_digest_is_idempotent() {}
#[test]
fn duplicate_frame_different_digest_invalidates_stream() {}
#[test]
fn missing_chunk_seq_invalidates_stream() {}
#[test]
fn ack_wrong_stream_id_rejected() {}
#[test]
fn ack_wrong_payload_digest_rejected() {}
#[test]
fn ack_regressing_offset_rejected() {}
#[test]
fn payload_generation_does_not_advance_klog2_consumer_cursor() {}
#[test]
fn digest_bound_ack_advances_klog2_consumer_cursor() {}
#[test]
fn network_loss_overlap_invalidates_artifact_stream() {}
#[test]
fn network_loss_before_stream_does_not_invalidate_artifact_stream() {}
#[test]
fn network_loss_after_completed_stream_does_not_invalidate_artifact_stream() {}
```

### NetworkOS

```rust
#[test]
fn network_loss_event_is_klog2_proof_class_or_invalidation_input() {}
#[test]
fn rxq_overflow_during_artifact_stream_marks_network_transport_invalid() {}
#[test]
fn serial_log_is_not_required_for_network_loss_detection() {}
```

### Presentable Surface

```rust
#[test]
fn presentable_surface_strict_rejects_window_ready_terminal() {}
#[test]
fn presentable_surface_strict_rejects_legacy_bootstrap_fallback() {}
#[test]
fn presentable_surface_invalid_when_trace_loss_in_critical_interval() {}
#[test]
fn presentable_surface_invalid_when_derived_state_ahead_of_event_sourced_state() {}
#[test]
fn presentable_surface_missing_kernel_write_reports_xdg_bind_intent_no_kernel_write() {}
#[test]
fn presentable_surface_ppoll_omitted_comes_from_measured_facts_not_fixed_false() {}
#[test]
fn presentable_surface_does_not_mix_lanes_between_clients() {}
```

### Episode / Self-Improvement

```rust
// Every broken binding of an episode (diff scope, merkle, contracts, rollback baseline) in one table.
#[test]
fn complete_episodes_pass_and_each_broken_binding_is_rejected() {}
#[test]
fn episode_rejects_remoteops_success_without_product_contract_pass() {}
```

### AGENTS / Governance
Governance checks must ensure:

- AGENTS keeps Anti-Patchwork Rule, Contract-First Debugging, No New Legacy Acceptance Paths, Transport Plane Separation Rule, RemoteOps / NetworkOS Rule, Architecture Change Threshold, Root Cause Closure Template.
- No new `serial.log` primary evidence path enters workflow gates.
- No new RemoteOps JSON / UDP bulk evidence acceptance path is introduced.
- No new active B7 / WindowReady strict acceptance path is introduced.

## Test Plan Artifact
Done Report must include:

```text
Test matrix:
Positive:
Negative:
Invalidation:
Legacy fallback rejection:
Performance:
Live artifact:
```

If the contract is below its required gate level, the Done Report must include:

```text
Test gate level:
Required level:
Missing evidence:
Blocked acceptance:
```

## Advanced Test Technology
The following are future required capabilities, not optional experiments:

- TLA+ / PlusCal model for ArtifactStream cursor / ACK / loss invariants.
- Loom tests for KLog2 ring / frozen chunks / ACK cursor concurrency.
- Differential replay between Contract VM result and runtime report result.
- Mutation testing that proves tests fail when ACK digest checks, WindowReady rejection, network loss invalidation, or cursor discipline are removed.
- Grammar-based fuzzing for JSON contracts and witness formats.
- Stateful corpus minimization that turns fuzz failures into golden fixtures.

## Implementation Order
Recommended commit line:

1. `docs(test): Kagiroi Test Strategy v1`
2. `test(artifact-stream): model-based tests`
3. `test(artifact-stream): structured network loss invalidates overlapping stream`
4. `test(presentable_surface): strict negative corpus`
5. `test(episode): v2 readiness corpus`
6. `perf(test): fast path budget measurements`

Initial priority:

1. `klog2.artifact_stream.v1`
2. `network.native_socket.v1` as an independent NetworkOS product contract
3. `wayland.presentable_surface.v1` / `presentable_surface.runtime_stop.v1`
4. `remote_ops.control_plane.v1`
5. `agent.episode.v1`
6. `storage.commit.v1`
7. `capgraph.transition.v1`
8. `service.hotload.v1`
9. `kernel.boundary.v1`

---
doc_id: SPEC-XCHAN2-UNIFIED-DATAPLANE-V1
type: spec
status: active
owner:
  - abi
  - runtime
  - networkos
  - storageos
  - diagnosticsos
  - xtask
version: 2026-06-15-p4-xchan2-unified-dataplane
source_of_truth: docs/specs/xchan2_unified_dataplane_v1.md
applies_to:
  - abi/src/xchan2.rs
  - libraryOS/kagiroi_rt/src/xchan2.rs
  - libraryOS/kagiroi_rt/src/xchan2/profile.rs
  - libraryOS/common/src/xchan2.rs
  - libraryOS/common/src/xchan2/registry.rs
  - libraryOS/networkos/src/xchan2.rs
  - libraryOS/storageos/src/xchan2.rs
  - libraryOS/diagnosticsos/src/klog3_xchan.rs
related_tests:
  - abi/src/xchan2.rs
  - libraryOS/kagiroi_rt/src/xchan2.rs
supersedes: []
validated_at:
  commit: local-working-tree
  ci_job: manual-p4-xchan2-unified-dataplane-2026-06-15
replaced_by: null
generated_from: docs/goal.md#p4-xchan2-unified-evidence-dataplane
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# XChan2 Unified Dataplane V1

XChan2 Unified Dataplane V1 is the P4 local review-lineage surface for
evidence-carrying rings across IPC, storage, network, telemetry, RemoteOps,
and artifact transport.

The local audit verifies descriptor shape and fail-closed negative cases. It
does not make local artifacts release proof.

## Rings

- ownership ring
- message ring
- completion ring
- control ring

Every evidence frame carries `trace_id`, `stream_id`, `seq`, payload digest,
and `lease_epoch`. Artifact transport additionally requires a digest-bound
host ACK and guest cursor ordering after that ACK.

## Negative Corpus

The strict gate must reject:

- `trace_id_zero`
- `seq_gap_without_drop_record`
- `duplicate_seq_conflict`
- `ack_without_digest`
- `cursor_advance_before_host_ack`
- `buffer_reuse_without_reclaim`
- `lease_expired_doorbell`
- `control_response_blocked_by_bulk_transfer`

## Artifacts

- `xchan2-descriptor-registry.json`
- `xchan2-ring-corruption-report.json`
- `xchan2-backpressure-report.json`
- `xchan2-idempotency-report.json`
- `xchan2-artifact-transport-report.json`

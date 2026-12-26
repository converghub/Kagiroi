---
doc_id: SPEC-PROGRESS-ENGINE-V1
type: spec
status: active
owner:
  - displayos
version: v1
source_of_truth: docs
applies_to:
  - libraryOS/displayos/src/runtime/progress.rs
  - libraryOS/displayos/src/runtime/service_kick.rs
related_tests:
  - kernel/src/sched/handoff.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-sched-progress-refresh-2026-05-05
replaced_by: null
generated_from: null
---
# Progress Engine V1

## Purpose
- DisplayOS asks for progress through typed targets, actions, reasons, and results.
- The progress engine owns throttling, reentry guard, backoff, queueing, and handoff escalation.

## Types
- `ProgressTarget` identifies what should move: service, Linux runtime, Wayland runtime, IPC sequence, storage sequence, or temporary raw pid.
- `ProgressAction` identifies how to move it: ready hint, bounded handoff, service kick, wait resume, or IPC continuation.
- `ProgressReason` provides typed policy context for backoff and diagnostics.
- `ProgressResult` reports whether progress happened, was deferred, was rejected, or hit kernel backpressure.

## Service Kick
- Service process progress should go through `service_kick`.
- `service_kick` starts with ready hints and keeps reserved service pid details out of DisplayOS policy code.
- The current `ServiceId -> pid` mapping is a transitional resolver for reserved services. It is intentionally centralized so a future OrchestratorOS service graph can replace fixed pid lookup without changing DisplayOS policy call sites.

## Handoff Escalation
- Raw pid handoff is allowed only inside the progress engine or explicitly transitional compatibility paths.
- New DisplayOS code should request `ProgressTarget::Service`, `ProgressTarget::LinuxRuntime`, or `ProgressTarget::WaylandRuntime`.
- DisplayOS policy code must not directly request `ProgressAction::Handoff`; the verifier allowlist confines generic handoff to `progress.rs` internals and explicit low-level compatibility/demo paths.
- `ProgressAction::Handoff` is a low-level escalation primitive, not an application policy action. Policy call sites must express intent as `StorageProgress`, `StorageBootstrap`, `RuntimeProgress`, `RuntimeBootstrap`, `ServiceKick`, `IpcContinue`, or `ReadyHint`.

## Semantic Action Ownership
- Storage bootstrap uses `ProgressAction::StorageBootstrap`.
- Storage teardown or completion polling uses `ProgressAction::StorageProgress`.
- Network service progress uses `ProgressAction::ServiceKick`.
- Wayland runtime progress uses `ProgressAction::RuntimeProgress`, `ProgressAction::RuntimeBootstrap`, or `ProgressAction::ReadyHint`.
- Orchestrator spawn progress uses `ProgressAction::ServiceKick` or `ProgressAction::IpcContinue`.
- Backoff and retry policy must branch on typed `ProgressReason`, not string prefixes such as legacy `gtk_boot` or `wayland_bootstrap`.

## Current Migration State
- RUNFOR primary migration is complete for active implementation and logs.
- `runtime/run_for.rs` no longer exists.
- `runtime::progress` is the primary module.
- `RunForOutcome` has been removed; compatibility callers use `ProgressResult`.
- Direct `[RUNFOR]` logs are forbidden; deprecated `run_for` wrappers remain only as ABI/API compatibility shims.

## Remaining Cleanup Buckets
- Progress cleanup: reduce transitional raw-pid handoff callers to semantic `ProgressTarget` and `ProgressAction` variants.
- Identity cleanup: replace the current proc-stats façade with a full typed process-lifetime registry when exit/zombie lifecycle is surfaced.
- IPC cleanup: keep async submit paths handoff-free and confine blocking waitset/handoff assistance to IPC/blocking-wait helpers.

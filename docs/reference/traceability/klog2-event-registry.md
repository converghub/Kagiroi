---
doc_id: REF-KLOG2-EVENT-REGISTRY
type: reference
status: active
owner:
  - diagnostics
  - displayos
  - xtask
version: klog2-v1
source_of_truth: docs
applies_to:
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
related_tests:
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
supersedes: []
validated_at:
  commit: pending-klog2-closeout
  ci_job: local-focused-klog2
replaced_by: null
generated_from: abi/src/klog2.rs
---

# KLog2 Event Registry
最終更新: 2026-05-06 (JST)

KLog2 v1 event IDs are compile-time constants. Runtime writers must not perform string lookup, dynamic schema lookup, formatting, allocation, JSON serialization, compression, checksum, syscall, serial write, or global-lock acquisition on the emit hot path.

| Event | ID | Class | Overflow policy | Primary owner |
|---|---:|---|---|---|
| `BootStage` | `0x00000001` | `diagnostic` | `lossy-with-counter` | `kernel` |
| `CapabilityGrant` | `0x00010001` | `diagnostic` | `lossy-with-counter` | `kernel` |
| `CapabilityReject` | `0x00010002` | `proof` | `lossless-or-invalidate` | `kernel` |
| `SpawnPlanCreated` | `0x00020001` | `proof` | `lossless-or-invalidate` | `orchestrator` |
| `ProcessCreated` | `0x00020002` | `proof` | `lossless-or-invalidate` | `orchestrator` |
| `AppLifecycle` | `0x00030001` | `proof` | `lossless-or-invalidate` | `displayos` |
| `DisplaySessionCreated` | `0x00040001` | `proof` | `lossless-or-invalidate` | `displayos` |
| `SurfaceCreated` | `0x00040002` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WindowRoleAssigned` | `0x00040003` | `proof` | `lossless-or-invalidate` | `displayos` |
| `ConfigureSent` | `0x00040004` | `proof` | `lossless-or-invalidate` | `displayos` |
| `ConfigureReadObserved` | `0x0005001a` | `proof` | `lossless-or-invalidate` | `displayos` |
| `ConfigureDispatchObserved` | `0x0005001b` | `proof` | `lossless-or-invalidate` | `displayos` |
| `AckConfigureIntentObserved` | `0x0005001c` | `proof` | `lossless-or-invalidate` | `displayos` |
| `AckConfigureOutboundQueued` | `0x0005001d` | `proof` | `lossless-or-invalidate` | `displayos` |
| `AckConfigureFlushIntent` | `0x0005001e` | `proof` | `lossless-or-invalidate` | `displayos` |
| `KernelWriteAckConfigure` | `0x0005001f` | `proof` | `lossless-or-invalidate` | `displayos` |
| `ServerDecodedAckConfigure` | `0x00050020` | `proof` | `lossless-or-invalidate` | `displayos` |
| `AckConfigureSeen` | `0x00040005` | `proof` | `lossless-or-invalidate` | `displayos` |
| `CommitAfterAckSeen` | `0x00040006` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WindowReady` | `0x00040007` | `proof` | `lossless-or-invalidate` | `displayos` |
| `PresentableSurfaceReady` | `0x0004000d` | `proof` | `lossless-or-invalidate` | `displayos` |
| `FirstFrameReady` | `0x00040008` | `proof` | `lossless-or-invalidate` | `displayos` |
| `FocusRouteChanged` | `0x00040009` | `proof` | `lossless-or-invalidate` | `displayos` |
| `InputEventRouted` | `0x0004000a` | `proof` | `lossless-or-invalidate` | `displayos` |
| `InputDeviceReady` | `0x0004000b` | `proof` | `lossless-or-invalidate` | `displayos` |
| `ShellReady` | `0x0004000c` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WaylandGlobalAdvertised` | `0x00050001` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WaylandRegistryBind` | `0x00050002` | `proof` | `lossless-or-invalidate` | `displayos` |
| `XdgBound` | `0x00050003` | `proof` | `lossless-or-invalidate` | `displayos` |
| `GetXdgSurface` | `0x00050004` | `proof` | `lossless-or-invalidate` | `displayos` |
| `GetToplevel` | `0x00050005` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WaylandLadder` | `0x00050006` | `diagnostic` | `lossy-with-counter` | `displayos` |
| `WaylandBlocker` | `0x00050007` | `diagnostic` | `lossy-with-counter` | `displayos` |
| `NetworkTransportAuthority` | `0x00070001` | `proof` | `lossless-or-invalidate` | `networkos` |
| `LaneFailedClosed` | `0x00070002` | `proof` | `lossless-or-invalidate` | `networkos` |
| `GateVerdict` | `0x00080001` | `proof` | `lossless-or-invalidate` | `xtask` |
| `TraceLoss` | `0x00080002` | `emergency` | `lossless-or-invalidate` | `traceos` |
| `TraceEpisodeStarted` | `0x00080003` | `proof` | `lossless-or-invalidate` | `traceos` |
| `TraceEpisodeEnded` | `0x00080004` | `proof` | `lossless-or-invalidate` | `traceos` |
| `RingSnapshotBoundary` | `0x00080005` | `proof` | `lossless-or-invalidate` | `traceos` |
| `ProducerHeartbeat` | `0x00080006` | `diagnostic` | `lossy-with-counter` | `traceos` |
| `SchemaDictionaryPublished` | `0x00080007` | `proof` | `lossless-or-invalidate` | `traceos` |
| `EntityDictionaryPublished` | `0x00080008` | `proof` | `lossless-or-invalidate` | `traceos` |
| `GateEvaluationStarted` | `0x00080009` | `proof` | `lossless-or-invalidate` | `hostcollector` |
| `GateEvaluationFinished` | `0x0008000a` | `proof` | `lossless-or-invalidate` | `hostcollector` |
| `GateCandidateObserved` | `0x0008000b` | `proof` | `lossless-or-invalidate` | `hostcollector` |
| `GateEdgeMissing` | `0x0008000c` | `proof` | `lossless-or-invalidate` | `hostcollector` |
| `GateInvalidated` | `0x0008000d` | `proof` | `lossless-or-invalidate` | `hostcollector` |
| `ReplaySegmentStarted` | `0x0008000e` | `diagnostic` | `lossy-with-counter` | `hostcollector` |
| `ReplaySegmentDiverged` | `0x0008000f` | `diagnostic` | `lossy-with-counter` | `hostcollector` |
| `ProbeDecisionIssued` | `0x00080010` | `diagnostic` | `lossy-with-counter` | `hostcollector` |
| `PatchHypothesisIssued` | `0x00080011` | `diagnostic` | `lossy-with-counter` | `hostcollector` |
| `FdRegistered` | `0x00090001` | `proof` | `lossless-or-invalidate` | `kernel` |
| `FdReadinessChanged` | `0x00090002` | `proof` | `lossless-or-invalidate` | `kernel` |
| `PpollWaitRegistered` | `0x00090003` | `proof` | `lossless-or-invalidate` | `kernel` |
| `PpollWaitResumed` | `0x00090004` | `proof` | `lossless-or-invalidate` | `kernel` |
| `EventFdWrite` | `0x00090005` | `diagnostic` | `lossy-with-counter` | `kernel` |
| `EventFdWake` | `0x00090006` | `diagnostic` | `lossy-with-counter` | `kernel` |
| `FdIdentityMismatch` | `0x00090007` | `proof` | `lossless-or-invalidate` | `kernel` |
| `SchedulerTickSample` | `0x000a0001` | `perf` | `sampled-drop` | `kernel` |
| `SchedulerHandoff` | `0x000a0002` | `diagnostic` | `lossy-with-counter` | `kernel` |
| `WaitsetSnapshot` | `0x000a0003` | `proof` | `lossless-or-invalidate` | `kernel` |
| `WriterCandidateSelected` | `0x000a0004` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WriterCandidateStarved` | `0x000a0005` | `proof` | `lossless-or-invalidate` | `displayos` |
| `WriterCandidateBlockedOnFutex` | `0x000a0006` | `proof` | `lossless-or-invalidate` | `displayos` |
| `RegisteredWaitArmed` | `0x000a0007` | `diagnostic` | `lossy-with-counter` | `displayos` |
| `RegisteredWaitResumed` | `0x000a0008` | `diagnostic` | `lossy-with-counter` | `displayos` |
| `IdleWindowObserved` | `0x000a0009` | `diagnostic` | `lossless-or-invalidate` | `displayos` |
| `IdleWindowServiceTicks` | `0x000a000a` | `diagnostic` | `lossless-or-invalidate` | `displayos` |
| `IdleWindowShellWork` | `0x000a000b` | `diagnostic` | `lossless-or-invalidate` | `displayos` |
| `IdleWindowSite` | `0x000a000c` | `diagnostic` | `lossless-or-invalidate` | `displayos` |
| `ShellCommandParsed` | `0x000b0001` | `proof` | `lossless-or-invalidate` | `displayos` |
| `AppEffectObserved` | `0x000b0002` | `proof` | `lossless-or-invalidate` | `displayos` |
| `StorageFileCompleted` | `0x000b0029` | `proof` | `lossless-or-invalidate` | `displayos` |
| `StorageFileRejected` | `0x000b0027` | `proof` | `lossless-or-invalidate` | `displayos` |
| `RootGraphicsDisplayInfoObserved` | `0x000b0028` | `proof` | `lossless-or-invalidate` | `displayos` |

## Fail-closed notes

- `Proof` and `Emergency` events use `LosslessOrInvalidate`; if the ring cannot store them, the writer records `TraceLoss` when space remains and increments proof drop counters.
- `Diagnostic` events may be dropped with counters.
- `Perf` events are sampling candidates and may be dropped without invalidating gates.
- Kernel-owned events are primitive protection/isolation/resource facts only. Wayland, DBus, GTK, RemoteOps protocol, and WindowReady semantics remain libOS/service authority.
- `WindowReady` and `B7_*` reason codes are deprecated compatibility-only records for old traces. Strict `wayland.presentable_surface.v1` acceptance uses `PresentableSurfaceReady` and canonical `PRESENTABLE_SURFACE_*` reason codes, including `PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE`, `PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG`, and `PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_USED`.

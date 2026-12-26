---
doc_id: SPEC-KAGIROI-APP-LIFECYCLE-V1
type: spec
status: active
owner:
  - architecture
  - orchestrator
version: v1
source_of_truth: docs
applies_to:
  - docs/specs/**
  - docs/architecture/target/application_substrate_v1.md
  - apps/kagiroi_native_window_probe/**
  - crates/kagiroi_proof/**
  - libraryOS/orchestratoros/src/**
  - libraryOS/displayos/src/**
related_tests:
  - libraryOS/displayos/tests/display_session_readiness_tests.rs
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Kagiroi App Lifecycle v1
最終更新: 2026-05-05 (JST)

## 目的
- Native app と compatibility app を同じ lifecycle vocabulary で観測する。
- DBus activation、Wayland surface、GTK readiness を混同しない。
- `WindowReady` 失敗を substrate blocker と protocol ladder blockerへ fail-closed に分類する。

## State Machine
```text
SpawnRequested
  -> SpawnPlanned
  -> CapabilitiesResolved
  -> ProcessCreated
  -> RuntimeObserved
  -> EventLoopAlive
  -> ServiceReady | ServiceNotRequired
  -> SurfaceReady
  -> WindowReady
  -> Exited
```

`Exited` may be reached from any post-spawn state, but the exit reason must preserve the last observed state.

## State Definitions
| State | Definition | Example evidence |
|---|---|---|
| `SpawnRequested` | Launch/import request accepted; manifest/capability/service graph may be unresolved. | request receipt, app id, caller identity |
| `SpawnPlanned` | Orchestrator produced a spawn plan. | spawn plan id, bundle/profile selection |
| `CapabilitiesResolved` | Display/storage/network/DBus/diagnostics grants are fixed. | capability manifest digest, resolved grant set |
| `ProcessCreated` | kernel/libOS process pid exists. | pid allocation, spawn ack |
| `RuntimeObserved` | runtime census observes process/app. | census row, runtime heartbeat |
| `EventLoopAlive` | FD readiness, syscall activity, scheduler tick, or progress event proves event-loop activity. | poll/epoll/futex progress, readiness tick |
| `ServiceReady` | required service endpoint responds. | DBus/query listener/RemoteOps response |
| `ServiceNotRequired` | spawn readiness contract states that no service endpoint proof is required before display surface readiness. | `ReadinessContract.service_required=false` |
| `SurfaceReady` | display/session substrate surface object exists. | native surface id or Wayland `wl_surface` |
| `WindowReady` | user-visible window candidate exists after role assignment, configure, matching `ack_configure(serial)`, and a post-ack commit. | native toplevel, or xdg toplevel configure/ack/commit equivalent |
| `Exited` | app/process ended with classified reason. | exit code/signal plus last lifecycle state |

## DisplaySession Substrate
- DisplayOS owns the native `DisplaySession` substrate and tracks `SessionId`, `SurfaceId`, `Surface`, `WindowRole`, `Commit`, `Frame`, input route, visibility, focus, and close-request state independently from compatibility protocols.
- `WindowReadinessFsm` is the native readiness gate. `SurfaceReady` is reached when a substrate surface exists, but `WindowReady` requires a role assignment, configure, matching `ack_configure(serial)`, and a subsequent commit observed after that ack.
- DisplayOS emits or derives display-authority events for `surface_ready`, `role_assigned`, `configure`, `ack_configure`, `commit_after_ack`, `window_ready`, and `first_frame_ready`. These events are `proof_authority=display_observed` and are the strict proof source for display-owned readiness.
- Wayland/GTK evidence must enter the substrate through explicit adapter mapping. A `wl_surface` maps only to `SurfaceReady`; `xdg_toplevel` configure/ack/commit maps to the native `WindowReady` gate without changing DBus activation or Actions.List safety rules.

`apps/kagiroi_native_window_probe` may emit self-reported migration diagnostics,
but it must not emit strict `surface_ready/window_ready/first_frame_ready` as if
the app itself were authoritative. Strict lifecycle verification consumes typed
DisplayOS/OrchestratorOS authority events from one digest-bound KLog2/ArtifactStream
snapshot and requires matching run, boot/episode, session, surface, configure
serial, commit, and frame identity. The retired text `ProofGraph`, `NATIVE_*_STRICT`
gates, and self-reported migration acceptance paths are deleted.

## Orchestrator Runtime Substrate
- `libraryOS/orchestratoros/src/app_lifecycle.rs` defines `AppLifecycleFsm`, `AppLifecycleState`, `ServiceReadinessFsm`, `WindowReadinessFsm`, `AppInstanceId`, `RuntimeObservation`, and `ExitClassification`.
- `RuntimeObservation` is accepted only after `ProcessCreated`; invalid runtime evidence must not mutate the persisted observation.
- OrchestratorOS consumes DisplayOS-style `DisplayWindowEvidence` to advance window readiness. `SurfaceReady` evidence records only `SurfaceReady`; `WindowReady` requires role, configure, matching ack, and commit-after-ack evidence.
- `ExitClassification` is derived from the last observed lifecycle state and distinguishes exits before runtime observation, before window readiness, and after window readiness.
- `libraryOS/orchestratoros/src/spawn_plan.rs` defines `SpawnPlan` as the launch substrate contract for app identity, runtime personality, capability requests, and readiness invariants. `ReadinessContract.service_required=true` requires `ServiceReady` before `SurfaceReady`; otherwise the lifecycle records `ServiceNotRequired` rather than fabricating service evidence.

## Invariants
1. `WindowReady` implies `SurfaceReady`.
2. `SurfaceReady` implies `ProcessCreated`.
3. `ServiceReady` does not imply `WindowReady`.
4. DBus activation proof does not imply xdg toplevel readiness.
5. Wayland surface creation does not imply xdg-shell role assignment.
6. Compatibility-specific readiness must be mapped to substrate readiness explicitly.
7. Stale or mismatched `ack_configure(serial)` does not advance `WindowReady`.
8. `Exited` before xdg readiness must be classified as `B7_CLIENT_EXITED_BEFORE_XDG` or a more specific substrate blocker when B7 is under evaluation.

## Compatibility Mapping
| Compatibility evidence | Lifecycle mapping | Not enough for |
|---|---|---|
| DBus name owner appears | `ServiceReady` candidate | `SurfaceReady`, `WindowReady` |
| DBus `Actions.List` reply-backed action | action semantic proof candidate | xdg toplevel readiness |
| `wl_surface` created | `SurfaceReady` | xdg role, toplevel, window-ready |
| `xdg_wm_base` advertised/bound | Wayland ladder L6/L7 | `WindowReady` |
| `xdg_toplevel` configure/ack/commit | `WindowReady` candidate | first-frame proof |

## Trace Event
Lifecycle transitions should map to `docs/specs/trace_event_schema_v1.md`:

```json
{
  "schema": "kagiroi.trace_event.v1",
  "subsystem": "app_lifecycle",
  "event": "state_transition",
  "app_id": "org.gtk.Demo4",
  "from": "RuntimeObserved",
  "to": "SurfaceReady"
}
```

## Done
- All lifecycle states above are present.
- Native readiness is covered by same-run typed KLog2/Contract VM gates.
- Compatibility evidence has explicit mapping.
- `ServiceReady` and `WindowReady` are not conflated.

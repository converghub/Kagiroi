---
doc_id: ARCH-TARGET-APPLICATION-SUBSTRATE-V1
type: design
status: draft
owner:
  - architecture
  - displayos
version: v1
source_of_truth: docs
applies_to:
  - docs/architecture/target/**
  - docs/specs/kagiroi_app_lifecycle.md
  - docs/specs/kagiroi_capability_manifest_v1.md
  - docs/specs/kagiroi_event_substrate_v1.md
  - apps/kagiroi_native_window_probe/**
  - crates/kagiroi_proof/**
  - libraryOS/displayos/src/**
  - libraryOS/orchestratoros/src/**
related_tests:
  - libraryOS/displayos/tests/display_session_readiness_tests.rs
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Kagiroi Application Substrate v1
最終更新: 2026-05-05 (JST)

## 位置づけ
Kagiroi application substrate は、native app と Linux/Wayland app を同じ readiness vocabulary で観測するための target design である。

```text
Kagiroi native app
  -> Kagiroi Application Substrate
  -> DisplayOS Core

Linux / GTK app
  -> Linux Personality
  -> DBus / Wayland Compatibility Adapter
  -> Kagiroi Application Substrate
  -> DisplayOS Core
```

Wayland、DBus、GTK は compatibility adapter / personality の concern であり、application substrate の core semantics ではない。Kernel は保護、分離、資源多重化、最小機構に限定する。

## Substrate Responsibilities
- application lifecycle state を観測可能にする。
- capability manifest を readiness 判定の前提として扱う。
- compatibility-specific readiness を substrate readiness へ明示 mapping する。
- failure を generic runtime/window-ready ではなく concrete blocker に分類できるようにする。

## Runtime Structures
- `orchestratoros::AppLifecycleFsm` is the libOS runtime state machine for app readiness. It owns lifecycle state, runtime observation, service readiness, window readiness, and exit classification.
- `orchestratoros::ServiceReadinessFsm` gates service readiness on endpoint plus response evidence. Service proof never promotes `WindowReady`.
- `orchestratoros::WindowReadinessFsm` gates window readiness on surface, role, configure, and commit evidence. Surface proof alone remains `SurfaceReady`.
- `orchestratoros::SpawnPlan` carries the launch-side contract: app identity, runtime personality, capability requests, and the readiness invariant that surface does not imply window readiness.
- `orchestratoros::CapabilityManifest` / `CapabilityResolver` parse the v1 manifest subset and emit auditable libOS grants. Display and DBus are denied when unrequested.
- `orchestratoros::ServiceGraph` maps app manifests to provider edges. Display, DBus, network, and Wayland adapter edges are prerequisites for readiness evidence, not readiness evidence themselves.

## Native Probe Implementation Slice
`apps/kagiroi_native_window_probe` is the first native-path probe for this substrate. It is a no_std aarch64 user program that emits structured migration evidence for the app's requested lifecycle. It must not claim strict display-owned readiness by emitting bare `surface_ready`, `window_ready`, or `first_frame_ready` with app authority.

```text
CapabilitiesResolved
  -> ProcessCreated
  -> EventLoopAlive
  -> SurfaceReady(surface_id)
  -> RoleAssigned(surface_id, role=toplevel)
  -> Configure(surface_id, serial)
  -> AckConfigure(surface_id, serial)
  -> CommitAfterAck(surface_id, serial)
  -> WindowReady(surface_id, serial)
  -> FirstFrameReady(surface_id)
```

DisplayOS derives authority events from `DisplaySession` / `WindowReadinessFsm` for `surface_ready`, `role_assigned`, `configure`, `ack_configure`, `commit_after_ack`, `window_ready`, and `first_frame_ready`. OrchestratorOS consumes these events as `DisplayWindowEvidence`; surface evidence alone records `SurfaceReady` and never promotes `WindowReady`.

DisplayOS records this path as typed authority events and the strict consumer verifies
the object-correlated chain from one digest-bound KLog2/ArtifactStream snapshot.
`SurfaceReady` and `EventLoopAlive` are prerequisites only; configure, ack, commit,
window-ready, and first-frame evidence must match the same session, surface, serial,
boot/episode identity, and host-issued run identity. App self-report and text-derived
events are diagnostic only and cannot satisfy the strict contract. The retired
text `ProofGraph` and `NATIVE_*_STRICT` compatibility gates no longer exist.

## Non-responsibilities
- Kernel に Wayland/DBus/GTK policy を追加しない。
- DBus activation proof を window readiness として扱わない。
- `wl_surface` 作成を xdg toplevel readiness として扱わない。
- B7/GTK Demo4 final ACCEPT を docs wording だけで宣言しない。

## Lifecycle State Connection
The normative state machine is defined in `docs/specs/kagiroi_app_lifecycle.md`.
Linux event-loop evidence is governed by `docs/specs/kagiroi_event_substrate_v1.md`.

Key mapping:
| Substrate state | Native path | Linux/Wayland compatibility path |
|---|---|---|
| `CapabilitiesResolved` | manifest grants Display/Storage/Network capability | Linux personality grants FD/socket/poll plus display/dbus needs |
| `EventLoopAlive` | native event loop emits progress | Linux ABI poll/epoll/futex/syscall activity observed |
| `ServiceReady` | native service endpoint responds | DBus/query listener/RemoteOps endpoint responds |
| `SurfaceReady` | native display surface created | `wl_surface` exists, no xdg role implied |
| `WindowReady` | native toplevel/window candidate ready | xdg toplevel + configure/ack/commit equivalent evidence exists |

## Event Substrate Core
The event substrate is a libOS/personality contract for event-loop evidence. It is not kernel policy and does not add Wayland, DBus, or GTK semantics to the kernel.

| Event surface | Substrate meaning | Not enough for |
|---|---|---|
| `epoll` / `eventfd` / `futex` | FD readiness, wake, or wait progress after validated inputs | `SurfaceReady`, `WindowReady` |
| `timerfd` | timer expiry evidence after native timerfd runtime support and readiness are proven | `SurfaceReady`, `WindowReady` |
| `socketpair` | local IPC endpoint proof after domain/type/fd-array validation | close-on-exec/nonblocking persistence unless proven |
| `sendmsg` / `recvmsg` / `SCM_RIGHTS` | payload or FD transfer proof with exact control-message shape | FD metadata preservation unless proven |
| peer close/shutdown | concrete hangup/eof classification | generic `EventLoopAlive` success |

`EventLoopAlive` may use event substrate evidence only after the corresponding runtime behavior is implemented and tested. `ppoll`, `eventfd`, `timerfd`, `futex`, `socketpair`, and `SCM_RIGHTS` remain event-substrate evidence only; they do not substitute for native or Wayland window lifecycle proof.

## DisplaySession Core
DisplayOS owns a protocol-neutral `DisplaySession` substrate:

| Model | Core meaning |
|---|---|
| `SessionId` / `SurfaceId` | Native identifiers for a display session and surface. Compatibility adapters may derive them from protocol ids, but the core type is not Wayland-specific. |
| `Surface` | Surface lifecycle record containing role, latest commit/frame, input route, visibility, focus, close request, and readiness FSM. |
| `WindowRole` | Native role assignment. `Toplevel` is the role that can become a window-ready candidate; popup/subsurface roles remain surfaces unless another adapter explicitly maps them. |
| `Commit` / `Frame` | Commit evidence and optional frame evidence. A configure ack alone is not window-ready proof; a presentable commit after the ack is required. |
| `WindowReadinessFsm` | `SurfaceReady -> RoleAssigned -> Configured -> ConfigureAcked -> WindowReady` gate. |
| `DisplayAuthorityEvent` | DisplayOS-owned proof event derived from session state. Strict `window_ready` and `first_frame_ready` proof uses `proof_authority=display_observed`. |

Exit before `WindowReady` preserves the last substrate readiness state as an exit classification. This lets Wayland-specific review refine the result to `B7_CLIENT_EXITED_BEFORE_XDG` when appropriate without adding protocol policy to the kernel.

## Readiness Invariants
1. `WindowReady` implies `SurfaceReady`.
2. `SurfaceReady` implies `ProcessCreated`.
3. `ServiceReady` does not imply `WindowReady`.
4. DBus activation proof does not imply xdg toplevel readiness.
5. Wayland surface creation does not imply xdg-shell role assignment.
6. Compatibility-specific readiness must be mapped to substrate readiness explicitly.
7. A compatibility fallback action cannot create semantic proof in surface-no-xdg state.

## Failure Classification
Substrate blockers can be combined with Wayland ladder blockers:

| Substrate blocker | Meaning |
|---|---|
| `APP_CAPABILITIES_UNRESOLVED` | required capability grants are absent |
| `APP_SERVICE_NOT_READY` | required service endpoint did not respond |
| `APP_WINDOW_NOT_READY` | surface/service evidence exists but no window-ready candidate |
| `EXITED_BEFORE_WINDOW_READY` | the app exited before window-ready (failure edge) |

For Wayland compatibility, `APP_WINDOW_NOT_READY` must be refined by `docs/specs/wayland_minimal_ladder.md` whenever ladder evidence exists.

## Capability Manifest Connection
The manifest grammar and examples are defined in `docs/specs/kagiroi_capability_manifest_v1.md`.

Manifest resolution is a libOS/orchestrator contract. It must not introduce kernel-level policy about GTK, DBus, Wayland, or desktop semantics.

The runtime resolver enforces the following substrate boundaries:

| Runtime object | Boundary rule |
|---|---|
| `display.surface.create` | Grants permission to create a substrate surface; it does not prove `SurfaceReady`. |
| `display.window.toplevel` | Required for native toplevel or Wayland xdg-shell apps; it does not prove xdg role/configure/commit evidence. |
| `display.adapter.wayland` | Granted only for `linux-wayland` personality manifests. Native apps cannot opt into the Wayland adapter by spelling `protocol = "wayland"`. |
| `dbus.activation` / `dbus.actions` | Service graph edges only. They may block `ServiceReady`, but cannot promote surface or window readiness. |
| strict `restart = "none"` | Produces no recovery plan in the service graph; failure edges remain diagnostic evidence. |

## Done
- Application lifecycle states are defined in a normative spec.
- Native and Linux/Wayland capability manifests exist.
- `apps/kagiroi_native_window_probe` exists as a native-path structured proof emitter.
- Native `WindowReady` and `FirstFrameReady` are verified from same-run typed KLog2/Contract VM evidence.
- Wayland/DBus are documented as adapters, not substrate core.
- Release acceptance matrix references this substrate when classifying B7 blockers.

---
doc_id: SPEC-TRACE-EVENT-SCHEMA-V1
type: spec
status: active
owner:
  - diagnostics
  - displayos
version: v1
source_of_truth: docs
applies_to:
  - docs/specs/**
  - docs/reference/traceability/**
  - crates/kagiroi_proof/**
  - libraryOS/diagnosticsos/src/**
  - libraryOS/displayos/src/**
  - libraryOS/orchestratoros/src/**
  - xtask/src/cmd/klog2.rs
related_tests:
  - crates/kagiroi_proof/src/presentable_surface.rs
  - libraryOS/diagnosticsos/src/trace_event.rs
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/klog2.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Trace Event Schema v1
最終更新: 2026-05-05 (JST)

## 目的
- KLog2 structured event stream の stable vocabulary を定義する。
- Wayland ladder、DBus action block、app lifecycle の evidence を同じ schema family に置き、digest-bound artifact と typed verifier で検証できるようにする。
- This schema is an observability contract; it does not move policy into the kernel.

## Common Envelope
| Field | Type | Required | Meaning |
|---|---|---|---|
| `schema` | string | yes | always `kagiroi.trace_event.v1` |
| `ts_ms` | integer | yes | monotonic timestamp in milliseconds when available |
| `subsystem` | string | yes | `wayland`, `dbus`, `app_lifecycle`, `runtime`, or `audit` |
| `event` | string | yes | event name within subsystem |
| `pid` | integer | no | process id when known |
| `fd` | integer | no | fd when known |
| `app_id` | string | no | app id when known |
| `trace_id` | string | no | causal trace id |
| `causal_parent` | string | no | immediate parent operation/event |
| `proof_source` | string | no | source class for proof-bearing events, for example `structured_trace_event`, `klog2`, or `action_trigger_guard` |
| `proof_status` | string | no | proof status: `observed`, `matched`, `stale`, `invalid`, `inferred`, or `not_required_by_contract` |
| `proof_authority` | string | no | authority that observed proof-bearing facts. Display-owned lifecycle facts require `display_observed` or `orchestrator_observed` for strict native gates. |

Unknown fields are allowed for forward compatibility, but required v1 fields must not be omitted from emitted JSONL events.

Only structured events with `proof_status=observed` or `proof_status=matched` are semantic proof. `stale`, `invalid`, and `inferred` are diagnostic evidence only. Raw serial/text is outside this schema and cannot be an input to an acceptance verifier.

## Wayland Ladder Transition
```json
{
  "schema": "kagiroi.trace_event.v1",
  "ts_ms": 123456,
  "subsystem": "wayland",
  "event": "ladder_transition",
  "pid": 4102,
  "fd": 7,
  "proof_source": "structured_trace_event",
  "proof_status": "observed",
  "from": "L4_WL_COMPOSITOR_BOUND",
  "to": "L5_WL_SURFACE_CREATED",
  "level": 5,
  "object_id": 11,
  "causal_parent": "wl_compositor.create_surface"
}
```

Required for `event=ladder_transition`:
- `from`
- `to`
- `level` (raw Wayland ladder level, `L0` through `L15` as numeric `0` through `15`)
- `proof_status=observed` or `proof_status=matched` when the transition is used as semantic proof

## DBus Action Block
```json
{
  "schema": "kagiroi.trace_event.v1",
  "ts_ms": 123456,
  "subsystem": "dbus",
  "event": "action_trigger_blocked",
  "pid": 4102,
  "proof_source": "action_trigger_guard",
  "proof_status": "invalid",
  "reason": "semantic_proof_missing_surface_no_xdg",
  "surface_no_xdg": true,
  "action": "new-window",
  "actions_src": "fallback_seeded",
  "actions_from_reply": false
}
```

Required for `event=action_trigger_blocked`:
- `reason`
- `surface_no_xdg`
- `actions_src`
- `actions_from_reply`
- `proof_status` must not be `observed` or `matched` for stale/fallback proof candidates. A stale `Actions.List` remains `stale` or `invalid`.

## App Lifecycle Transition
```json
{
  "schema": "kagiroi.trace_event.v1",
  "ts_ms": 123456,
  "subsystem": "app_lifecycle",
  "event": "state_transition",
  "app_id": "org.gtk.Demo4",
  "pid": 4102,
  "proof_source": "structured_trace_event",
  "proof_status": "observed",
  "from": "RuntimeObserved",
  "to": "SurfaceReady"
}
```

Required for `event=state_transition`:
- `from`
- `to`
- `app_id` when available

## Event Substrate Progress
```json
{
  "schema": "kagiroi.trace_event.v1",
  "ts_ms": 123500,
  "subsystem": "runtime",
  "event": "event_substrate_progress",
  "proof_source": "structured_trace_event",
  "proof_status": "observed",
  "evidence_class": "socket_progress",
  "bytes": 8,
  "fds": 1
}
```

Event substrate progress is append-only diagnostic evidence for native readiness, counter, timer, futex, socket, or SCM_RIGHTS substrate behavior. It is not B7 or `WindowReady` proof. It must not be promoted to Wayland lifecycle proof unless a separate application-substrate event observes the required Wayland facts such as `xdg_wm_base` bind, `get_xdg_surface`, toplevel creation, and window-ready state.

Event-substrate observations remain substrate-only even when carried by a valid KLog2 record. They do not advance Wayland ladder proof and do not satisfy B7 or `WindowReady`; a service-specific typed contract must verify any stronger transition.

## Native Application Authority Event
DisplayOS and OrchestratorOS may emit schema-valid typed KLog2 records
with `app_id`, `event`, `proof_source`, and `proof_status`. The semantic chain is:

```text
capabilities_resolved
  -> process_created
  -> event_loop_alive
  -> surface_ready(surface_id)
  -> role_assigned(surface_id)
  -> configure(surface_id, serial)
  -> ack_configure(surface_id, serial)
  -> commit_after_ack(surface_id, serial)
  -> window_ready(surface_id, serial)
  -> first_frame_ready(surface_id)
```

Only a digest-bound structured artifact whose run, boot/episode, session, surface,
serial, commit, and frame identities correlate may satisfy strict lifecycle gates.
`EventLoopAlive` alone, `SurfaceReady` alone, mismatched identity, or out-of-order
role/configure evidence must fail.

Strict native `surface_ready`, `role_assigned`, `configure`, `ack_configure`,
`commit_after_ack`, `window_ready`, and `first_frame_ready` events are authority
events. They must carry `proof_authority=display_observed` or
`proof_authority=orchestrator_observed`. App-emitted `self_reported_*` events are
diagnostic only and have no acceptance gate.

## Audit Summary Event
```json
{
  "schema": "kagiroi.trace_event.v1",
  "ts_ms": 123999,
  "subsystem": "audit",
  "event": "b7_blocker_classified",
  "app_id": "org.gtk.Demo4",
  "primary_blocker": "B7_XDG_WM_BASE_ADVERTISED_NOT_BOUND",
  "max_ladder_level": 6,
  "result": "fail"
}
```

## Canonical Structured Verification

Primary presentable-surface closure consumes KLog2 / structured episode artifacts directly:

```bash
out/broker/bin/kagiroi-broker --scope presentable-surface-audit -- cargo run --package xtask -- logs audit \
  --input <episode-or-klog> \
  --gate wayland.presentable_surface.v1 \
  --json \
  --strict \
  --out out/review/presentable-surface-audit-current.json
```

There is no raw JSONL/text/serial compatibility replay command.

## Typed Contract Integration
`crates/kagiroi_proof` is the semantic proof layer for strict lifecycle gates such
as `wayland.presentable_surface.v1`. It consumes the immutable bytes of a
digest-bound KLog2/ArtifactStream capture, verifies stream completeness and
run/boot/episode identity, and then evaluates causal object-correlated gates.
Raw text, serial logs, generated gate JSON, and app self-report are not acceptance
inputs. The retired text `ProofGraph` API and `NATIVE_*_STRICT` aliases are deleted.

Event substrate, DBus activation, stale `Actions.List`,
fallback action, scanout-only, and inferred/l14-only evidence stay
non-substitutable for `PresentableSurfaceReady`.

For display-owned native stages, only `display_observed` or
`orchestrator_observed` typed authority events can satisfy strict edges.
Diagnostics and runtime observations may explain a blocker but cannot substitute
for DisplayOS/OrchestratorOS authority or ArtifactStream completeness.

## Versioning
- `kagiroi.trace_event.v1` is append-only.
- Breaking field removal or semantic change requires `kagiroi.trace_event.v2`.
- Serial markers are not part of this schema and cannot be promoted through a compatibility replay path.

## Done
- Wayland ladder, DBus block, and app lifecycle events are covered.
- diagnosticsos provides a no_std-compatible v1 encoder for structured event objects.
- `logs audit --gate wayland.presentable_surface.v1 --json --strict` is the primary presentable-surface audit path over KLog2 / structured artifacts.
- Missing schema version is a doc/release blocker for v0.8.3.

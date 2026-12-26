---
doc_id: SPEC-WAYLAND-MINIMAL-LADDER-V1
type: spec
status: active
owner:
  - displayos
  - diagnostics
version: v1
source_of_truth: docs
applies_to:
  - docs/specs/**
  - docs/reference/traceability/**
  - abi/src/klog2.rs
  - crates/kagiroi_proof/src/presentable_surface.rs
  - libraryOS/displayos/src/**
  - xtask/src/cmd/klog2.rs
  - xtask/src/cmd/logs.rs
related_tests:
  - crates/kagiroi_proof/src/presentable_surface.rs
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/klog2.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Wayland Minimal Ladder v1
最終更新: 2026-04-26 (JST)

## 目的
- GTK Demo4 の高密度な failure を、Wayland protocol progress の最小 ladder として分解する。
- この仕様は KLog2 `WaylandLadder` progression と `wayland.presentable_surface.v1` Contract VM の語彙を定義する。raw serial/text marker は verifier input ではない。
- L0-L15 は diagnostic progression metrics であり、standalone B7 proof ではない。

## 境界
- Kernel は Wayland protocol、DBus activation、GTK policy を解釈しない。
- Wayland ladder は DisplayOS と diagnostics/xtask の libOS-side evidence contract である。
- fallback `ActionTrigger` の緩和や stale `Actions.List` reply の proof 昇格は禁止する。

## Ladder Levels
| Level | Name | Required evidence |
|---:|---|---|
| L0 | `ClientConnected` | Wayland client connection accepted |
| L1 | `DisplayAlive` | `wl_display` object is alive for the client |
| L2 | `RegistrySeen` | `wl_display.get_registry` observed |
| L3 | `WlCompositorAdvertised` | `wl_compositor` global advertised |
| L4 | `WlCompositorBound` | `wl_registry.bind(wl_compositor)` observed |
| L5 | `SurfaceReady` | `wl_compositor.create_surface` accepted and native surface state exists |
| L6 | `XdgWmBaseAdvertised` | `xdg_wm_base` global advertised |
| L7 | `XdgWmBaseBound` | `wl_registry.bind(xdg_wm_base)` observed |
| L8 | `XdgPingPong` | xdg `ping` sent and client `pong` observed, or equivalent protocol proof |
| L9 | `XdgSurfaceCreated` | `xdg_wm_base.get_xdg_surface` observed and xdg surface state created |
| L10 | `XdgToplevelCreated` | `xdg_surface.get_toplevel` observed and toplevel state created |
| L11 | `ConfigureSent` | compositor sent xdg configure |
| L12 | `ConfigureAcked` | client `ack_configure` for the current configure serial observed |
| L13 | `PresentableCommitAfterAck` | presentable `wl_surface.commit` after the accepted configure ack |
| L14 | `WindowReadyCandidate` | diagnostic candidate for a presentable toplevel; not standalone B7 proof |
| L15 | `FirstFrameReady` | scanout / first-frame observation; not standalone B7 proof |

## DisplaySession Adapter Mapping
The Wayland runtime maps protocol events into the native DisplayOS `DisplaySession` substrate without making Wayland a core display/session dependency:

| Wayland evidence | DisplaySession transition | Explicitly not implied |
|---|---|---|
| `wl_compositor.create_surface` | `SurfaceReady` by creating a substrate `Surface` | xdg role, toplevel, configure, window readiness |
| `xdg_surface.get_toplevel` | `WindowRole::Toplevel` assignment | configure ack, mapped/presentable commit |
| compositor xdg configure | native configure serial recorded | client acceptance or readiness |
| client `ack_configure` for the current serial | `ConfigureAcked` | presentable window candidate |
| `wl_surface.commit` with presentable content after the ack | diagnostic `WindowReadyCandidate` | terminal B7 proof or first-frame proof |
| client exit before `WindowReadyCandidate` | exit classification at last native readiness state | B7 acceptance |

This mapping is adapter-ready state transition logic only. Kernel code does not interpret Wayland, DBus, GTK, or desktop readiness policy.

`SurfaceReady` is not `PresentableSurfaceReady`. Surface proof only establishes L5. Presentability requires a structured lifecycle proof chain that starts at the `wl_compositor.create_surface` origin and then matches `xdg_surface`, `toplevel`, configure, matching ack, presentable post-ack commit, and the typed KLog2 `PresentableSurfaceReady` event for the exact same object identity. L14 candidates, L15 scanout observations, event substrate progress, and inferred state are diagnostics, not terminal presentable-surface proof.

## B7 Terminal Proof Contract
L0-L15 are ordered diagnostic progression metrics. They identify the first missing Wayland lifecycle stage and keep blocker names concrete, but they do not by themselves satisfy B7.

`wayland.presentable_surface.v1` requires the full structured lifecycle proof chain:

1. `wl_compositor.create_surface` origin for the target client.
2. `xdg_wm_base.get_xdg_surface` for that exact `wl_surface`.
3. `xdg_surface.get_toplevel` for that exact `xdg_surface`.
4. compositor configure for that exact toplevel.
5. matching client `ack_configure` with `acked_serial == configured_serial`.
6. presentable `wl_surface.commit` after the matching ack on the same surface.
7. terminal KLog2 `PresentableSurfaceReady` for the exact same object identity.

The terminal must be a KLog2 v2 proof-class event with payload version 1 and exact `KlogWaylandPresentableSurfaceReady` size. Both actor and producer must be `DisplayOS`; `proof_authority` must be `DisplayObserved`; `role` and `lifecycle_level` must be non-zero; `reserved` must be zero. Its `session_id`, `client_id`, `surface_id`, `xdg_surface_id`, `xdg_toplevel_id`, and `configure_serial` must correlate with the preceding typed edges. Diagnostic ladder, scanout, event-substrate, `WindowReady`, raw serial, and text evidence are insufficient even when they reach L14 or L15.

The canonical verifier is:

```bash
out/broker/bin/kagiroi-broker --scope presentable-surface-audit -- cargo run --package xtask -- logs audit \
  --input <episode-or-klog> \
  --gate wayland.presentable_surface.v1 \
  --json \
  --strict \
  --out out/review/presentable-surface-audit-current.json
```

Object id reuse poisons the corresponding proof chain. If the structured audit observes reused `wl_surface_id`, `surface_id`, `xdg_surface_id`, or `xdg_toplevel_id` in a way that breaks single-origin lifecycle identity, that chain is permanently ineligible for terminal acceptance in the current run. A later terminal event with matching numbers cannot repair it; the run must produce a fresh unpoisoned lifecycle chain instead.

## Required KLog2 Vocabulary

| Ladder level | Canonical KLog2 event(s) |
| --- | --- |
| L0-L1 | `WaylandClientAttached`, `DisplaySessionCreated`, `WaylandRuntimeObserved` |
| L2 | `WaylandRegistrySeen` |
| L3-L4 | `WlCompositorAdvertised`, `WlCompositorBound` |
| L5 | `WlSurfaceCreated`, `SurfaceCreated` |
| L6-L7 | `XdgWmBaseAdvertised`, `XdgBound` |
| L8 | typed `WaylandLadder` diagnostic event |
| L9 | `GetXdgSurface`, `XdgSurfaceCreated` |
| L10 | `GetToplevel`, `XdgToplevelCreated`, `WindowRoleAssigned` |
| L11 | `ConfigureSent` |
| L12 | `AckConfigureSeen` / `ServerDecodedAckConfigure` |
| L13 | `CommitAfterAckSeen` |
| L14 | typed `WaylandLadder` diagnostic event only |
| L15 | `FirstFrameReady` diagnostic event only |

The table in `Ladder Levels` above is the authoritative one. Primary verification uses `logs audit --gate wayland.presentable_surface.v1` over KLog2 / structured episode artifacts.

Ladder records remain diagnostic progression evidence. Semantic edges must be proof-class KLog2 events with schema-valid typed payloads and object correlation. Raw serial/text is excluded from verifier input and cannot mutate semantic proof counts.

## Classifier Rules
The Contract VM may return `verdict=pass` only when a typed `PresentableSurfaceReady` matches the same KLog2 lifecycle chain from create-surface origin through presentable post-ack commit and the chain has not been poisoned by object-id reuse, trace loss, parse failure, schema mismatch, or payload mismatch. Otherwise, it returns the first concrete missing edge or fail-closed blocker.

Priority rules:
1. Ladder absence is classified from L0 upward through L15, but L14 and L15 are still diagnostics.
2. A stale or fallback-seeded `Actions.List` entry is never semantic proof.
3. `ActionTrigger` fallback guards must remain fail-closed until structured proof shows the required surface/xdg/toplevel progress.
4. `get_xdg_surface` request-like tokens are request progress only. They become semantic L9 proof only with accepted xdg binding evidence, existing surface evidence, and accepted/observed/matched structured xdg-surface state transition evidence.
5. Ladder/scanout/event-substrate evidence cannot clear presentable-surface without the typed terminal and matching KLog2 chain.
6. Raw text parsing, compatibility aliases, and reused object ids cannot clear presentable-surface.

## Audit JSON Contract
Strict audit output must include the typed gate report fields:

```json
{
  "schema": "kagiroi.klog2.gate_audit.v1",
  "gate": "wayland.presentable_surface.v1",
  "verdict": "fail",
  "primary_blocker": "KLOG2_MISSING_EDGE_PresentableSurfaceReady",
  "blockers": ["KLOG2_MISSING_EDGE_PresentableSurfaceReady"],
  "trace_loss_count": 0,
  "event_count": 12,
  "observed_edges": ["SurfaceCreated", "ConfigureSent", "AckConfigureSeen", "CommitAfterAckSeen"],
  "missing_edges": ["PresentableSurfaceReady"],
  "parse_errors": [],
  "input_files": ["events.displayos.klog"]
}
```

## Done
- L0-L15 are documented with required evidence and blocker reason.
- The Diagnostic Audit Metrics section maps each level to its diagnostic audit metric.
- `logs audit --gate wayland.presentable_surface.v1 --json --strict` reports a concrete typed `primary_blocker`.
- GTK Demo4 final ACCEPT remains unclaimed unless same-run KLog2 evidence proves the exact typed `PresentableSurfaceReady` terminal with a matching unpoisoned object chain and no proof-critical loss.

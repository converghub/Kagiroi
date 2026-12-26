---
doc_id: REF-RELEASE-0-8-2-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
  - diagnostics
version: 0.8.2
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - docs/specs/wayland_minimal_ladder.md
  - docs/specs/trace_event_schema_v1.md
  - docs/specs/kagiroi_app_lifecycle.md
  - docs/specs/kagiroi_capability_manifest_v1.md
  - docs/architecture/target/application_substrate_v1.md
  - docs/ops/runbooks/ops.md
  - libraryOS/displayos/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Roadmap 0.8.2 Acceptance Matrix
最終更新: 2026-04-26 (JST)

This matrix tracks v0.8.2 requirements without claiming final B7/GTK Demo4 acceptance.

| ID | Requirement | Owner | Required evidence | Fail-closed condition | Current status |
|---|---|---|---|---|---|
| A1 | surface-no-xdg ActionTrigger guard retained | `displayos`, `diagnostics` | DisplayOS focused tests, xtask audit tests | fallback action can enqueue without reply-backed proof | pending implementation slice; docs record invariant |
| A2 | Wayland ladder L0-L15 documented | `displayos`, `docs` | `docs/specs/wayland_minimal_ladder.md`, `docs/specs/wayland_minimal_ladder.md` | B7 remains generic only | done for docs slice |
| A3 | B7 blocker taxonomy implemented | `xtask`, `diagnostics` | `xtask logs wayland-audit --json --strict` fixture outputs | no concrete `primary_blocker` | implemented: `logs wayland-audit` / `logs audit` reports carry `primary_blocker` (`xtask/src/cmd/klog2.rs`); `B7_*` codes are compatibility-only and strict acceptance uses WPSC; no live acceptance claimed |
| A4 | DisplayOS emits ladder evidence | `displayos` | `[WAYLAND][LADDER]` logs and audit metrics | audit cannot determine max ladder level | pending implementation slice |
| A5 | minimal Wayland probe exists | `apps`, `xtask` | probe app build and evidence JSON | GTK remains only test path | implemented: `apps/wayland_probe_xdg_toplevel`; no live acceptance claimed |
| A6 | application substrate v1 documented | `architecture`, `orchestrator`, `displayos` | `docs/architecture/target/application_substrate_v1.md`, lifecycle and manifest docs | Wayland/DBus readiness remains app readiness definition | done for docs slice |
| A7 | structured trace schema defined | `diagnostics`, `displayos` | `docs/specs/trace_event_schema_v1.md` | no schema version in audit JSON | done for docs slice |
| A8 | B7 final not claimed | `docs`, `architecture` | release doc wording and matrix wording | release claims GTK/B7 final ACCEPT without live proof | done for docs slice |
| A9 | governance passes | `docs`, `xtask` | `docgen doc-index`, `check doc-lint`, `check boundary-policy` | doc/index drift or boundary-policy failure | pending current workspace gate pass |

## Concrete Blocker Contract
For v0.8.2, strict audit failure must choose a blocker from the ladder/substrate vocabulary whenever supporting evidence exists.

Examples:
- `B7_XDG_WM_BASE_ADVERTISED_NOT_BOUND`
- `B7_XDG_BOUND_NO_GET_XDG_SURFACE`
- `B7_XDG_SURFACE_NO_TOPLEVEL`
- `B7_TOPLEVEL_CREATED_NO_CONFIGURE`
- `B7_ACTION_SEMANTIC_PROOF_MISSING_SURFACE_NO_XDG`
- `B7_CLIENT_EXITED_BEFORE_XDG`
- `APP_EVENT_LOOP_STALLED`
- `APP_SERVICE_NOT_READY`

## Forbidden Acceptance Claims
- Do not write that GTK Demo4 is stable unless live same-run evidence proves it.
- Do not write that B7 is fixed when audit only reports a lower-level concrete blocker.
- Do not treat stale `Actions.List` reply as action semantic proof.
- Do not treat DBus activation success as xdg toplevel readiness.

## Required Governance Commands
```bash
cargo run --package xtask -- docgen doc-index
cargo run --package xtask -- check doc-lint
cargo run --package xtask -- check boundary-policy
```

## Notes
- The docs slice satisfies WS1, WS2, WS6, and WS8 documentation/governance foundations.
- WS3/WS4/WS5 implementation evidence is intentionally marked pending here until those slices provide code, fixtures, probe app, and live/fixture outputs.

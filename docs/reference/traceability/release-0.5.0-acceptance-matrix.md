---
doc_id: REF-RELEASE-0-5-0-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
  - orchestrator
version: 0.5.0
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - docs/architecture/as-is/orchestrator.md
  - docs/reference/samples/topology.sample.toml
  - libraryOS/displayos/src/orchestrator/**
  - libraryOS/displayos/src/runtime/orch_executor.rs
  - libraryOS/orchestratoros/src/**
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
related_tests:
  - libraryOS/orchestratoros/src/lib.rs
  - libraryOS/orchestratoros/src/service_registry.rs
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
supersedes: []
validated_at:
  commit: generated
  ci_job: xtask-doc-index
replaced_by: null
generated_from: null
---

# Roadmap 0.5.0 Acceptance Matrix

この文書は `0.5.0 PID1 Sovereignty` の required item と current evidence を同じ表で追跡する reference です。未完了項目を success 扱いしないため、item は fail-closed 基準で固定します。

| Acceptance item | Requirement | Evidence | Status | Carry-over |
|---|---|---|---|---|
| `service registry authority` | service registry の write path、spawned pid / namespace / heartbeat / endpoint cap / BootInfoLite distribution の authoritative writer は OrchestratorOS のみであり、DisplayOS は fact publish/client request だけを行う | `libraryOS/orchestratoros/src/lib.rs`, `libraryOS/orchestratoros/src/service_registry.rs`, `docs/architecture/as-is/orchestrator.md`, `docs/specs/spawn_kex.md`, `docs/specs/abi.md` | required | BootInfoLite 配布 trace と service registry evidence の same-run bundle 化 |
| `topology and admin mutation single owner` | topology reload / update / simulate / gate override / admin mutation は OrchestratorOS admin surface だけが発行し、DisplayOS shell/runtime loop から mainline で mutate しない | `libraryOS/displayos/src/orchestrator/mod/runtime_tick_tail.rs`, `libraryOS/orchestratoros/src/lib.rs`, `docs/reference/samples/topology.sample.toml` | required | approval / canary / promote / rollback automation は `0.14.0` 以降 |
| `recovery degrade relock replay authority` | relock / replay / restart / degrade / recovery policy の single writer は OrchestratorOS であり、DisplayOS から cross-service recovery mutation を直接発火しない | `libraryOS/displayos/src/orchestrator/mod/grant_policy.rs`, `libraryOS/displayos/src/orchestrator/mod/recovery_gate.rs`, `libraryOS/displayos/src/runtime/orch_executor.rs`, `xtask/src/cmd/verify.rs` | required | causal explain / replay verify の substrate closure は `0.6.0` へ carry-over |
| `DisplayOS clientization` | DisplayOS は client/snapshot/HUD/data plane に縮退し、in-process `OrchestratorSystem`、shadow orchestrator、spawn-ack side effect、hidden reload/recovery/admin path を mainline に残さない | `libraryOS/displayos/src/boot/init.rs`, `libraryOS/displayos/src/orchestrator/mod/prelude_state.rs`, `libraryOS/displayos/src/orchestrator/spawn.rs`, `xtask/src/cmd/boundary_policy.rs` | required | Wayland data plane と session contract の first-class 化は `0.8.0` へ carry-over |
| `per-service readiness evidence` | `display.interactive`, `storage.mount_complete`, `wayland.control_ready`, `wayland.window_ready`, `diagnostics.ready`, `network.ready` を same-run typed artifact で追跡でき、release contract / topology / Contract VM が一致する。退役済み serial/text `xtask verify` / `app verify` route は acceptance に使わない | `docs/reference/samples/topology.sample.toml`, `docs/architecture/as-is/orchestrator.md`, `xtask/src/cmd/display_contract.rs`, `xtask/src/cmd/logs.rs` | required | dedicated state enum と Wayland RCA / audit contract は `0.8.0` へ carry-over |
| `release contract and guard coverage` | `0.5.0` release doc / acceptance matrix / boundary-policy / verify が authority cutover 未達を fail-closed に止め、`0.4.0 strict posture` を前提に `0.5.0 leap` を一意に示す | `docs/plans/releases/0.5.0-pid1-sovereignty.md`, `docs/reference/traceability/release-0.5.0-acceptance-matrix.md`, `xtask/src/cmd/boundary_policy.rs`, `xtask/src/cmd/verify.rs` | required | support envelope freeze は `0.10.0` へ carry-over |

## Notes

- `orchestratoros::client` が in-process wrapper に留まり、DisplayOS が local `OrchestratorSystem` を持つ構成は `0.5.0` 完了条件を満たさない。
- `set_orchestrator_enabled(false)` で DisplayOS shadow owner を単に眠らせているだけの構成も `0.5.0` 完了とはみなさない。
- `0.5.0` は authority cutover release であり、`0.6.0` の runtime/IPC substrate closure と `0.8.0` の Wayland contract を暗黙吸収しない。

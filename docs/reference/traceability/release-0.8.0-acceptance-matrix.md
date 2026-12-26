---
doc_id: REF-RELEASE-0-8-0-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
  - orchestrator
version: 0.8.0
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - docs/architecture/as-is/orchestrator.md
  - docs/reference/samples/topology.sample.toml
  - docs/ops/runbooks/ops.md
  - libraryOS/orchestratoros/src/**
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/logs.rs
  - xtask/src/cmd/regen.rs
  - xtask/src/cmd/verify.rs
  - xtask/src/cmd/boundary_policy.rs
related_tests:
  - libraryOS/orchestratoros/src/topology.rs
  - libraryOS/orchestratoros/src/client.rs
  - xtask/src/cmd/verify.rs
supersedes: []
validated_at:
  commit: review-bundle-provenance
  ci_job: local-xtask-gates-pre-review
replaced_by: null
generated_from: null
---

# Roadmap 0.8.0 Acceptance Matrix

この文書は `0.8.0 Wayland Session Contract` の required item、owner、fail-closed 条件、current evidence を同じ表で追跡する reference です。Wayland を UI 内部事情として曖昧に残さないため、item は milestone wording と WPSC audit gate を軸に固定します。

| Acceptance item | Owner | Requirement | Required artifact / command | Fail-closed condition | Current evidence | Carry-over |
|---|---|---|---|---|---|---|
| `first-class milestone vocabulary and compatibility mapping` | `orchestrator`, `architecture` | `display.interactive`, `wayland.control_ready`, `wayland.window_ready` は topology / gate / planner / simulation / loader が first-class label として受理し、current runtime 判定は legacy envelope 互換へ compatibility mapping する。owner cutover 未達を hidden behavior にしない | `libraryOS/orchestratoros/src/topology.rs`, `libraryOS/orchestratoros/src/gate.rs`, `libraryOS/orchestratoros/src/planner.rs`, `libraryOS/orchestratoros/src/simulation.rs`, `libraryOS/orchestratoros/src/topology_loader.rs`, `KAGIROI_KEX_DIR=gen/kex/aarch64-unknown-none/dev-fast cargo test -p orchestratoros milestone_state_compatibility_mapping_matches_legacy_envelopes --quiet` | legacy `identify` / `runtime` surrogate しか受理しない、gate/planner が raw ordinal 比較へ戻る、compatibility mapping を書かずに owner cutover 完了と主張する | `MilestoneState` 導入と targeted test pass で wording と compat mapping を固定済み | dedicated runtime owner cutover は `0.9.0` へ carry-over |
| `generated topology and verify contract` | `xtask`, `docs`, `orchestrator` | sample/generated topology と verify drift check は `display.interactive` / `wayland.window_ready` wording を source-of-truth とし、`network` を `wayland.window_ready` 後段へ固定する | `docs/reference/samples/topology.sample.toml`, `xtask/src/cmd/regen.rs`, `xtask/src/cmd/verify.rs`, `cargo run --package xtask -- regen`, `cargo test -p xtask generated_orch_topology_split_model --quiet` | generated topology が surrogate wording に戻る、verify drift check が dedicated label 欠落を見逃す、sample/generated/verify のいずれかで語彙 drift が出る | `regen` と targeted xtask test が pass し、generated topology drift check が dedicated label を要求する | same-run runtime evidence そのものは次 item で扱う |
| `same-run wayland evidence and WPSC release gate` | `xtask`, `diagnostics`, `docs` | release gate は `logs audit --gate wayland.presentable_surface.v1` と strict `display-contract` が同一 immutable KLog2/ArtifactStream を検証する。退役済み RemoteOps `wayland_client_query`、`app verify --scenario full`、legacy serial audit は acceptance に使わない | `xtask/src/cmd/display_contract.rs`, `xtask/src/cmd/logs.rs`, `scripts/kagiroi_build_broker.sh --scope wpsc-audit -- cargo run --package xtask -- logs audit --gate wayland.presentable_surface.v1 --input <episode-or-klog> --json --strict --out out/review/wpsc-audit-current.json`, `scripts/kagiroi_build_broker.sh --scope display-contract -- cargo run --package xtask -- display-contract --scenario interactive-desktop --artifact-dir <current-live-run> --klog-input <current-live-run>/klog2/artifact-stream-host-capture-episode/artifact-stream-input.klog --json-out <current-live-run>/klog2/display-contract-klog2.json --strict` | RemoteOps/status responseを success 扱いする、WPSC/KLog2 gate 非0や structured blocker を warning 扱いする、legacy serial/text を acceptance に混ぜる、same-run identity/ArtifactStream completeness を欠く | code / runbook / release contract を WPSC/KLog2 primary に同期済み。new live collection は RemoteOps security floor により blocked | richer desktop/session semantics と bundle automationは後続 release へ carry-over |
| `release contract and docs portal coverage` | `docs`, `architecture`, `xtask` | `0.8.0` release doc / acceptance matrix / docs portal / traceability matrix / boundary-policy が Wayland session contract、compat mapping、WPSC release gate、carry-over owner cutover を同じ語彙で示す | `docs/plans/releases/0.8.0-wayland-session-contract.md`, `docs/reference/traceability/release-0.8.0-acceptance-matrix.md`, `docs/README.md`, `docs/reference/traceability/traceability-matrix.md`, `docs/reference/traceability/interface-governance-matrix.md`, `cargo run --package xtask -- docgen doc-index`, `cargo run --package xtask -- check doc-lint`, `cargo run --package xtask -- check boundary-policy` | docs portal / matrix / boundary-policy の語彙 drift、owner/fail-closed/carry-over 不在、WPSC audit gate を release contract から落とす | local closeout で docs portal / matrix / boundary-policy を同時更新し、docgen/doc-lint/boundary-policy を gate に使用する | support envelope 全体の freeze は `0.10.0` へ carry-over |

## Notes

- `0.8.0` は milestone wording と release gate を first-class 化する release であり、Wayland runtime owner の全面 cutover 完了を意味しない。
- `display.interactive` が legacy `Identify` envelope、`wayland.control_ready` / `wayland.window_ready` が legacy `Runtime` envelope へ compatibility mapping されることは residual debt ではあるが、release contract 内では hidden behavior ではなく明示 contract として扱う。
- RemoteOps `wayland_client_query` は caller 0 で required observation ではない。`logs audit --gate wayland.presentable_surface.v1` と WPSC runtime stop artifact だけを release lane の fail-closed evidence gate とする。legacy serial diagnostic は release acceptance に使わない。

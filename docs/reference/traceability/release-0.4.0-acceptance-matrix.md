---
doc_id: REF-RELEASE-0-4-0-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
  - diagnostics
version: 0.4.0
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - libraryOS/common/src/**
  - libraryOS/orchestratoros/src/spawn_server/**
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/remote_ops.rs
  - tools/mcp_bridge/src/**
  - xtask/src/cmd/boundary_policy.rs
related_tests:
  - libraryOS/common/src/spawn_request.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v2.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v3.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - crates/remoteops_auth_protocol/src/tests.rs
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/remote_ops.rs
  - tools/mcp_bridge/src/lib.rs
supersedes: []
validated_at:
  commit: generated
  ci_job: xtask-doc-index
replaced_by: null
generated_from: cargo run --package xtask -- docgen doc-index
---

# Roadmap 0.4.0 Acceptance Matrix

この文書は `cargo run --package xtask -- docgen doc-index` で更新される generated reference です。`0.4.0 Strict Sandbox Mainline` の required item と current evidence を同じ表で追跡します。

| Acceptance item | Requirement | Evidence | Status | Carry-over |
|---|---|---|---|---|
| `explicit namespace mainline` | User strict lane の spawn / import は root / unbound namespace を accept せず、明示 namespace が無い場合は fail-closed で止める。RemoteOps import は authenticated transport の production origin が無いため実行面を持たない | `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v2.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v3.rs`, `docs/ops/runbooks/ops.md` | required | service/bootstrap の内製 lane だけが明示的 relaxed posture を保持 |
| `integrity required mainline` | User direct lane の KEX / ELF / PE / OCI import は `ALLOW_UNSIGNED` を mainline で accept せず、少なくとも hash-required を満たす | `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/spawn_plan_kex_import.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v2.rs`, `docs/architecture/as-is/orchestrator.md` | required | signed policy issuance と署名付き artifact 配布 tooling は後続 release へ carry-over |
| `RemoteOps zero-effect security floor` | authenticated channel の production origin が無い間、DiagnosticsOS / xtask / app / MCP の全入口は同一 canonical report で network write と mutation の前に停止する。旧 UDP / accept-all QUIC / hidden dispatch / receipt fixture は acceptance surface に残さない | `crates/remoteops_auth_protocol/src/lib.rs`, `libraryOS/diagnosticsos/src/remote_ops.rs`, `xtask/src/cmd/remote_ops.rs`, `xtask/src/cmd/app.rs`, `tools/mcp_bridge/src/lib.rs`, `docs/architecture/as-is/remote_ops.md` | required | `remoteops.authenticated_channel.v2` の descendant-contained production origin と same-run terminal verification は未実装 |
| `sandbox profile manifest` | strict package lane は `SpawnRequestV3` の `runtime_profile + wayland + dbus + portal + ime + package_ref` を sandbox profile manifest として扱う。RemoteOps artifact label は transport が absent のため acceptance fact にしない | `abi/src/spawn.rs`, `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v3.rs`, `docs/plans/releases/0.4.0-strict-sandbox-mainline.md` | required | policy signing と external profile signing は後続 governance release へ carry-over |
| `retired RemoteOps receipt acceptance` | 旧 mutating response / audit receipt / host persistence artifact は current acceptance から除外し、canonical security-floor report は常に `acceptance_eligible=false` / `release_proof=false` を保持する | `crates/remoteops_auth_protocol/src/tests.rs`, `libraryOS/diagnosticsos/src/remote_ops.rs`, `xtask/src/cmd/remote_ops.rs`, `xtask/src/cmd/boundary_policy.rs`, `.github/workflows/xtask-ci.yml` | required | authenticated response receipt は replacement transport と同時に再定義する |

## Notes

- `ALLOW_UNSIGNED` と implicit root namespace は repo 全域から 0 hit にすることを `0.4.0` の意味にはしない。完了条件は **User strict lane の mainline reject** と **relaxed posture の dev/bootstrap 隔離**である。
- `sandbox profile manifest` は `SpawnRequestV3` の package/runtime UI policy bundleを指す。現行 RemoteOps は security floor だけで、profile projection や receipt を生成しない。
- canonical RemoteOps security-floor report は `attempted=false` / `network_write_attempted=false` / `mutation_allowed=false` / `acceptance_eligible=false` / `release_proof=false` を exact bytes で固定する。
- authenticated channel terminal receipt は `remoteops.authenticated_channel.v2` が descendant-contained OS-backed execution domain、exact channel/DiagnosticsOS identity、authority projection、same-run request/response MAC、terminal completeness を同時に実装するまで存在を主張しない。

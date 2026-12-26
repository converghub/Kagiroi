---
doc_id: REF-RELEASE-0-6-0-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
  - runtime
version: 0.6.0
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - docs/architecture/as-is/runtime.md
  - docs/architecture/as-is/network_ipc.md
  - docs/architecture/as-is/observability.md
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
related_tests:
  - libraryOS/kagiroi_rt/src/permit.rs
  - libraryOS/common/src/ipc/shm_ring.rs
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
supersedes: []
validated_at:
  commit: generated
  ci_job: xtask-doc-index
replaced_by: null
generated_from: null
---

# Roadmap 0.6.0 Acceptance Matrix

この文書は `0.6.0 Runtime / IPC Contract Closure` の required item と current evidence を同じ表で追跡する reference です。best-effort correlation や degraded transport を success 扱いしないため、item は fail-closed 基準で固定します。

| Acceptance item | Requirement | Evidence | Status | Carry-over |
|---|---|---|---|---|
| `task_permit and WaitSet major path coverage` | DisplayOS permit runner の主経路は `kagiroi_rt::{WaitSet, permit}` を owner とし、`Pending` は必ず Driver wait を経由する。`common::task_permit` は compat facade に縮退し、busy spin や direct wait は mainline に残さない | `libraryOS/kagiroi_rt/src/permit.rs`, `libraryOS/common/src/task_permit.rs`, `libraryOS/displayos/src/runtime/permit_driver.rs`, `docs/architecture/as-is/runtime.md` | required | Linux / Windows personality での broader WaitSet adoption は `0.7.0` / `0.15.0` へ carry-over |
| `proc IPC shm ring integrity` | shared ring は `magic/version/capacity` drift を read/write/load_doorbell 双方で fail-closed に reject し、doorbell capability を load できない lane では push 自体を拒否する。poll-only / best-effort retry へ自動降格しない。payload / tail / entry status の publish 後に required signal が失敗した場合も partial success にせず、producer 側で ring を poison して peer が正常経路で consume できないよう fail-closed に止める。`pipe` / `local socket` / `epoll_wait` の major wait path でも corruption を `IOError` として surface し、`TIMER0` fallback や silent skip に丸めない | `libraryOS/common/src/ipc/shm_ring.rs`, `libraryOS/common/src/ipc/epoll.rs`, `libraryOS/common/src/ipc/socket.rs`, `libraryOS/common/src/ipc/pipe.rs`, `libraryOS/linux_compat/src/api.rs`, `libraryOS/linux_compat/src/net/socket/mod.rs`, `docs/architecture/as-is/runtime.md`, `docs/architecture/as-is/network_ipc.md` | required | protocol v2 以上の ring feature 拡張は後続 release へ carry-over |
| `Status ABI plus extended response propagation` | runtime / IPC major path は `Status` / extended response を typed transport event に残す。Contract VM は lane ごとの `status`、必要な `errno` / `flags`、request/response identity、partial outcome / invalidation を fail-closed に検査し、text log の field match で代替しない | `libraryOS/kagiroi_rt/src/sys.rs`, `docs/specs/artifact_transport_v1.md`, `docs/architecture/as-is/runtime.md`, `docs/architecture/as-is/network_ipc.md` | required | richer timeline / replay explain surface は `0.13.0` へ carry-over |
| `cross-component trace correlation` | primary artifact は component 間の typed eventをsame-run identityとrequest tokenで結び、dedicated ArtifactStream の sequence / digest / ACK / completeness / invalidationを検証する。旧 `xtask verify --json-out` のserial-derived summaryやRemoteOps responseは`role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`であり、相関成功でもこのitemを満たさない | `docs/specs/artifact_transport_v1.md`, `crates/kagiroi_proof/src/**`, `xtask/src/cmd/verify.rs`, `libraryOS/common/src/xchan2.rs`, `docs/architecture/as-is/observability.md` | required | same-run bundle 収集の更なる自動化は `0.13.0` へ carry-over |
| `release contract and guard coverage` | `0.6.0` release doc / acceptance matrix / docs portal / boundary-policy / doc-lint が structured artifact と diagnostic fallback の境界を一致させ、runtime / IPC closure 未達を fail-closed に止める | `docs/plans/releases/0.6.0-runtime-ipc-contract-closure.md`, `docs/reference/traceability/release-0.6.0-acceptance-matrix.md`, `docs/README.md`, `xtask/src/cmd/boundary_policy.rs`, `scripts/kagiroi_build_broker.sh --scope doc-index -- cargo run --package xtask -- docgen doc-index`, `scripts/kagiroi_build_broker.sh --scope doc-lint -- cargo run --package xtask -- check doc-lint` | required | support envelope freeze は `0.10.0` へ carry-over |

## Notes

- required artifact は same-run typed event / receipt、Contract VM verdict、ArtifactStream の descriptor / sequence / digest / host ACK / guest cursor / loss-invalidation / completeness report である。
- `serial.log`, `<stem>.json`, `<stem>.observability-trace.json`, `<stem>.causal-chain.json`, `<stem>.spawn-trace.json` は diagnostic-only であり、required acceptance artifact ではない。
- remote_ops response contract は `req_id` / `trace_id` / lane / status を structured event で束縛する。`[OPS]` text は補助診断で、単独でも相関済み summary と組み合わせても acceptance evidence にならない。
- `0.6.0` は runtime / IPC substrate closure release であり、`0.5.0` authority cutover や `0.8.0` Wayland session contract を暗黙吸収しない。
- `common` 縮退は公開互換 facade を残してよいが、runtime owner の実体を `common` に戻す変更は acceptance item `task_permit and WaitSet major path coverage` に反する。

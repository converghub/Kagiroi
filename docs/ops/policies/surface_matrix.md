---
doc_id: OPS-POLICY-SURFACE-MATRIX
type: policy
status: active
owner:
  - orchestrator
  - diagnostics
version: 2026-07-25
source_of_truth: docs
applies_to:
  - tools/mcp_bridge/src/**
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/src/cmd/remote_ops.rs
related_tests:
  - tools/mcp_bridge/src/lib.rs
  - tools/mcp_bridge/tests/probe_security_floor.rs
  - xtask/tests/remoteops_security_floor_cli.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes:
  - docs/design/surface_matrix.md
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: tools/mcp_bridge/src/lib.rs
---
# Surface Matrix
最終更新: 2026-07-25 (JST)

## Canonical ownership

`tools/mcp_bridge/src/lib.rs` の `TOOL_REGISTRATIONS` が MCP の advertised / callable surface を同時に所有する。各行は name、input schema、handler を一組で保持し、`tools/list` と `tools/call` が別々の allowlist を持つことを禁止する。

未知 tool、retired tool、schema 不一致は fail-closed error とする。MCP 応答、tool 自己申告、host-only artifact は system truth または release proof ではない。

## RemoteOps security floor

authenticated transport の production origin は未実装である。DiagnosticsOS、`xtask remote-ops`、app / Autogenesis の RemoteOps 入口、および `mcp-kagiroi-bridge --probe-remote-ops` は、入力を transport request へ変換せず、次の exact canonical bytes と失敗終了だけを返す。Wayland/presentable-surface + XChan2 ArtifactStream は RemoteOps surface から分離し、この floor を live collection の blocker にしない。

```json
{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}
```

`--probe-remote-ops` は追加引数を受けない。旧 host / port / timeout / verb / token、UDP JSON-RPC、raw token env/file consumer、reply IP override、cap session、RemoteOps receipt、Obs query は caller-zero であり、互換 shim や暗黙 fallback を持たない。

## Current MCP tools

| group | advertised and callable tools | effect boundary |
| --- | --- | --- |
| Improve | `kagiroi.improve.job.create`, `kagiroi.improve.job.get`, `kagiroi.improve.job.list`, `kagiroi.improve.job.advance`, `kagiroi.improve.policy.preview` | job store / report artifacts only; no guest authority |
| Eval / Gate | `kagiroi.eval.report.get`, `kagiroi.gate.check`, `kagiroi.gate.report.get`, `kagiroi.gate.explain` | local evaluation and gate artifacts; output is not self-proving |
| Approval | `kagiroi.approval.record`, `kagiroi.approval.verify` | explicit approval record only; preference and trust are not authorization |
| Release | `kagiroi.release.canary`, `kagiroi.release.canary.assess`, `kagiroi.release.canary.complete`, `kagiroi.release.status`, `kagiroi.release.promote`, `kagiroi.release.rollback` | governed local release records; strict release inputs remain independently required |
| Decision / Search | `kagiroi.decision.score`, `kagiroi.decision.memory.search`, `kagiroi.search.candidates` | advisory/read-only result; no mutation permission |
| Audit | `kagiroi.audit.kpi.dashboard`, `kagiroi.audit.horizon.report`, `kagiroi.audit.boundary.redteam`, `kagiroi.audit.go_no_go` | local audit/report generation; no acceptance promotion |
| Evidence | `kagiroi.evidence_snapshot` | diagnostic local collection; serial/screenshot output is never acceptance proof |
| Intent / Capability / Skill | `kagiroi.intent.compile`, `kagiroi.capability.diff`, `kagiroi.skill.validate` | plan/validation only; no generated-tool authority |
| ExecPlan | `kagiroi.execplan.append`, `kagiroi.execplan.audit` | `.agents/**` scoped governance record; append requires explicit approval fields |

Tool count is exactly 31. Tests must assert registration name uniqueness, schema count parity, advertised/callable parity, and retired-name rejection.

## Retired surfaces

The following names are absent from `TOOL_REGISTRATIONS` and must remain uncallable:

- `kagiroi.remote_ops`
- `kagiroi.obs.catalog`
- `kagiroi.obs.snapshot.full`
- `kagiroi.obs.delta.since`
- `kagiroi.obs.timeline.open`
- `kagiroi.obs.timeline.pull`
- `kagiroi.obs.timeline.close`
- `kagiroi.obs.causal.explain`
- `kagiroi.obs.replay.verify`
- `kagiroi.skill.plan`

The retired filesystem paths are guarded by `xtask check boundary-policy`; their reappearance is a failure:

- `libraryOS/diagnosticsos/src/remote_ops/`
- `scripts/mcp_client.py`
- `scripts/udp_status.py`
- `tools/mcp/kagiroi_status_server.py`
- `tools/mcp_bridge/src/remote_ops_secret.rs`
- `xtask/src/cmd/quic_transport_matrix.rs`
- `xtask/src/cmd/remote_ops_quic.rs`
- `xtask/src/cmd/remoteops_governance.rs`
- `xtask/src/cmd/remoteops_legacy_demotion.rs`
- `xtask/src/net/reply_ip.rs`
- `xtask/src/util/remote_ops_secret.rs`

## Promotion boundary

Current RemoteOps state is `blocked` and `acceptance_eligible=false`. A future callable RemoteOps surface requires a new `remoteops.authenticated_channel.v2` production origin with `descendant-contained` OS-backed execution, exact channel and DiagnosticsOS generation binding, request and response authentication, replay rejection, bounded transport FSM, structured invalidation, explicit effect authorization, and independently verified terminal receipts. The protocol crate alone does not satisfy that transition. Caller-zero is currently proven only for the removed UDP / QUIC execution lanes and the retired xtask reply/secret utilities. The V1-named public mechanism and reporting surface remains migration debt: `remoteops_auth_protocol` public constants / framing / codec / HMAC / replay types and `RemoteOpsSecurityFloorReportV1`, DiagnosticsOS / xtask / app / MCP security-floor readers, MCP RemoteOps action / capability inference / catalog, `goal_audit` `replacement_contract` writers, and the `remote_ops` V1 contract comment. Do not claim public-surface caller-zero until V2 atomic cutover proves every symbol, parser, descriptor, capability, catalog, and report reader/writer caller-zero and deletes them.

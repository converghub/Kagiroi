---
doc_id: OPS-RUNBOOK-REMOTE-OPS
type: runbook
status: active
owner:
  - diagnostics
  - remoteops
version: 2026-07-25
source_of_truth: docs/goal.md
applies_to:
  - crates/remoteops_auth_protocol/src/**
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/src/cmd/remote_ops.rs
  - xtask/src/cmd/app.rs
  - tools/mcp_bridge/src/**
related_tests:
  - crates/remoteops_auth_protocol/src/tests.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/tests/remoteops_security_floor_cli.rs
supersedes: []
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
---

# RemoteOps security-floor runbook

## Trigger

- RemoteOps/Obs/app/MCP の RemoteOps 入口が network や mutation の前に fail-closed することを確認する。
- Wayland/presentable-surface の generic QEMU + XChan2 ArtifactStream 経路が RemoteOps から独立していることを確認する。
- 旧 UDP/QUIC/parser/receipt/hidden-tool surface の再導入を調べる。
- Codex OS-local messaging が未達である現在の blocker を確認する。

## Current truth

authenticated RemoteOps transport の production origin は存在しない。RemoteOps を要求する
current surface は `kagiroi.remoteops.security_floor.v1` へ収束し、exact canonical bytes を
返して exit 78 で停止する。token file、host/guest port、allowlist、cap session、receipt、
retry の設定で解除できない。Wayland/presentable-surface の generic live collection と XChan2
ArtifactStream は RemoteOps surface ではなく、この floor を成功条件にも停止条件にも使わない。

```bash
out/broker/bin/kagiroi-broker --scope remoteops-floor --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- remote-ops security-floor
```

Expected stdout:

```json
{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}
```

Expected stderr は空、exit code は 78。これは安全な停止であって RemoteOps pass、
product messaging、fresh backend response、release proof ではない。

## Verification

```bash
out/broker/bin/kagiroi-broker --scope remoteops-protocol --execution-class authority-free-local-diagnostic -- cargo test --package remoteops_auth_protocol
out/broker/bin/kagiroi-broker --scope remoteops-diagnostics-floor --execution-class authority-free-local-diagnostic -- cargo test --package diagnosticsos remote_ops
out/broker/bin/kagiroi-broker --scope remoteops-xtask-floor --execution-class authority-free-local-diagnostic -- cargo test --package xtask --test remoteops_security_floor_cli
out/broker/bin/kagiroi-broker --scope mcp-floor --execution-class authority-free-local-diagnostic -- cargo test --package mcp-kagiroi-bridge
```

境界検査は [Contained boundary-policy](workflow-gates.md#contained-boundary-policy) の固定 VM 入口を使う。

確認事項:

- `remote-ops` の唯一の subcommand が `security-floor` である。
- old ping/status/exec/query/quic/receipt と old check command が clap の unknown command になる。
- `app run` が exact floor を書き、staging/QEMU/network を開始しない。
- non-advertised MCP `kagiroi.remote_ops` / `kagiroi.obs.*` / `kagiroi.skill.plan` が
  handler に到達せず unknown tool になる。
- DiagnosticsOS に socket/server/parser/send queue/timeline/receipt state machine が無い。
- caller-zero boundary inventory が空で、legacy source を再導入すると fail-closed する。

## Failure handling

- report bytes、stderr、exit code が異なる: alternative floor や hidden error wrapping を
  追加せず、shared protocol bytes への収束を直す。
- RemoteOps network write / app artifact staging が先に起きる: security boundary violation として
  停止し、early dispatch を修正する。generic Wayland ArtifactStream の write/capture はこの判定に
  混在させない。
- old command/tool が callable: compatibility deprecation にせず implementation と caller を
  削除し、negative test を追加する。
- token/authority を要求する: current floor は authority-free でなければならない。raw secret を
  表示せず、consumer projection を無効に戻す。
- timeout: pass にせず blocked。text、screenshot、host-only artifact で上書きしない。

## Canonical replacement

将来の唯一の置換は
[`remoteops.authenticated_channel.v2`](../../architecture/decisions/adr-remoteops-authenticated-channel-v2.md)
である。`descendant-contained`、active OS-backed execution domain、exact
broker-owned FD/QEMU chardev、dedicated virtio-serial port、DiagnosticsOS
identity/authority projection、request/response MAC、terminal completenessを
同じproduction-origin receiptで閉じるまでfloorを解除しない。UDP、QUIC/TLS V1、
旧parser、synthetic receipt、serial fallback、native diagnostic downgradeを
移行経路にしない。

## Related docs

- `docs/architecture/as-is/remote_ops.md`
- `docs/architecture/decisions/adr-remoteops-authenticated-channel-v2.md`
- `docs/goal.md`

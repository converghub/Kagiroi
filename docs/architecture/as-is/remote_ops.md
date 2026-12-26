---
doc_id: ARCH-ASIS-REMOTE-OPS
type: architecture
status: active
owner:
  - diagnostics
  - orchestrator
version: 2026-07-25
source_of_truth: docs
applies_to:
  - crates/remoteops_auth_protocol/src/**
  - libraryOS/diagnosticsos/src/**
  - xtask/src/cmd/remote_ops.rs
  - xtask/src/cmd/app.rs
  - tools/mcp_bridge/src/**
related_tests:
  - crates/remoteops_auth_protocol/src/tests.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/tests/remoteops_security_floor_cli.rs
supersedes:
  - docs/architecture/as-is/runtime_io.md
  - docs/runtime_io.md
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: null
---
# RemoteOps / MCP Bridge
最終更新: 2026-07-25 (JST)

## 1. 現在の system truth

RemoteOps の current production surface は authenticated transport ではなく、
単一の zero-effect security floor である。DiagnosticsOS、`xtask remote-ops`、
`xtask app`、Autogenesis、MCP bridge の RemoteOps/Obs 入口は、
network write、authority 読み出し、guest mutation、artifact staging より前に同じ
canonical report へ停止する。

Wayland/presentable-surface の generic QEMU + XChan2 ArtifactStream は RemoteOps の入口ではない。
RemoteOps port、probe、response、receipt を live collection や presentable-surface verdict の条件にせず、
direct typed ArtifactStream control/completeness だけを使う。

```json
{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}
```

したがって、現在は RemoteOps の callable verb、public status、query、audit
receipt、host-to-guest control transport、authenticated response は存在しない。
Codex guest process の launch 実装が存在しても、OS 内 message exchange と fresh
backend response は成立しておらず、product truth は `3/6` のままである。

デスクトップの起動元から DisplayOS への表示専用の片道 HostView V1
（`libos_common::host_view`、`xtask run --desktop --workbench`）は RemoteOps ではない。要求も応答も運ばず、
認証もせず、`authority-free-local-diagnostic` でだけ動く。RemoteOps の状態、能力、受領証をここから推定しない。
境界は [ADR の 14 節](../decisions/adr-remoteops-authenticated-channel-v2.md#14-hostview-v1-is-not-a-remoteops-transport)、
画面は [ui_display.md の 2.5](ui_display.md#25-外部aimac側の写し) にある。

## 2. 所有境界

- `remoteops_auth_protocol` は security-floor report の schema / exact canonical
  bytes に加え、現在も V1 名の public constants、binary framing / codec、
  descriptor / request / response、HMAC、constant-time verification、bounded
  replay mechanism を所有する。これは production origin や live transport
  caller の存在を意味しない。
- `current caller 0` は、§3 で列挙する削除済み UDP / QUIC execution lane
  についてのみ確定している。V1 名の public contract surface 全体にはまだ
  適用しない。
- V2 atomic cutover 前に残る migration debt は、
  `remoteops_auth_protocol` の public constants / codec /
  `RemoteOpsSecurityFloorReportV1`、DiagnosticsOS / xtask / app / MCP の
  security-floor report readers、MCP の RemoteOps action / inferred capability /
  capability catalog、
  `goal_audit` の `replacement_contract` report、`remote_ops` の V1 contract
  comment である。これら reader / writer の caller-zero と削除がそろうまで、
  public-surface caller-zero を主張しない。
- `xtask/src/util/remote_ops_secret.rs` の V1 secret-FD consumer は caller 0 で削除済み
  である。外部 `KAGIROI_REMOTE_OPS_TOKEN_FILE` の唯一の ingress owner は
  `BuildFlightBrokerV1` のままであり、V2 の exact runtime consumer が実装されるまで
  guest authority projection は開始しない。
- DiagnosticsOS はその report を再公開するだけで、socket、parser、retry、verb
  policy、receipt state machine を持たない。
- xtask / app / Autogenesis の RemoteOps 入口は同じ report を消費し、別の fallback
  marker や synthetic success を作らない。
- Wayland tooling は RemoteOps report を authority または blocker として消費しない。
  app launch を明示した場合だけ、app の RemoteOps floor を独立に返す。
- MCP bridge は RemoteOps/Obs の hidden dispatch を持たず、unknown tool として
  reject する。MCP の自己申告や host-only artifact は system truth にならない。
- Kernel は RemoteOps、QUIC、JSON-RPC、peer identity、retry、acceptance verdict を
 一切知らない。将来必要な opaque resource protection も generic mechanism として
 だけ実装する。

## 3. 永久撤去した旧経路

以下は current caller 0 とし、互換 shim、dual-read、暗黙 fallback を残さない。

- JSON-RPC-over-UDP status/control/query/exec;
- accept-all TLS verifier と host-loopback/synthetic QUIC acceptance;
- `xtask remote-ops ping|status|exec|query|quic|receipt`;
- RemoteOps transport mode matrix、UDP demotion gate、receipt fixture acceptance;
- DiagnosticsOS の旧 server/parser/send queue/timeline storage;
- MCP の非広告 RemoteOps/Obs dispatch と raw-token authority consumer;
- xtask の `reply_ip` override と V1 secret-FD runtime consumer;
- serial text、screenshot、timeout survival、guest self-report による代替成功。

再導入防止は
`xtask/support/boundary-policy/remoteops_authenticated_transport_legacy_inventory_v1.txt`
の caller-zero inventory、CLI negative tests、shared exact-bytes tests で閉じる。

## 4. 次の canonical contract

active/future の唯一の置換契約は
[`remoteops.authenticated_channel.v2`](../decisions/adr-remoteops-authenticated-channel-v2.md)
である。`descendant-contained` と active OS-backed execution domain を必須とし、
broker-owned exact FD、QEMU chardev、dedicated virtio-serial binary port、
DiagnosticsOS exact generation/authority projection、request/response MAC、
sequence、terminal completeness、structured loss/invalidation を一つの
same-run receiptへ束縛する。UDP、QUIC/TLS V1、旧 parser、native diagnosticへの
downgradeは認めない。

旧 `remoteops.authenticated_transport.v1` の UDP / QUIC execution caller は
zeroであり、その proposal はsupersededである。一方、上記のV1名 public
mechanism / capability / report surfaceはV2 atomic cutoverまでmigration debtとして
残る。現在もV2 production originは存在せず、canonical runtime truthはzero-effect
security floorである。

external secret-file custody と guest opaque resource の基礎は future transport の
実装材料であって、現在の RemoteOps authority や acceptance ではない。production
consumer が source identity と same-run binding を検証するまで、authority projection
を開始しない。

## 5. Proof boundary

- canonical floor 自体は安全な停止証跡であり、RemoteOps 成功証跡ではない。
- `attempted=false` や process launch は message delivery を意味しない。
- release/governed inputs が無い限り `acceptance_eligible=false`、
  `release_proof=false` を維持する。
- KLog2 / ArtifactStream の bulk evidence authority を RemoteOps response で代替しない。
- product messaging を true にするには production-origin authenticated transport、
  initial process lifecycle transport、admitted creator receipt、fresh backend response の
  same-run chain が必要である。

## 6. Verification

```bash
out/broker/bin/kagiroi-broker --scope remoteops-protocol --execution-class authority-free-local-diagnostic -- cargo test --package remoteops_auth_protocol
out/broker/bin/kagiroi-broker --scope remoteops-xtask-floor --execution-class authority-free-local-diagnostic -- cargo test --package xtask --test remoteops_security_floor_cli
out/broker/bin/kagiroi-broker --scope remoteops-diagnostics-floor --execution-class authority-free-local-diagnostic -- cargo test --package diagnosticsos remote_ops
out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained -- cargo run --package xtask -- check boundary-policy
```

これらが green でも証明するのは caller-zero と fail-closed security floor までで、
live messaging や release acceptance ではない。

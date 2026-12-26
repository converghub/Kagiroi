---
doc_id: PLAN-RISK-REGISTER-V2
type: plan
status: active
owner:
  - architecture
version: v2
source_of_truth: docs
applies_to:
  - docs/**
  - xtask/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/design/risk_register_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Risk Register v2

最終更新: 2026-03-11 (JST)
ステータス: Draft

> CI と定期実行の欄は、何で検知するかの設計を示す。いま GitHub で変更のたびに動く検査は `ci.yml` の
> 1本だけで、定期実行はない。残りの検査は手元で実行する。内容と制限は
> `docs/ops/runbooks/github-actions-posture.md` を参照する。

## 1. 目的

v2 導入に伴うリスクを **検出可能・対処可能**に管理する。

## 2. リスク一覧（上位）

| ID   | リスク                            |      重大度 | 兆候/検知                       | 緩和策                     | 発生時対応              |
| ---- | ------------------------------ | -------: | --------------------------- | ----------------------- | ------------------ |
| R-01 | ABI drift（docs と実装のズレ再発）       | Critical | `xtask check abi-docs` fail | docs を codegen、CI 必須化   | drift PR をブロック     |
| R-02 | Capability 仕様の誤解/旧式説明混入        | Critical | abi/src に旧式節が復活            | capability doc を単一正規化   | 差分レビューで拒否          |
| R-03 | 型集約でビルド崩壊（kernel/libOS）        |     High | 大量の compile error           | alias 段階導入、layout tests | 直前コミットへ revert     |
| R-04 | runtime 導入で性能退行                |     High | perf の p90 悪化               | governor/WaitSet の計測    | feature flag で旧経路へ |
| R-05 | LinuxForward の ForwardOnly で障害 |     High | fallback/errno 増、`linux-compat-crash` の `failure_stage=linux_compat_server` / `event=recovery_start` / `event=recovery_complete` / `state=runtime` 欠落、週次 review artifact の逸脱 | fallback budget review + recovery drill + evidence/probe contract の固定 | mode down + 再起動 + serial/weekly-review 証跡保存 |
| R-06 | 観測性追加でオーバーヘッド                  |   Medium | log/telemetry で CPU 増       | sampling/レベル制御          | emit を抑制           |
| R-07 | docs の分類整理が進まず混線継続             |   Medium | README が肥大                  | index 自動生成              | 運用で強制              |
| R-08 | service -> `linux_compat` の逆流が固定化 | Critical | forbidden edge / Cargo graph 差分 | dependency gate + runtime substrate | edge を追加した PR を拒否 |
| R-09 | DisplayOS / Orchestrator の split-brain 継続 | High | mutual embed feature / DisplayOS 側制御追加 | orchestrator client 化 + control-plane 一元化 | feature を rollback |
| R-10 | RemoteOps authenticated transport が未稼働（現行の RemoteOps 入口は `kagiroi.remoteops.security_floor.v1` を返して exit 78 で fail-closed 停止） | Critical | floor より前の RemoteOps network write / mutation、旧 command/tool の再導入 | `remoteops.authenticated_channel.v2` を同じ production-origin receipt で閉じるまで floor を解除しない。token file / allowlist / cap session では解除不可 | early dispatch を修正し、callable な旧 command/tool は実装と caller を削除して negative test を追加 |
| R-11 | spawn/import が unsigned + root default のまま運用される | Critical | `ALLOW_UNSIGNED` / `NamespaceId::root()` 経路増加 | signed profile + explicit namespace + strict import lane | strict mode を既定化 |
| R-12 | `libraryOS/common` が god crate 化して runtime 移行不能になる | High | 低レベル API 増加 / 依存辺増加 | `common` 追加禁止 + `kagiroi_rt` へ移設 | compatibility facade のみ残す |

## 3. リスクオーナー（提案）

* ABI/Capability: kernel/abi オーナー
* runtime: libOS 共通部オーナー
* Linux personality: linux_compat オーナー
* Observability: diagnostics オーナー
* Orchestrator: orchestratoros オーナー
* RemoteOps / sandbox / import integrity: diagnostics + orchestrator 共同オーナー

## 2.1 Resident Intelligence Risks

| risk_id | release | trigger | impact | mitigation | negative corpus | artifact required | fail-closed condition | owner |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| R-RI-001 | 2.1-3.0 | memory treated as truth | false proof | provenance + staleness required | memory-claim-without-provenance | evidence-timeline-seed-v1.json | reject claim | MemoryOS |
| R-RI-002 | 2.2-3.0 | preference treated as permission | unauthorized action | policy evaluator separates preference and permission | preference-as-permission | preference-negative-corpus-summary.json | reject action | MemoryOS |
| R-RI-003 | 2.7-3.0 | trust treated as authorization | privilege escalation | trust is policy input only | trust-grants-permission-directly | trust-negative-corpus-summary.json | reject action | OrchestratorOS |
| R-RI-004 | 2.6-3.0 | hidden personality/preference mutation | uninspectable behavior | mode/preference mutation receipts | hidden-mode-mutation | mode-negative-corpus-summary.json | reject mutation | OrchestratorOS |
| R-RI-005 | 2.5-3.0 | generated tool privilege escalation | supply-chain compromise | sandbox + capability manifest + rollback recipe | tool-privilege-escalation | toolsmith-negative-corpus-summary.json | reject registration | MCPOS |
| R-RI-006 | 2.9-3.0 | agent ecology role escalation | uncontrolled delegation | explicit role lease and approval | role-escalation-without-approval | agent-ecology-negative-corpus-summary.json | reject delegation | OrchestratorOS |
| R-RI-007 | 2.2-3.0 | emotional manipulation pattern | user sovereignty loss | adversarial corpus and human sovereignty report | emotional-manipulation-pattern | human-sovereignty-report.json | reject interaction claim | proof |
| R-RI-008 | 2.1-3.0 | long-term memory corruption | corrupted resident state | digest-bound recovery and rollback | forged-memory-digest | memory-graph-integrity-report.json | invalidate state | MemoryOS |
| R-RI-009 | 2.1-3.0 | rollback deletes evidence | proof loss | rollback preserves negative evidence | rollback-deletes-evidence | rollback-integrity-report.json | reject rollback | release |
| R-RI-010 | 2.8-3.0 | daily-driver overclaim beyond envelope | product overclaim | declared support envelope | daily-driver-claim-outside-envelope | workstation-support-envelope.json | reject claim | release |
| R-RI-011 | 2.1-3.0 | self-report promoted as proof | false completion | release verify bound artifacts | self-report-promoted-as-proof | release-verify-<VERSION>.json | reject claim | proof |
| R-RI-012 | 2.4-3.0 | screenshot/UI promoted as proof | false UI proof | UI receipts only | screenshot-only-proof | ui-action-receipts.json | reject claim | DisplayOS |

## 4. 依存関係

* CI の整備（docgen/check, E2E）
* feature flag と rollback パスの実装
* forbidden dependency graph と strict import lane の整備
* interface governance generated artifact (`docs/reference/traceability/interface-governance-matrix.md`) と exception register (`xtask/support/boundary-policy/interface_governance_exceptions.yaml`) の同期

## 5. ロールバック戦略（全体）

* “戻せる”が前提

  * alias 方式で型集約
  * runtime は互換 API を維持
  * LinuxForward は mode down 可能
  * 観測は emit を no-op 化可能

## 6. 既存 docs とのマッピング

* `docs/plans/roadmap.md` のリスク/課題を、本レジスタへ収束
* 2026-02 再設計提案（方針は `docs/plans/roadmap.md` の設計の原則）の懸念点を、ID を付けて管理

## 7. DoD

* [x] 上位リスクに検知方法（メトリクス/CI）が紐づく（参照: 本表 `兆候/検知` 列, `.github/workflows/xtask-ci.yml` の `check abi-docs` / `boundary-policy`）
* [x] rollback が実行可能な粒度で書かれている（参照: `libraryOS/displayos/src/orchestrator/mod/prelude_state.rs` の LinuxForward mode down）
* [x] 週次レビューの記録を作れる（参照: `.github/workflows/xtask-ci.yml` の、手動で動かす `weekly-ops-review` job、記録先 `weekly-ops-review-<week_id>` artifact / `out/ops/weekly-review/<week_id>.md`, 運用手順は `docs/ops/runbooks/ops.md`）
* [x] architecture risk の interface owner / deprecation / exception expiry / dependency coverage が generated artifact で追跡できる（参照: `docs/reference/traceability/interface-governance-matrix.md`, `cargo run --package xtask -- check doc-lint`, `cargo run --package xtask -- check boundary-policy`）

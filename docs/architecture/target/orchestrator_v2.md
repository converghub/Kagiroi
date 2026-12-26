---
doc_id: ARCH-TARGET-ORCHESTRATOR-V2
type: design
status: draft
owner:
  - orchestrator
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/orchestratoros/src/**
related_tests: []
supersedes:
  - docs/design/orchestrator_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Orchestrator v2（Topology / Policy / Compatibility Control）

最終更新: 2026-02-28 (JST)
ステータス: Draft

## 1. 目的

Orchestrator をサービスの起動・運用・観測の中核として位置づける。

* topology に基づく spawn と依存解決
* サービス健全性（health/metrics）の集約と回復（restart/fallback）
* LinuxCompat の準備完了を保護された起動ハンドオフで確認する
* 仕様（wire/ABI）と運用（logs/perf）を結びつける

## 2. 責務（v2）

### 2.1 起動・依存

* `Topology`（既存 `orchestratoros/topology*.toml` 想定）を入力に

  * `display.core` は storage mount を待たずに立ち上げ、first frame を最優先で確保する
  * `display.interactive` は local shell/input の準備完了を表す milestone とし、global `Runtime` から分離する
  * `wayland.session` は `display.core` と `storage.mount_complete` を受けて起動し、`wayland.control_ready` / `wayland.window_ready` を publish する
  * `network.ready` は `storage.mount_complete` と `wayland.window_ready` の後段に置く
  * `diagnostics.ready` は `storage.mount_complete` 後に起動し、DisplayOS は emit-only に留める
* service registry は topology を SSOT に `ServiceRegistry::from_topology(...)` で初期化し、spawn PID / endpoint capability / namespace / heartbeat を 1 箇所へ集約する
* topology reload は `TopologyReloadReport` で spawned/capability/gate/health だけでなく registry の kept/added/dropped と dropped node 名を返し、制御面の差分を機械判定可能にする

### 2.2 互換制御（LinuxForward）

* OrchestratorOS は保護されたハンドオフの peer と LinuxCompat の PID を照合する。`SYS_EXO_LINUX_FWD_BIND` でその PID を登録してから ACK を送る。
* `SYS_EXO_LINUX_FWD_CFG` は読み取り専用の `GET_PID` だけを受け付ける。生存中の登録 PID を返し、未登録なら 0 を返す。
* DisplayOS は `#@linux_forward.bind` と `#@linux_forward.pid` を使って明示的に bind できる。対応する環境変数をフォールバックとして使う。

### 2.3 Policy（ガードレール）

* ハンドオフの不一致や bind の拒否を検出したら、OrchestratorOS はその起動を隔離する。ACK の消費と生存 PID の照合で準備完了を確認する。

### 2.4 観測/診断

* ログ：facility=ORCH を固定し、trace_id を付与
* health：サービスごとに heartbeat と ring backlog を監視
* perf：`perf_protocol_v1` を運用規約として取り込む

## 3. 状態機械（v2）

* 現行 `docs/architecture/as-is/orchestrator.md` の state machine をベースに拡張

  * global state は互換 envelope として残しても、authoritative な readiness 判定は per-service milestone で行う
  * milestone の基準語彙は `display.core`, `display.interactive`, `storage.namespace_ready`, `storage.mount_complete`, `wayland.control_ready`, `wayland.window_ready`, `diagnostics.ready`, `network.ready`

  * `Boot` → `Init` → `StartServices` → `Ready` → `Degraded` → `Recovering`
* `Degraded` の定義を v2 で固定：

  * 重要サービス（Storage/Network/Diagnostics/Display）のいずれかが落ちた
  * ring backlog が閾値超過

## 4. 既存設計との整合（重要）

* Exokernel 方針を崩さない：Orchestrator は policy だが kernel API の抽象は増やさない
* “receiver-driven” IPC を徹底：Orchestrator は capability を配り、勝手に越境しない

## 5. 既存 docs とのマッピング

* 置換/拡張

  * `docs/architecture/as-is/orchestrator.md` → 本書（v2 の責務：互換制御/観測/回復を追加）
* 参照

  * `docs/specs/spawn_kex.md`（spawn の wire）
  * `docs/architecture/as-is/runtime.md` / `docs/architecture/as-is/remote_ops.md`（spawn request/transport の背景）
  * `docs/architecture/target/observability_v2.md`（観測の正規）

## 6. DoD

* [x] DisplayOS の topology で明示的な bind と対象 PID を指定できる。[topology サンプル](../../reference/samples/topology.sample.toml)
* [x] OrchestratorOS の起動ハンドオフは、保護された peer の bind 成功後に ACK を公開する。
* [x] AArch64 の専用ビルド・テストに `kernel-linux-personality-disabled` を使う。
* [x] Service registry authority と reload diff が Orchestrator の正式 API に乗る（参照: `libraryOS/orchestratoros/src/service_registry.rs`, `libraryOS/orchestratoros/src/lib.rs`。検証: `cargo test -p orchestratoros service_registry -- --nocapture`, `cargo test -p orchestratoros reload_topology_reports_service_registry_diff -- --nocapture`）

## 7. 依存関係

* runtime の IPC/Status/Trace（kagiroi_rt）
* diagnostics の収集経路（telemetry/log ring）
* linux_compat_server の health エンドポイント（最小でよい）

## 8. ロールバック戦略

* LinuxCompat の復旧では、古い起動ハンドオフの失効と新しいハンドオフの準備完了を確認する
* サービスの新バージョン導入は二段階（canary→full）で戻せる

## 9. Resident Intelligence Ownership

OrchestratorOS owns the resident execution root for `2.1.0` and later:

- ResidentAgentSession ownership
- AgentEpisode lifecycle
- AutonomyPolicy evaluator
- EffectClass / AuthorizationMode split
- TaskGraph scheduling
- ApprovalQueue routing
- RollbackAnchor enforcement

Preference, trust, and memory-derived signals are policy inputs only. They do
not grant permission without explicit EffectClass and AuthorizationMode
evaluation.

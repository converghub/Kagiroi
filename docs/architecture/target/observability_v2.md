---
doc_id: ARCH-TARGET-OBSERVABILITY-V2
type: design
status: draft
owner:
  - diagnostics
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/diagnosticsos/src/**
  - tools/mcp_bridge/src/**
related_tests: []
supersedes:
  - docs/design/observability_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Observability v2（Logs / Metrics / Traces / Debug）

最終更新: 2026-02-28 (JST)
ステータス: Draft

## 1. 目的

“動く”だけでなく“治せる”OS にする。
Kagiroi の観測性を **仕様（契約）**として固定し、運用/性能/障害解析を成立させる。

### 1.1 実装同期注記（As-Is）
* `trace_id` は DiagnosticsOS RemoteOps 応答/イベント、telemetry JSONL、query.timeline/query.causal の timeline entry へ付与済みだが、主要 IPC 全体への展開は未完了。
* Windows personality の最小互換経路は `windows_compat` へ収束済みで、`GetSystemTimeAsFileTime` 相当を含む W0 契約テストで固定した。未収束の論点は将来 PE 実行/loader 拡張であり、既存の時刻取得や errno 変換を `raw_syscall*` 直書きへ戻さない。
* query.timeline ローダーは破損行/不正 schema 行をスキップして継続できるようにし、decode/schema カウンタ挙動を単体テストで固定済み。

## 2. 信号の種類（v2）

* **Logs**: SLOG ring（`abi::slog::HeaderV2` 推奨）
* **Metrics**: telemetry snapshot + flow telemetry（xchan/gate）+ service health
* **Traces**: trace_id / span_id を共通ヘッダとして付与（ログとエラーが相関）
* **Perf**: `perf_protocol_v1` に従い再現可能に収集

presentable-surface の KLog2 は `logs audit --gate wayland.presentable_surface.v1` で検証する。

## 3. trace_id 仕様（v2）

### 3.1 要件

* no_std で生成可能
* PID/TID と相関できる
* ログ/エラー/IPC 要求/レスポンスに載る

### 3.2 生成（提案）

* `trace_id = hash64(pid, tid, tsc, monotonic_seq)`
* runtime が API を提供し、サービスはそれを使う（独自生成禁止）

## 4. エラー伝搬（Status）

* runtime の `Status { errno, flags, trace_id }` を標準とする
* service 間 IPC は段階的に “拡張レスポンス”へ移行し、trace_id を返す

## 5. 収集経路（データプレーン）

* kernel → log ring / telemetry syscall
* libOS/services → log ring / telemetry ring
* DiagnosticsOS → 集約・永続化（StorageOS）・外部転送（必要なら）

## 6. デバッグ戦略（障害注入込み）

* Hang: ring backlog / waitset wake 原因 / reservation 状態を “スナップショット”として取得
* Crash: proc_event + last logs + trace_id を束ねて保存
* Fault injection: doorbell storm, ring corruption, lease expiry, server crash を再現可能にする

### 6.1 gate 判定の観測（typed report）

`gate report` は文字列寄りの理由列挙だけでなく、機械判定可能な typed fields を必須で持つ。

* `policy_version`:
  * 判定に使った policy のバージョン。運用中の仕様差分（いつ/どの policy で判定されたか）を追跡するための基準キー。
* `decision_class`:
  * 最終判定の型（例: `allow` / `allow_with_human` / `deny`）。rule 名や理由文とは分離し、集計・アラート・回帰比較に使う。
* `approval_required`:
  * 人手承認が必須かどうか。`true` の場合は apply 系操作を承認トークンなしで実行しない。
* `auto_apply_eligible`:
  * 現時点で自動適用可能かどうか。`approval_required=true` または deny 系判定時は `false` でなければならない。

`gate explain` は、上記 typed fields と reasons/eval/path 分類を人間向けに束ねて説明するために使う。

* 用途:
  * なぜ deny/承認必須になったかを運用者が即時に理解する。
  * CI/運用 HUD で「判定クラス」と「必要アクション（承認待ち/自動適用可）」を誤読なく表示する。
  * インシデント時に `trace_id`/job_id と突き合わせ、判定根拠の再現性を担保する。

### 6.2 eval fault scenario 観測項目（verify bundle 前提）

`verify bundle` は fault scenario の成否だけでなく、観測の実効性を判断できる項目を含む前提とする。

* `scenarios_effective`:
  * 実行した scenario ごとの実効結果。
  * 最低限 `scenario_id` / `result` / `observed_patterns` / `trace_ids` を含める。
* `missing_scenario_patterns`:
  * scenario 実行時に「期待したが未検出だった観測パターン」の一覧。
  * 最低限 `scenario_id` / `expected_pattern` / `evidence_window` / `why_missing` を含める。

この 2 項目を使い、CI と運用レビューで「scenario を実行したか」ではなく「観測契約を満たしたか」を判定する。

### 6.3 timeline / episode 運用での扱い

fault scenario の運用では、`timeline` を時系列イベント列、`episode` を 1 回の検証単位（同一 job/run）として扱う。

* `timeline`:
  * scenario start/end、主要例外、gate decision、artifact 収集完了をイベントとして記録する。
  * 各イベントは `trace_id` または `job_id` で連結可能にする。
* `episode`:
  * 1 episode 内で `scenarios_effective` と `missing_scenario_patterns` を集約する。
  * `missing_scenario_patterns` が 1 件でもある場合は episode verdict を `degraded` 以上として扱い、`done` 判定の根拠には使わない。

### 6.4 canary health monitor 観測項目（assessment artifact）

canary health monitor は、判定そのものだけでなく「なぜその判定になったか」を artifact として残せることを必須とする。

* `assessment_id`:
  * 1 回の canary 評価を識別する ID。`episode` / `job_id` / `trace_id` と相互参照できること。
* `job_id` / `release_id` / `note`:
  * 対象ジョブ/リリースの識別子と、判定時メモ（任意）を保持する。
* `result`:
  * canary 判定結果。`pass` / `fail` を保持する。
* `score` / `min_score`:
  * health report 由来のスコアと最小許容スコア。閾値判定はこの 2 つで追跡する。
* `health_report_path` / `health_report_sha256` / `health_report`:
  * 判定に使った health report の参照先・ハッシュ・本文を保持し、再評価可能性を担保する。
* `auto_rollback` / `rollback_triggered` / `rollback_receipt`:
  * 自動ロールバック設定、実際にロールバックが実行されたか、実行時レシート（存在時）を保持する。
* `blacklist_entry`:
  * fail 時に blacklist 更新が行われた場合のエントリ。更新されない場合は `null`。
* `created_at_unix_ms`:
  * assessment artifact の生成時刻。

`rollback_triggered=true` の artifact は、release gate で `degraded` 以上として即時扱いし、手動 override 時は理由を別途監査ログへ残す。

### 6.5 prior memory / blacklist 記録との関係

canary assessment artifact は、現在値だけで完結させず、過去知見（prior memory）と遮断履歴（blacklist）との関連を機械判定できる形で保存する。

* canary assessment 側 (`out/improvementd/canary_assessments/*.json`):
  * `blacklist_entry` で、当該 fail による blacklist 更新結果を保持する（`fingerprint` / `count` / `last_reason` / `last_source` / `last_job_id` / `last_release_id` / `updated_at_unix_ms`）。
* failure blacklist 側 (`out/improvementd/release_memory/failure_blacklist.json`):
  * `entries`（fingerprint -> entry）と `updated_at_unix_ms` を保持する。
  * entry は `fingerprint` / `count` / `last_reason` / `last_source` / `last_job_id` / `last_release_id` / `updated_at_unix_ms` を持つ。
* prior memory 側 (`out/improvementd/release_memory/prior_memory.jsonl`):
  * 1 行 1 JSON で `kind` / `job_id` / `release_id` / `state` / `candidate_manifest` / `candidate_manifest_sha256` / `source` / `reason` / `ts_ms` を記録する。

運用規約として、candidate manifest の `fingerprint` が failure blacklist に存在する場合は fail-closed で canary 開始/auto-promote を拒否する。`rollback_triggered=true` 事象は prior memory へ記録し、必要に応じて blacklist に反映する。

### 6.6 M5 観測項目（scorer / taxonomy / search / dashboard-horizon-go-no-go）

M5 では「評価値」「分類集計」「探索実行」「最終運用判断」を分離した artifact として残し、相互参照で判定再現性を担保する。

* scorer 出力 (`out/improvementd/m5/scorer/*.json`):
  * `scorer_run_id`:
    * scorer 実行単位 ID。`job_id` / `release_id` / `trace_id` と突き合わせ可能にする。
  * `job_id` / `release_id`:
    * 評価対象の識別子。
  * `score` / `min_score` / `verdict`:
    * スコア値、閾値、最終判定（`pass` / `fail`）。
  * `reason_codes`:
    * 判定理由の機械可読コード配列（テキスト理由のみ禁止）。
  * `input_artifacts`:
    * 判定に使った report/artifact 参照（path + sha256）。
  * `created_at_unix_ms`:
    * scorer artifact 生成時刻。

* taxonomy 集計 (`out/improvementd/m5/taxonomy/*.json`):
  * `taxonomy_run_id` / `taxonomy_version`:
    * 集計実行 ID と taxonomy 定義バージョン。
  * `window_start_unix_ms` / `window_end_unix_ms`:
    * 集計対象期間。
  * `totals`:
    * 全体件数（`event_count` / `failure_count` / `warning_count`）。
  * `buckets`:
    * taxon ごとの集計（`taxon` / `count` / `severity` / `examples`）。
  * `unknown_taxon_count`:
    * taxonomy 未分類件数。`0` 以外は review 対象とする。
  * `source_artifacts` / `created_at_unix_ms`:
    * 集計元 artifact 参照（path + sha256）と生成時刻。

* search run artifact (`out/improvementd/m5/search_runs/*.json`):
  * `search_run_id` / `job_id`:
    * 探索実行 ID と対象ジョブ。
  * `query` / `query_version`:
    * 検索クエリとクエリ仕様バージョン。
  * `corpus_revision`:
    * 検索対象コーパスの識別子（commit/hash）。
  * `candidate_count` / `selected_count` / `top_k`:
    * 探索規模と採択件数。
  * `selected_items`:
    * 採択候補の要約（`id` / `score` / `taxonomy` / `evidence_ref`）。
  * `duration_ms` / `created_at_unix_ms`:
    * 実行時間と生成時刻。

* dashboard / horizon / go-no-go artifact (`out/improvementd/m5/go_no_go/*.json`):
  * `decision_id` / `job_id` / `release_id`:
    * 意思決定単位 ID と対象識別子。
  * `dashboard_snapshot`:
    * 判定時ダッシュボード参照（path + sha256）。
  * `horizon_window`:
    * 判定に使った観測範囲（`start_unix_ms` / `end_unix_ms` / `lookback_hours`）。
  * `go_no_go`:
    * 最終判定（`go` / `no_go` / `hold`）。
  * `blocking_factors`:
    * `go_no_go != go` の原因コード配列（空禁止）。
  * `evidence_bundle`:
    * scorer/taxonomy/search/gate/eval/canary の参照（path + sha256）。
  * `approved_by` / `approval_required` / `created_at_unix_ms`:
    * 承認者（自動判定時は `system`）、承認要否、生成時刻。

運用規約として、`go_no_go` 判定は scorer/taxonomy/search のいずれかが欠落した場合 fail-closed で `hold` とし、`blocking_factors` に欠落種別コードを必ず追加する。

## 7. KPI/SLO（暫定・要測定で確定）

### KPI（プロセス）

* ABI drift 検出: CI で 0 件（ドキュメント生成/整合チェックが通る）
* forward/fallback: `LinuxForwardStateV1` の fallback 率（Mixed で継続低下）
* 観測カバレッジ: 主要サービスのログに trace_id を付与する割合

### SLO（システム）

* Boot 成功率 / E2E シナリオ成功率（CI で）
* 主要シナリオの p95 レイテンシ（perf protocol で）
  ※数値目標は baseline 測定後に確定（推測で固定しない）

## 8. 既存 docs とのマッピング

* 統合

  * `docs/architecture/as-is/observability.md` と `docs/ops/runbooks/ops.md` のログ/telemetry/perf 記述 → 本書へ統合し参照させる
* 参照

  * `docs/specs/perf_protocol_v1.md`
  * `abi/src/slog.rs`（SLOG）

## 9. DoD

* [x] trace_id が runtime で生成できる（root-child context テスト済み）（ref: `libraryOS/kagiroi_rt/src/trace.rs`; test: `cargo test -p kagiroi_rt`)
* [ ] 主要ログへの trace_id 付与を RemoteOps から独立した structured artifact lane で完了する。`libraryOS/common/src/telemetry_ring.rs`, `libraryOS/displayos/src/log/log_mesh.rs`, `libraryOS/storageos/src/log/storage_log.rs` の局所実装は存在するが、全主要サービスの same-run completeness は未証明。
* [ ] DiagnosticsOS の最小集約（リング→保存）を dedicated artifact transport 上で再実装する。旧 RemoteOps server/query/timeline 結合は unauthenticated transport と同時に撤去済みであり、互換 parser は残さない。
* [ ] timeline の破損行/不正 schema/sequence gap/loss を structured invalidation に閉じ、正常 entry だけを same-run history へ反映する。
* [ ] timeline entry が `trace_id` / `seq` / `service` / `resource` / payload digest / run identity を必須相関 field とし、RemoteOps response や text log を source of truth にしない。
* [x] verify artifact が `spawn` / `proc_ipc` / `net` / `remote_ops` の共通 trace を `common_trace_ids` として出力し、`net.trace_id` 欠落または cross-component trace 交差ゼロを fail-closed で拒否する（ref: `xtask/src/cmd/verify.rs`; test: `cargo test -p xtask cmd::verify -- --nocapture`）
* [ ] fault injection シナリオを RemoteOps exec に依存しない typed harness で少なくとも 3 本自動化する。旧 `remote-ops exec verify.run` は caller 0 として削除済みで、acceptance route に戻さない。

## 10. 依存関係

* runtime（trace/status/log emit）
* diagnostics の保存経路（StorageOS）
* CI（qemu 実行 + artifact 回収）

## 11. ロールバック戦略

* trace_id 付与は後方互換（ログの追加フィールド）として導入
* 問題が出た場合は emit を no-op に落とせる feature を用意

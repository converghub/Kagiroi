---
doc_id: ARCH-ASIS-ORCHESTRATOR
type: architecture
status: active
owner:
  - orchestrator
version: 2026-03
source_of_truth: docs
applies_to:
  - libraryOS/orchestratoros/src/**
  - tools/mcp_bridge/src/**
related_tests:
  - libraryOS/orchestratoros/src/topology_loader.rs
supersedes:
  - docs/orchestrator.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Orchestrator
最終更新: 2026-03-11 (JST)

## 0. この文書の目的と位置づけ
- OrchestratorOS の **政策層の責務**と運用を、読み順に沿って整理する
- 起動境界の正規仕様は `docs/specs/spawn_kex.md` を正とし、本書は運用/設計の **参照仕様** とする
- v2 設計の正規参照は `docs/architecture/target/orchestrator_v2.md`

## 1. TL;DR
- Orchestrator は **起動順序・フェンス・cap 配布/回収**のみを担う
- **PID1 は OrchestratorOS**。BootInfo 全量は OrchestratorOS のみ保持し、サービスには BootInfoLite を生成して各プロセスの `BOOTINFO_UVA` にコピーして供給する（非サービスは最小 BootInfo）。
- 入力/Autoscript は gate で必ずバッファし、Unlock で制御された解放を行う
- 状態機械・Topology・ログが一体で検証可能な形を維持する
- authoritative な readiness は per-service milestone (`display.core`, `display.interactive`, `storage.namespace_ready`, `storage.mount_complete`, `wayland.control_ready`, `wayland.window_ready`, `diagnostics.ready`, `network.ready`) で定義し、global state は移行中の互換 envelope として扱う
- 現行コードでは DisplayOS 側にも orchestrator 制御が一部残るため、本書の責務分離は target ではなく “移行中の source-of-truth” として読む。DisplayOS へ orchestrator を埋め込む feature（`embed-orchestrator-kex`）は、有効化する箇所がないため 2026-11-23 に削除した。OrchestratorOS 側の `embed-display-kex` は default から外したまま、必要時のみ `ORCHESTRATOROS_FEATURES=embed-display-kex` で明示 opt-in する。

## 2. 役割
- libOS 起動順・フェンスをイベント駆動で管理するポリシ層。抽象やサービス実装は保持しない。
- Storage Identify/Mount 完了まで autoscript/入力を gate でバッファし、Unlock で一括解放。
- Capability 配布 (queue/DMA/namespace) を Orchestrator 経由に統一し、再 spawn 時に回収・再配布する。
- SpawnRequest の server は **OrchestratorOS 内**で動作し、DisplayOS は client 専用とする。
- DisplayOS から OrchestratorOS への接続面は `orchestratoros::client` を SSOT とする。
- 2026-03-13 時点で health / gate enqueue / ready-to-spawn / reseed 判定は client 経由へ寄せ、DisplayOS shell からの topology/recovery mutate verb は撤去した。DisplayOS periodic tick からの topology auto-reload も止め、manual reload/update を含む internal live path の owner も OrchestratorOS admin surface 側へ寄せている。gate drain dispatch と topology simulation も DisplayOS では fail-closed に止血済みで、残る owner leak は recovery writer / spawn transport 側が中心になった。

### 2.1 SpawnRequest（唯一の起動入口）
- Importer（OCI/ELF/PE/KEX）は **SpawnRequestV2 に正規化**（v1 互換あり）し、Orchestrator が政策（caps/budget/runtime）を確定する。
- `ImageKind::OCI` は OrchestratorOS で `config.json` を import して SpawnRequestV2 へ再構築する（`RuntimeId::LINUX` のみ許可）。
  - 2026-03-14 時点で OCI import は **caller namespace** から解決し、`root.path` と bind mount `source` の絶対パスは reject する。
  - v3 package lane は `package_ref.ref_name` を authoritative な bundle ref とし、implicit `apps/b/<hash>.fpk` alias へ吸わない。未解決 package は fallback せず fail-closed にする。
- User + ELF は Orchestrator 内で **ELF→KEX first-run 変換 + CAS 再利用**を行い、実行は `load_kex` 経路へ統一する（`KAGIROI_KEX_CAS_BACKEND=rootfs|tmpfs`, 既定 rootfs）。
- User + PE は v0 では未対応として reject（fail-closed）。
- User direct lane（KEX/ELF/PE）は `ALLOW_UNSIGNED` を accept せず、少なくとも hash-required を要求する。unsigned posture は service/bootstrap の内製 lane に限定する。
- KEX manifest の要求 cap を **最小権限で bind**し、Gate/Lease と連動して配布・回収する。
- DisplayOS / IOOS は SpawnRequest transport V2（producer-lane shared-memory ring + doorbell）で送信し、policy/manifest 解釈は OrchestratorOS が担当する。
- **Phase 2**: 共有リング/共有cap（spawn ring/telemetry/log/net xchan v1）は OrchestratorOS が所有・初期化し、DisplayOS は grant 済み cap を map して使用する（`exo_claim` しない）。
- DisplayOS 起動時は OrchestratorOS が BootInfoLite を生成し、対象プロセスの `BOOTINFO_UVA` に `exo_memcpy` で転送する（UVA のページテーブル準備は kernel 側で行う）。非サービスは cap 配列空の最小 BootInfo を配布する。
- 仕様は `docs/specs/spawn_kex.md` を正とし、ABI 形は `abi::spawn` を source-of-truth とする。

### 2.2 2026 再設計追補（計画）
- `docs/plans/roadmap.md` の設計の原則に基づき、Orchestrator は LinuxForward を運用する制御点を担う。
  - `linux_compat_server` を起動シーケンスで常時管理（health 監視込み）
  - `exo_linux_fwd_bind/set_mask/set_mode` の既定 posture は `ForwardOnly` とするが、`linux-compat-crash` の required same-run evidence は recovery markers までとし、mode down 自体の routine 証明とは分ける
  - `0.7.0` の host-generated DisplayOS serial evidence lane は historical closeout 記録であり、現行運用では三つの compatibility alias と generator を削除済みとする。OrchestratorOS はそれらを起動・再生成・fallback しない
  - live Linux lifecycle は `execution_lifecycle.v1` の endpoint-bound offer / policy ACK / run permit / invalidation を所有し、same-run structured receipt と verifier が揃うまで acceptance を blocked に保つ
  - fallback は rollback 手段としてのみ保持し、恒常運用にしない
  - `Mixed` / `LegacyOnly` は rollback-only の予約 mode とし、ForwardOnly で起動不能・重大性能退行が確認された場合の operator action に限定する
- service registry（名前→endpoint cap）は Orchestrator 管理に統一し、BootInfoLite 配布と同一の監査トレースに載せる。
- DisplayOS 側の orchestration 制御・LinuxForward rollback 制御・相互 embed feature は段階的に剥がし、DisplayOS は orchestrator client に縮退させる。2026-03-13 時点で peer KEX 埋め込みは default から外した。DisplayOS 側の `embed-orchestrator-kex` は 2026-11-23 に削除済みで、残る `embed-display-kex` は explicit feature wiring のみ許可している。
- 2026-03-11 の最初の thin 化では、DisplayOS の health / gate enqueue / ready-to-spawn / reseed 判定を `orchestratoros::client::ClientNode` と `ClientGateRequest` 経由に切り替え、client boundary を先に固定した。
- 現在の状態はリポジトリ直下の [STATUS.md](../../../STATUS.md) に記録する。

## 3. 状態機械
- 互換 layer の global state は `ColdBoot → Identify → Mount → Runtime → Degraded/Recovery`。Transition はイベント (`StorageReady`, `IdentifyComplete(seq,status)`, `MountComplete`, `RuntimeUnlock`, `AutoscriptComplete`, `Failure`, `Recovery*`) で駆動。
- target readiness は global `Runtime` 一本ではなく、`display.core` / `display.interactive` / `wayland.control_ready` / `wayland.window_ready` などの per-service milestone で評価する。
- `0.8.0` 以降の sample/generated topology は `display.interactive` / `wayland.control_ready` / `wayland.window_ready` を first-class milestone label として使う。current runtime 判定は compatibility mapping で `Identify` / `Runtime` envelope に落とすが、release contract 上の source-of-truth は dedicated label 側に置く。
- `[ORCH] state=<next> prev=<prev> trace=0x<epoch> gate_epoch=0x<epoch> cap_epoch=0x<epoch> event=<name> ...` は人間向け診断形式である。authoritative transition は同じ identity を持つ structured event / typed receipt へ記録し、Contract VM で検証する（trace は reset ごとに epoch+1）。
- target DAG: `storage` と `display.core` は独立に立ち上がり、`display.interactive` は local shell/input が整った時点で解放し、`wayland.session` は `display.interactive + storage.mount_complete` に従って進める。`network` は `storage.mount_complete + wayland.window_ready`、`diagnostics` は `storage.mount_complete` を基準にする。すべての gate は ColdBoot では解放されない。
- ログには `gates_locked/unlocked` と backlog 合計を併記し、Identify→Runtime のフェンスと gate 解放タイミングを同一トレースで追跡する。
- Degraded/Recovery では全 gate を再ロックし backlog を保持したまま capability を失効。RecoveryComplete→ColdBoot で gate を再初期化し、Identify/Mount 前に drain されないことを保証。
- Degraded/Recovery で gate を再ロックする際は **backlog を保持したまま** dedup/TVD をリセットし、再構成後の再入力を許容する。

## 4. Gate/Backlog
- 入力/Autoscript は `release_on` 状態になるまで defer。DisplayOS shell の gate は `display.interactive` ノードにぶら下げ、sample/generated topology でも `release_on = "display.interactive"` を source-of-truth にする。current runtime では compatibility mapping を使うが、surrogate `identify` を public contract に残さない。`backlog_limit` と `dedup_token` で DoS/重複を抑止。
- Unlock 時に backlog を再生。Degraded/Recovery では gate を再ロックし、queue を再初期化。
- Lease revoke 中は gate を一時サスペンドし、**backlog を drain しない**（revoke 完了で復帰）。
- Unlock 由来の起床嵐は **TvdGateRelease**（ユーザ空間）で整形し、カーネル側 EventTx/token bucket の **上限柵**と二層で DoS とレイテンシを同時に抑える（`docs/architecture/as-is/network_ipc.md`）。

## 5. Topology/DAG
- ノード (storage/display/network/diagnostics 等) と依存 (`depends_on.state`, timeout/backoff) を TOML で宣言し、cycle/未定義をロード時に弾く。
- 公開 sample (`docs/reference/samples/topology.sample.toml`) は `display.core` / `display.interactive` / `wayland.session` を明示し、first-frame path を storage mount 非依存、shell/input path を `display.interactive`、`network` 後段を `wayland.window_ready` で表現する。runtime 判定は compatibility mapping を使うが、sample/generated topology 自体は dedicated milestone label を保持する。
- `SpawnPlanner` が priority 付き spawn_order を算出。`GateController` が node/kind ごとに gate を保持。
- 既定の source-of-truth は `gen/orch_topology.toml`。RAMFS `/orch/topology.toml` は OrchestratorOS admin surface が所有する hot reload staging 領域で、DisplayOS の periodic tick は再読込を発火しない。
- topology simulation は OrchestratorOS 側の admin surface へ移行中で、DisplayOS shell からは直接起動せず、DisplayOS 側の internal simulator も blocked path に縮退している。差分出力形式自体は `[ORCH]` と Diagnostics JSONL（`[DIAG][jsonl]`）を維持する。

## 6. Recovery / Health
- Heartbeat/FailureStage を監視し、Degraded で gate ロック → RecoveryStart/Complete で ColdBoot へ戻す。
- Capability lease を deactivate し、再 spawn 時に再配布することで資源リークを防ぐ。

## 7. Verify / CI
- source-level 回帰は OrchestratorOS の状態機械 / topology loader の unit test と boundary-policy で検出する。これは live acceptance ではない。
- live closure は same-run structured transition、topology digest、gate/cap epoch、recovery invalidation/completeness を bind する Contract VM verdict で閉じる。`execution_lifecycle.v1` は production origin と verifier が揃うまで blocked とする。

## 8. 移行メモ
- DisplayOS の storage bootstrap/backoff は orchestrator state へ統合中。既存の kernel-managed IPC queue は shared-mem+doorbell へ段階移行する。
- Topology は `xtask regen` により `gen/orch_topology.toml` として生成し、DisplayOS はその観測と既定ロードだけを担う。RAMFS `/orch/topology.toml` への更新と reload は OrchestratorOS admin surface へ集約し、DisplayOS shell / periodic tick / internal live update path では mutate/reload しない。
- gate drain は DisplayOS で観測ログのみ残し、drain dispatch owner は OrchestratorOS admin surface へ寄せる。

## 9. 追加改善ポイント（外部フィードバック反映）
- [x] ログ統合: Orchestrator の key=value ログと Runtime の span ログに共通 trace/gate/cap epoch を持たせ、因果トレースを一体化する。
- [x] Topology 生成物化: `/orch/topology.toml` を KXPS 由来の生成物としてビルド時に固定し、改竄面と実装乖離を減らす。
- [x] Capability 配布の系譜: Orchestrator の配布記録を Delegation Tree 化し、部分回収/事故調査を高速化する。

## 10. 不変条件（Invariants）
- Identify/Mount 完了まで外部入力・autoscript は gate により **必ずバッファ**され、Unlock 前に drain されない。
- Degraded/Recovery では全 gate を再ロックし backlog を保持したまま capability を失効。RecoveryComplete→ColdBoot でも backlog は保持し、Identify/Mount 前に drain されない。
- gate/backlog の解放は TVD/limit/dedup の制御下で行い、カーネル token bucket（EventTx）が未使用/無効の段階でも **単一 Unlock で起床嵐を起こさない**ことを目標とする。
- Runtime span ログと Orchestrator key=value ログは trace/gate/cap epoch を共有し、因果追跡が一体化される。

## 11. 未対応
- PE から KEX への変換はなく、利用者が起動する PE は受け付けない。Windows アプリは `docs/architecture/target/windows_personality_v2.md` の実行器で動かす。

## 12. MCP自律ループ連携（v0.2）
- Orchestrator は MCP 自律ループの **実行対象** であり、政策境界（cap/gate/recovery）は引き続き保持する。
- 自律ループは `observe -> diagnose -> propose -> approve -> verify` を想定し、承認前は非ミューテーションを既定とする。
- DiagnosticsOS RemoteOps に `obs.snapshot` / `obs.subscribe` / `diag.run` / `diag.explain` / `verify.run` を追加し、Orchestrator 状態と結合した観測・診断を可能にする。
- 観測の正規経路は `query.snapshot` / `query.delta` / `query.chunk.get`（privileged）とし、MCP bridge は `json-fragment` 再構成と `query.delta` 自動ページングを行って提供する。
- Time-Travel 観測として `query.timeline.open/pull/close`、因果候補 `query.causal.explain`、整合性再生 `query.replay.verify` を追加し、Orchestrator 変化点の追跡を可能にする。

### 12.1 Governance（ExecPlan 強制記録）
- 承認済み提案は `kagiroi.execplan.append` で **必ず ExecPlan に記録**する。
- 記録形式は `<!-- KAGIROI_EXECPLAN_RECORD v1 -->` を含む。
- 監査は `kagiroi.execplan.audit`（strict=true）で行い、漏れは fail-closed。

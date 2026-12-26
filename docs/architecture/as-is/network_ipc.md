---
doc_id: ARCH-ASIS-NETWORK-IPC
type: architecture
status: active
owner:
  - network
  - orchestrator
version: 2026-03
source_of_truth: docs
applies_to:
  - libraryOS/networkos/src/**
  - libraryOS/common/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/architecture/as-is/runtime_io.md
  - docs/runtime_io.md
validated_at:
  commit: 6a2e384412fc60f99152e0ed21b4876e41e6e82e
  ci_job: manual-docs-runtime-io-bulk-migration-2026-03-12
replaced_by: null
generated_from: null
---
# Network IPC / UDP Socket API / TVD Flow
最終更新: 2026-03-12 (JST)

## 0. この文書の目的と位置づけ
- 旧統合文書 `runtime_io.md` の UDP socket API v0/v1 と TVD Flow Governor を、現行の current canonical へ分離した文書である。
- Runtime / Proc IPC は [docs/architecture/as-is/runtime.md](runtime.md)、logging は [docs/architecture/as-is/observability.md](observability.md)、RemoteOps は [docs/architecture/as-is/remote_ops.md](remote_ops.md) を参照する。

## 1. TL;DR
- Network IPC の既定は shared-mem ring + doorbell であり、kernel は保護と多重化のみを担う。
- v1 は ring-per-client と `client_net_namespace` を前提にし、namespace/policy 判定は `libraryOS/networkos/src/net/policy.rs` の decision layer を SSOT とする。
- non-root namespace の外部ネットワーク操作は fail-closed で拒否し、UDP/TCP とも loopback のみ許可する。
- TVD Flow Governor は user-space に閉じた上位整形であり、kernel token bucket の上限柵と二層で使う。

## 2. UDP socket API v0/v1
- Server は NetworkOS、Client は DisplayOS / `linux_compat` / userprog とする。
- transport は shared-mem 上の SPSC RPC ring（request / response の 2 本）と EventTx doorbell を使う。
- namespace 境界として `client_net_namespace!=0` の外部ネットワーク操作は拒否し、loopback のみ許可する。

### 2.1 バージョンと互換
- v0: `NET_SOCK_RING_VERSION_V0 (=1)`、単一クライアント前提の共有 ring。
- v1: `NET_SOCK_RING_VERSION_V1 (=2)`、ring-per-client と `client_pid` / `client_net_namespace` を追加。
- magic / version / stride / count 不一致の ring は fail-closed で拒否する。
- ECK-S2 以降、net_socket_v1 は `libos_common::xchan2::net_socket_v1_endpoint_v2` で XChan2 V2 descriptor を提示する。descriptor は既存 wire を置換せず、`NET_SOCK_RING_MAGIC` / `NET_SOCK_RING_VERSION_V1` と trace_id / doorbell cap authority / WaitSet / lease / ring bounds / max inflight の証跡を同じ lane へ束ねる。
- generic net_socket_v1 transport は `Ready` 遷移前に XChan2 V2 descriptor を
  `validate_xchan2_endpoint_v2` で検証する。`EndpointDescriptorObserved ->
  EndpointVerified -> RingsMapped -> DoorbellsBound -> Ready` が transport readiness の
  source-of-truth である。この mechanism は RemoteOps peer identity、authorization、
  product messaging を主張しない。

### 2.2 ABI とプロトコル
- ring header の source-of-truth は `abi::net` とする。
- `NetSockRpcEntry` を request / response 両 ring で共用し、`status` / `opcode` / `errno` / `req_id` / `sock_id` / payload を持つ。
- `NetSockRpcEntry.reserved0/1/2` は trace_id の wire 保持に使い、mainline transport は `trace_id==0` の request を `EINVAL` で reject する。
- 最小 RPC は `Bind`, `Send`, `Recv`。追加で `Bind6`, `Send6`, `Recv6`, `NetCfgGetV2`, `DnsResolve6`, `TcpOpen`, `TcpOpen6` を持つ。
- `TcpOpen{,6}` の `EAGAIN/EBUSY` は再試行可能応答として扱い、timeout / reset は `ETIMEDOUT/ECONNRESET` で fail-closed に返す。

### 2.3 Readiness / notify
- response doorbell は client が作成し、publish slot を ring header に公開する。
- request doorbell は NetworkOS が作成して client に grant する。
- v1 heartbeat は response lane と別の dedicated doorbell を使う。response / heartbeat publish slot は distinct capability であることを前提とし、header restore / load で alias を検出した場合は fail-closed に止める。
- mixed recovery で片側 lane だけ live cache/event を保持している場合も例外にしない。live response と header heartbeat、live heartbeat と header response が同じ capability / event stream を指した時点で restore/load は `IOError` に倒し、heartbeat signal が response pop や corruption 判定へ再混入する状態を受理しない。
- `doorbell_ready==0` は notify 不可として扱い、poll-only へ自動降格しない。
- 特に v1 の response path は doorbell-required とし、client publish / server load / `event_query` / signal のどこかが欠けた場合に periodic polling で成功扱いへ逃がさない。
- heartbeat lane は health / recovery の補助レーンであり、response doorbell と event stream / cursor を共有しない。heartbeat signal が response pop や corruption 判定へ混入する設計を mainline に残さない。
- producer は usable な doorbell capability を load できない場合に request/response push 自体を fail-closed で reject し、best-effort notify へ逃がさない。
- producer は payload / tail / entry status を publish した後に signal が失敗した場合も success 扱いへ戻さない。rollback で整合を戻せない lane は ring header を poison し、peer が publish 済み entry を正常経路で consume できないよう fail-closed に止める。
- shared ring の `magic/version/capacity` drift、canary 汚染、non-ready entry などの response ring read 異常は corruption として fail-closed に reject し、`NotFound` / `WouldBlock` へ丸めない。
- shared ring corruption は `poll` 直呼びだけでなく `epoll_wait` などの fd 集約 wait path でも `IOError` として surface し、`TIMER0` fallback や corrupted fd の silent skip に丸めない。
- response / status は same-run typed receipt と ArtifactStream completeness report に残し、header drift や response 欠落を serial grep または serial-derived verify bundle で補完して成功扱いにしない。

### 2.3.1 RT06 の caller 接続（2026-11-13）

Kernel の既存 Linux APP_SLOT adapter は libOS の initializer を通らないため、
通知 capability の生成・委譲・公開と registered wait の機構接続をそこで行う。
既存の `req_id` / `trace_id` による応答振分けを再利用し、socket FSM は追加しない。

| caller | 応答通知 | 待機と所有者 |
|---|---|---|
| native libOS client | 自己宛て EventTx を NetworkOS に grant し、response header に公開 | 通知欠落・query 失敗は未消費のままエラーと pending cleanup |
| Linux APP_SLOT adapter | 同じ EventTx / CapTable publication custody で作成し、NetworkOS と owner の両 publication 完了後に公開 | 実際の RPC waiter が R を持つ event に購読。取消時に解除し、旧 PID generation から新 PID へ wake を渡さない |

両 backend の request consumption / response push は同じ通知検査を通る。
owner / namespace / capability / EventTx owner と target の不一致、heartbeat alias、
query failure は拒否する。APP_SLOT の番号だけで response polling を許可する分岐と
notify 不要 response API は削除した。x86_64 の EventTx observation も aarch64 と
同じ exact holder / RES custody の検証本体を使う。

応答の各 publication は EventTx に signal する。通知をまとめる処理は EventTx の
rate / burst / pending に任せる。古い応答が queue に残ったまま新しい waiter が
参加した場合も、producer 側の二重の通知抑制で wake を落とさない。
Linux caller は request 前の notification counter を保存し、正常な通知を観測
するまで応答を消費しない。購読解除と resource retirement は結果を捏造しない。
native libOS client も、通知の進行が無いときは可視の response entry を消費しない。
通知後に同じ queue 内の古い応答を取り除くことは許可するが、空 queue の観測後に
後続 entry を消費するには新たな通知を要求する。
購読は登録時の R から導出する wake 専用の観測権であり、元 cap の削除だけでは
解除しない。明示的な取消、resource retirement、PID retirement で失効する。
配送は timer IRQ でも行うため CapTable lock を再取得せず、応答の読出し時には
live capability を再検証する。cap 削除後の wake は応答成功を意味しない。

owner handoff は空 ring と既存 pending 条件を要求する。旧通知を header から外し、
NetworkOS 内の旧 capability publication を解放する。backend が新 owner を
認識する前に、その client が既に公開した正しい通知は消さない。
旧 owner の失効後に残った応答は、既存の quiescent handoff 条件と旧 owner の
一致を確認して破棄する。既に失効した通知をその破棄の前提にはしない。
破棄された entry を新 owner の RPC completion へ渡す経路は持たない。

request publication は Linux adapter の既存 registered-wait signal を使う。
native libOS client の request doorbell 公開待ち bootstrap enqueue は現 caller が
あるため保持している。この通知不要 enqueue は RT06 の正常応答・idle 復帰の証跡
に使わない（`acceptance_eligible=false`, `release_proof=false`）。撤去には native
client 初期化時に NetworkOS を通知して request doorbell の grant を受ける handshake
が必要で、response lane の欠落を polling 成功へ戻して代用しない。

実装・host tests・実ゲストの区別と受入条件は
[RT06 実装計画](../../plans/network-notification-rt06-20261113.md) に記録する。
source-symbol matrix と host test は実ゲストの request → consume → response →
resume、同一 run identity、ArtifactStream completeness の代替ではない。

### 2.4 複数クライアント / safety
- v1 は ring-per-client を採用し、cap / grant の系譜を単純化する。
- `client_net_namespace!=0` の場合、NetCfg / DHCP / DNS / TCP など外部操作は `EPERM` で拒否し、decision layer の route 判定で loopback のみ許可する。
- v1 受信配送（UDP/TCP ingest と diagnostics slot 優先配送）は root namespace (`client_net_namespace==0`) のみを対象とする。
- stale state を境界跨ぎで保持しない。mailbox / hint は best-effort で刈り取る。

### 2.5 検証
- demand paging / reclaim 併用時の期待ログは [docs/architecture/as-is/runtime.md](runtime.md) の M2 検証ゲートを参照する。

## 3. TVD Flow Governor
- TVD Flow Governor は Orchestrator backlog 解放、libxchan doorbell 発火制御、Runtime 協調点の 3 層に適用する。
- 目的は Unlock や負荷急変時の起床嵐、キュー占有の鋸歯状振動、tail latency 悪化を user-space で抑えることにある。

### 3.1 スコープ
- 対象:
  - OrchestratorOS の gate / backlog 解放
  - libxchan の doorbell 発火制御
  - WaitSet / Task 進捗点との協調
- 非対象:
  - kernel 抽象の追加
  - EventTx token bucket そのものの kernel 実装

### 3.2 設計目標
- 非振動: Unlock / 負荷急変でも鋸歯状変動を抑える。
- Exokernel 整合: 制御は user-space に閉じる。
- レイテンシ / スループット両立: 平常は追従、高負荷時は単調性を優先する。
- 既存機構整合: gate / dedup / backlog_limit / token bucket と矛盾しない。

### 3.3 コンポーネント
- `TvdGateRelease`: Unlock 時の backlog 再生を刻む。
- `DoorbellGovernor`（`libraryOS/kagiroi_rt/src/ipc.rs`）: shared-mem ring 書込みバッチと signal 発火を整形する。
- Runtime 協調: `flow_step` span ログと WaitSet 周期点で制御周期を与える。

### 3.4 ログ / Telemetry / CI
- Orchestrator は `[ORCH] gate_drain ...` を出力し、Unlock 解放の刻みを観測可能にする。
- Runtime は `op=flow_step` span を出力する。
- `unlock_storm` と `interactive_priority` を追加シナリオとして使い、Degraded / Recovery 非誘発と対話レイテンシの悪化なしを確認する。

## 4. 既存 docs との対応
- Orchestrator 側の gate / backlog 運用は [docs/architecture/as-is/orchestrator.md](orchestrator.md) を正とする。
- ABI の doorbell / EventTx 契約は [docs/specs/abi.md](../../specs/abi.md) を正とする。

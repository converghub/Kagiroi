---
doc_id: ARCH-TARGET-IPC-V2
type: design
status: draft
owner:
  - runtime
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/common/src/ipc/**
  - abi/src/**
related_tests: []
supersedes:
  - docs/design/ipc_spec_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# IPC Spec v2（Shared-Mem Ring + Doorbell + WaitSet）

最終更新: 2026-02-28 (JST)
ステータス: Draft（v2 設計規約。wire v1 を内包しつつ drift を封じる）

## 1. 目的

Kagiroi の IPC を「リング + doorbell + WaitSet」に統一し、以下を固定する。

* ring の状態機械（entry status）とメモリオーダ（Acquire/Release）
* doorbell publish / signal の規約（receiver-driven, governor）
* close/backpressure/timeout の扱い
* 観測（drop/seq/trace_id）を標準化

2026-05-07 以降の Evidence-Carrying roadmap では、この v2 原則を具体 transport 名 `xchan2` として実装へ落とす。以後 `xchan2` は本書の `shared-mem ring + receiver-driven doorbell + WaitSet + lease + trace_id + backpressure` を満たす後続 concrete lane と読み、旧 `libxchan` / `xchan v1` の弱い成功条件を primary proof に使わない。

2026-05-07 ECK-S2 では、既存 wire を壊さずに `libraryOS/kagiroi_rt/src/xchan2.rs` と `libraryOS/common/src/xchan2.rs` を xchan2 descriptor の SSOT とした。互換用 V1 は `XChan2EndpointV1` で `ring_magic` / `ring_version` / `trace_id` / `doorbell_res_id` / `waitset_mask` / `lease_res_id` を提示し、`validate_xchan2_endpoint` が `trace_id==0`、doorbell 欠落、WaitSet 欠落、lease 欠落、ring identity 欠落を fail-closed で拒否する。

2026-05-07 SYS-P1-12 では V1 互換を残したまま `XChan2EndpointV2` を追加した。V2 は `#[repr(C)]` descriptor に SHA-256 descriptor hash、doorbell capability authority (`doorbell_res_id` / `doorbell_rights` / `doorbell_mac`)、lease authority (`lease_res_id` / `lease_epoch` / `lease_expiry_tick`)、ring bounds (`ring_base_uva` / `ring_len` / `max_inflight`) を含める。`validate_xchan2_endpoint_v2` は ring identity、trace id、doorbell authority、WaitSet、lease epoch/expiry、ring bounds の欠落または `ring_base_uva + ring_len` overflow、descriptor hash mismatch を fail-closed で拒否する。`lease_expiry_tick == 0` は expiry 指定なしとして扱い、非 0 の expiry は `now_tick` 以下で失効とする。

## 2. 適用範囲

* proc_ipc / net_socket / telemetry / log / spawn_transport / LinuxForward など
* GPU service（GSP）は専用契約があるため、**共通部分（リングの原則）のみ適用**し、wire は `docs/specs/gpu_service_protocol.md` を参照。xchan2 導入時も GSP 固有 wire を置換するのではなく、doorbell / WaitSet / lease / trace_id / backpressure の共通証跡を揃える。

Concrete ECK-S2 lane descriptors:

| Lane | Descriptor entrypoint |
| --- | --- |
| proc_ipc | `kagiroi_rt::proc_ipc::xchan2_endpoint` / `libos_common::xchan2::proc_ipc_endpoint` |
| telemetry ring | `libos_common::telemetry_ring::xchan2_endpoint` |
| log ring | `libos_common::log_ring::xchan2_endpoint` |
| net_socket_v1 | `networkos::net::socket::xchan2_endpoint` / `libos_common::xchan2::net_socket_v1_endpoint` |
| spawn transport | `kagiroi_rt::spawn::xchan2_endpoint` / `libos_common::spawn_transport::xchan2_endpoint` |
| LinuxForward | `kagiroi_rt::linux_forward::xchan2_endpoint` / `libos_common::xchan2::linux_forward_endpoint` |
| StorageOS | `storageos::xchan2_endpoint` |
| GPU service | `displayos::gsp::xchan2_endpoint` |

## 3. 共通モデル

### 3.1 Ring の型

* 基本は **SPSC（Single Producer, Single Consumer）**を既定
* req/resp は “2 本の SPSC ring” として構成（req: client→server, resp: server→client）
* header は `#[repr(C)]` で固定し、**abi crate が SSoT**

### 3.2 Entry 状態機械（例）

* `status=0`: EMPTY
* `status=1`: WRITING（producer が確保）
* `status=2`: READY（consumer が読める）
* `status=3`: READING（consumer が確保）
* `status=4`: DONE（必要なら ack）
* `status=0` に戻す（再利用）

※実際の数値は各 ABI が定義する（例：`abi::ipc::ENTRY_*`）。

### 3.3 メモリオーダ（必須）

* producer: entry 書き込み → `status.store(READY, Release)`
* consumer: `status.load(Acquire)` で READY を観測後に payload を読む
* head/tail 更新も同様に Acquire/Release を守る
* **これを破る実装は未定義動作（データ破壊）**として扱う

## 4. Doorbell（EventTx）規約

### 4.1 Receiver-driven doorbell

* doorbell は **受信者が作成**し、送信者へ capability を grant する
* ring header には doorbell capability を “publish slot” として置く（`doorbell_ready` を介して公開）

### 4.2 Publish 手順（規約）

1. 受信者: `SYS_EXO_EVENT_CREATE` で EventTx を作成（target_pid=self）
2. 受信者: 送信者へ `exo_grant`（delegate）で capability を渡す
3. ring header の `doorbell_*` を書き込み、最後に `doorbell_ready.store(1, Release)`

送信者は `doorbell_ready.load(Acquire)==1` を確認後、signal を許される。

### 4.3 Signal 手順（規約）

* producer は ring に **EMPTY→READY** の遷移が発生したタイミングで signal を試みる
* 連続 push による storm を避けるため、**doorbell governor**（token bucket / threshold / max_writes）を用いる
* signal が抑制された場合も、**観測可能なカウンタ**（attempted/ok/suppressed/coalesced）を増やす

### 4.4 WaitSet との統合

* EventTx signal は kernel により `WAITSET_IPC_STOR` を立てる（現行実装準拠）
* したがって consumer は基本 `WAITSET_IPC_STOR | WAITSET_TIMER0` で待てる

  * `TIMER0` は “保険”であり、設計上の第一選択ではない

## 5. Backpressure とタイムアウト

* ring full は “WouldBlock” として扱い、producer は

  * (a) WaitSet で待つ
  * (b) 期限付きで再試行
  * (c) 上位（orchestrator）へ圧力（health/metrics）を報告
    のいずれかを選ぶ
* タイムアウトは `timeout_ns` を共通契約にし、**期限切れは Status に反映**する

## 6. Close / Reclaim / Lease

* consumer が死亡した場合、producer は永久待ちに入らないようにする

  * `proc_event` / reclaim notify / lease expiry を WaitSet と統合し、終了検知で閉じる
* ring を共有するページは lease で管理し、期限切れは `WAITSET_LEASE` で通知される（v1 契約に従う）

## 7. 観測性（v2 で必須）

* ring ごとに最低限のメトリクスを持つ：

  * push/pop 率、full 回数、signal attempted/ok/suppressed、max latency（可能なら）
* エラーは trace_id と相関可能にする（`Status.trace_id`）

## 8. 既存 docs とのマッピング

* 置換/統合

  * `docs/architecture/as-is/runtime.md` / `docs/architecture/as-is/network_ipc.md` の共通 IPC 規約部分 → 本書へ
* 参照

  * `docs/specs/spawn_kex.md`（spawn wire の固有仕様）
  * `docs/specs/gpu_service_protocol.md`（GSP 固有 wire）
  * `docs/specs/waitset_v1.md`（waitset syscall 契約）

## 9. DoD

* [x] 主要リング（proc_ipc/net_socket/spawn/telemetry/log）で同一の規約（publish/signal/order）が参照される（`log_ring` に doorbell publish/load（Acquire/Release）と push 成功後 signal 判定 API を追加して規約統一を完了。参照: `libraryOS/common/src/spawn_transport.rs`, `libraryOS/common/src/telemetry_ring.rs`, `libraryOS/linux_compat/src/net/socket/mod.rs`, `libraryOS/common/src/proc_event.rs`, `libraryOS/common/src/log_ring.rs`。検証コマンド: `cargo test -p libos_common log_ring`）
* [x] doorbell governor の共通実装が runtime に存在（参照: `libraryOS/kagiroi_rt/src/ipc.rs`, `libraryOS/common/src/xchan.rs`, `libraryOS/common/src/ipc/shm_ring.rs`）
* [x] close/backpressure/timeout の挙動がテストで固定される（`libraryOS/common/src/ipc/shm_ring.rs` の `shm_ring_close_*` / `shm_ring_backpressure_*` / `shm_ring_timeout_*` で close/backpressure/timeout 契約を固定。検証コマンド: `cargo test -p libos_common shm_ring`）

## 10. 依存関係

* `abi` の ring header/entry 定義の整理（SSoT）
* runtime の IPC 実装（kagiroi_rt::ipc）

## 11. ロールバック戦略

* wire 互換は維持しつつ、実装だけを runtime に集約する
* 問題が出た場合は governor を無効化（feature flag）し、旧経路へ戻す

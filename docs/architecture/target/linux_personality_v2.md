---
doc_id: ARCH-TARGET-LINUX-PERSONALITY-V2
type: design
status: draft
owner:
  - linux_compat
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/linux_compat/**
  - libraryOS/linux_libos/**
  - abi/src/linux_entry.rs
  - abi/src/linux_operation.rs
  - kernel/src/proc/resident_call.rs
related_tests: []
supersedes:
  - docs/design/linux_personality_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Linux Personality v2（LinuxForward + libOS）

最終更新: 2026-05-07 (JST)
ステータス: Draft

> 本文の `xtask-ci.yml` は手動でだけ起動できる workflow で、成功した実績はまだない。変更のたびに動く
> `ci.yml` は、x86_64 の Linux で `linux_compat` の L0 / L1 と event substrate の試験を実行する。
> Linux で実行した証跡が要る判定は、証跡が得られるまで typed unavailable とする。詳細は
> `docs/ops/runbooks/github-actions-posture.md` を参照する。

## 1. 目的

Linux 互換の意味論を userland personality と LinuxCompat で実現する。

* syscall 互換（最低限の L0/L1 を定義）
* FD/epoll/futex/eventfd のモデルを WaitSet に整合させる
* 互換の成熟度を残存するカーネル経路と実ゲストの検査で追う

## 2. アーキテクチャ

### 2.1 構成要素

* `linux_compat`（クライアント側 personality）

  * syscall shim（必要なら vDSO 的最適化）
  * FD テーブル・VFS・socket API の抽象
* LinuxCompat（互換サービス）

  * 保護された接続でファイルの要求と権限のある実行像の組み立てを受ける
  * StorageOS / NetworkOS と IPC し、Linux の意味論を実行する
* 目標状態のカーネルは、保護・隔離・資源多重化と接続の基本機構を受け持つ。
* Linux 対応の AArch64 では `libraryOS/linux_libos/src/image/` がアプリケーションの呼び出しを処理する。低番号の受付と資源の保護は [4.1 節](#41-eck-s3-semantic-owner-contract) の分担に従う。LinuxCompat は保護された lifecycle のハンドオフで起動する。x86_64 の LinuxCompat 束縛・照会は `ENOSYS` を返す。
* live closure の置換契約は `docs/plans/linux-process-lifecycle-transport-v1.md` の `execution_lifecycle.v1` とする。exact endpoint / generation / offer / policy ACK / run permit / invalidation を same-run structured artifact と verifier が閉じるまで、L0/L1 unit contract を live Linux support と言い換えない。

### 2.2 syscall 処理分類（設計規約）

* **K（kernel primitives）**: mmap/pgfault upcall/waitset/reservation 等、Exokernel 原語
* **U（userland native）**: FD 操作の一部、簡単な time、メモリ管理の補助等
* **F（forward）**: ファイルシステム操作の大半、ネットワーク、複雑な proc/signal 等

分類は互換レベルで管理する。

## 3. 互換レベル（v2 で固定）

* **L0（起動/基本I/O）**

  * read/write/open/close（基本）、argv/env、exit、clock_gettime の最低限
* **L1（イベント/並行）**

  * epoll（WaitSet に整合させる）、futex（WAITSET_FUTEX）、eventfd（WAITSET_EVENTFD）
* **L2（ネット/FS 拡張）**

  * socket（net_socket ring）、poll/select の拡張、mmap 周辺最適化

> 90日では L0/L1 を “仕様 + テスト + 観測” まで固定する。

### 3.1 L0/L1 syscall 契約（2026-02-28 時点）

| Level | syscall 群 | 現行経路 | 実装ステータス |
| --- | --- | --- | --- |
| L0 | `read` / `write` / `close` | forward server (`io_legacy`) 経由で `posix` へ委譲 | 実装済み（`dispatch_linux_syscall` から到達） |
| L0 | `open` / `openat` | userland native (`posix::open` + FS) / 既存 compat fallback 併用 | 部分実装（forward server 側の専用ハンドラ未導入） |
| L0 | `clock_gettime` | forward server (`process_mem`) + telemetry-derived monotonic counter | 実装済み（`CLOCK_REALTIME` / `CLOCK_MONOTONIC` の最小経路。`compat_l0_contract` で null ptr / unknown clock / timespec 書き込みを固定） |
| L1 | `epoll_create1` / `epoll_ctl` / `epoll_wait` / `epoll_pwait` | forward server (`net`) | 実装済み（ただし backend は host epoll syscall） |
| L1 | `futex` / `ppoll` / `set_robust_list` | forward server (`sync_wait`) | 実装済み（引数バリデーション + fail-closed） |
| L1 | `eventfd` / `eventfd2` | forward server (`sync_wait`) | 実装済み（arch別 NR で forward + 引数バリデーション。backend は host syscall） |

### 3.2 互換レベル matrix と gate

| Level | 主系 gate | 補助 gate | 目的 |
| --- | --- | --- | --- |
| L0 | `out/broker/bin/kagiroi-broker --scope linux-compat-l0 --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p linux_compat --features linux-compat-server --test compat_l0_contract` | なし。旧 host-generated serial job は retired | 基本 I/O と ForwardOnly 既定の unit contract drift を監視する。live support proof ではない |
| L1 | `out/broker/bin/kagiroi-broker --scope linux-compat-l1 --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p linux_compat --features linux-compat-server --test compat_l1_contract` | なし。`execution_lifecycle.v1` production origin は未完了 | epoll/futex/eventfd/robust-list の invalid input unit contract を固定する。live support proof ではない |

### 3.3 cross-runtime spawn matrix

| Runtime | 入口 | 期待 gate |
| --- | --- | --- |
| Kagiroi-native | `hello_world` / `busy_loop` / `yield_ping` | `out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo run --package xtask -- build-all` |
| Linux personality | `SpawnRequestV3` + `execution_lifecycle.v1` endpoint | structured lifecycle verifier 未完成のため blocked |
| Windows personality | `win_hello` + `windows_compat` API subset | `out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo run --package xtask -- build-all` と `out/broker/bin/kagiroi-broker --scope windows-compat --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p windows_compat` |

## 4. FD/epoll モデル（WaitSet との整合）

* FD は Kagiroi の resource（ResId + cap）へマップする
* epoll は “WaitSet bit + userland キュー”で実現し、busy poll を避ける
* futex/eventfd は WaitSet ビットを用いた wake を行う（v1 に存在するビットを personality が使えるようにする）

### 4.1 ECK-S3 semantic owner contract

`libraryOS/linux_compat/src/personality.rs` の `LINUX_PERSONALITY_BURNDOWN_V1` は移設先を定義する。目標は Linux の動作を user-space personality が決め、Kernel が Wait / Event / Page / Cap を提供する構成である。

通常構成の AArch64 は低番号の Linux 受付を組み込まない。x86_64 は read、write、mmap など9つの番号に簡単な処理を持つだけで、アプリケーションの呼び出しを libOS へ渡す経路はない。Linux 対応を有効にした AArch64 では、アプリケーションが使う規約を `libraryOS/linux_libos/src/image/` で処理する。低番号を再発行する場合は `abi/src/linux_entry.rs` と `abi/src/linux_operation.rs` が要求の形式を定める。`kernel/src/arch/aarch64/syscall/trap_entry.rs` と `kernel/src/proc/resident_call.rs` は実行中のタスクとアドレス空間を確定し、資源の所有者に操作を渡す。予約サービスにはこの経路を許可しない。

| Linux の操作 | 番号 | 利用側と Kernel の分担 |
| --- | --- | --- |
| eventfd2、epoll_create1 / ctl / pwait | 19、20–22 | `eventfd.rs` と `epoll.rs` が記述子とイベントを管理し、Kernel は通知と待機登録を保持する |
| inotify_init1 / add_watch / rm_watch | 26–28 | `inotify.rs` が番号を受け持ち、LinuxCompat の `server/watch.rs` が監視の表と出来事を持つ。Kernel はチャネルで運ぶだけで、中身を読まない |
| ppoll | 73 | `epoll.rs` が結果と期限を扱い、`sched/wait_request.rs` が本人の待機対象を検証する |
| futex | 98 | `futex.rs` が操作を選び、`sched/futex_operation.rs` が現在のアドレスに対する待機・起床・移動を行う |
| mmap | 222 | libOS が配置を選び、`memory/descriptor_mapping.rs` が記述子の裏付けと写像変更の権限を照合する |

`xtask check boundary-policy` は `kernel/src/compat` と `kernel/src/compat.rs` の再導入を拒否する。履歴値は `a9a25dbc9` の53ファイル、64,345行で、現在の目標は0行である。低番号の受付など、移設後も必要な処理は別途、`xtask/support/boundary-policy/release_budgets.yaml` の `ownership_reviews` で照合する。審査記録はソースのダイジェスト、Kernel が保持する事実、libOS の方針を決める関数、回帰試験を結び付ける。履歴上のファイルの退役は実際の消滅を確かめる。ソースの照合だけで実ゲストの動作は判定しない。

### 4.2 ECK-A5 ForeignBoundaryOS contract

ECK-A5 では Linux syscall 境界の C ABI / guest pointer / shared-memory view を `libos_common::foreign_boundary` に固定する。Linux personality は `ForeignAbiKind::LinuxSyscall` と `BorrowCapturePolicyV1::borrow_only` を使い、copy-free view は `BORROW_* + SHARED_VIEW + COPY_FREE` のときだけ成立する。`CAPTURE`、`trace_id=0`、未整列/overflow guest pointer は `ForeignBoundaryError` で fail-closed にする。

成功時は `kagiroi.foreign_call_receipt.v1` receipt が `call_id`、`trace_id`、guest addr/len、policy flags、status を bind し、LinuxForward / L0/L1 tests の補助証跡として扱う。Kernel はこの receipt を解釈しない。

## 5. LinuxForward 運用規約

* mode:

  * LegacyOnly: rollback-only の予約 mode。既存 kernel compat 優先で mode down 時だけ使う
  * Mixed: rollback-only の予約 mode。可能なものは forward、失敗は fallback するが常用 path には含めない
  * ForwardOnly: forward を主系にしつつ、現行移行段階では audited residual legacy passthrough allowlist を伴う
* Orchestrator が mode/mask を制御し、`LinuxForwardStateV1` を監視する。`0.7.0` の required same-run evidence は recovery markers までであり、mode down 自体の routine rollback 証明と quantified fallback KPI は `0.10.0` 以降へ carry-over である

## 6. テスト戦略（互換の DoD）

* syscall 単体：golden tests（errno/retval/side-effect）
* 統合：busybox 的ユーティリティのサンプル
* E2E：ネット（UDP）、ファイル（読み書き）、epoll/futex の競合
* フォールバック率: `Mixed` / `LegacyOnly` の quantified KPI は rollback-only carry-over として `0.10.0` 以降で扱い、`0.7.0` required evidence には含めない

## 7. 既存 docs とのマッピング

* 置換/補完

  * `docs/architecture/as-is/architecture.md` の personality 方針 → 本書で “互換レベル/DoD” まで落とす
* 参照

  * `abi/src/linux_forward.rs`（wire）
  * `docs/architecture/as-is/runtime.md` / `docs/architecture/as-is/network_ipc.md`（net/fs の IPC 背景）
  * `docs/specs/waitset_v1.md`（waitset 契約）

## 8. DoD

* [x] L0/L1 の対象 syscall が明文化され、forward/native の分類がある
* [x] epoll/futex/eventfd が WaitSet ビットで待てる設計と forward 経路を定義済み（`epoll/futex/eventfd` は forward server 到達を実装。`epoll/futex` は現状 host syscall backend のため WaitSet native backend 置換は継続課題）
* [x] futex、epoll、eventfd、ppoll、mmap の移設先を `LINUX_PERSONALITY_BURNDOWN_V1` に記録した。
* [ ] Dawn の既定ゲストで各実装をユーザー層に移し、対応する旧経路の使用がゼロであることを同一実行で検証する。
* [x] Orchestrator が LinuxForward mode を制御し、rollback 条件がある（`docs/architecture/as-is/orchestrator.md` / `docs/ops/runbooks/ops.md` の mode 段階適用と rollback 手順に同期）
* [x] L0/L1 unit contract は local broker gate で実行できる。retained workflow 定義は current execution や live support evidence として扱わない
* [x] `kernel-linux-personality-disabled` の build/test drift probe 定義は残るが、current execution は local broker gate に限定し、runtime semantics や `execution_lifecycle.v1` production origin の証明と混同しない

## 9. 依存関係

* `abi::waitset` のビット（FUTEX/EVENTFD）を personality が利用できるよう runtime 側整備
* net_socket ring の安定運用（NetworkOS）
* StorageOS の最小 VFS API

## 10. ロールバック戦略

* mode を下げる（ForwardOnly→Mixed→LegacyOnly）
* 新しい epoll/futex 実装は feature flag で段階導入

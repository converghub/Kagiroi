---
doc_id: ARCH-TARGET-RUNTIME-V2
type: design
status: draft
owner:
  - runtime
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
related_tests: []
supersedes:
  - docs/design/runtime_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Kagiroi Runtime v2（kagiroi_rt）

最終更新: 2026-03-13 (JST)
ステータス: Draft

## 1. 目的

`libraryOS/common` に集中している “低レベル共通部” を **runtime として分離**し、以下を実現する。

* ABI drift を封じる（型/定数は abi 由来）
* IPC/WaitSet/doorbell を共通化し、サービスごとの再実装を禁止
* “非ブロッキング実行”を型とランナーで強制（PermitRunner を正式導入）
* 観測性（trace_id + status + logs + telemetry）を共通化
* service crate が `linux_compat` を下位基盤として抱え込まないよう、exo-facing substrate を runtime 側へ集約する

### 1.1 実装同期注記（As-Is）
* `kagiroi_rt` は `cap/ipc/sys/trace/waitset/permit/task/obs/proc_ipc/spawn` の最小受け皿を持つ。`task` / `proc_ipc` / `spawn` は runtime 側実装へ移し、`libraryOS/common/src/{task,proc_ipc,spawn_transport}.rs` は facade に縮退した。
* 実運用の `task_permit.rs` / `ipc/shm_ring.rs` は依然として `libraryOS/common` に残るが、`permit/proc_ipc/spawn/ipc` の runtime substrate は先行実装済み。
* `Status/trace_id` は型提供だけでなく、`process::getpid` の width error と `wait/cooperate` の traced fallback にも反映済み。主要 IPC wire のうち `net` 伝搬はなお未収束。
* `trace::root_span` / `trace::child_span` の root-child 伝搬は単体テストで固定済み（parent trace 未設定時の再採番を含む）。
* `windows_compat` の syscall 経路は `kagiroi_rt::sys::{syscall1,syscall3}` に切替済み（自前 `raw_syscall*` / `errno_translate` を撤去）。
* service crate からの `linux_compat` 直接依存は解消済みで、残る直接依存は `kagiroi_compat_rt` の compatibility facade に限定される。

## 1.2 Guardrails

* `libraryOS/common` には新しい低レベル runtime API を追加しない。必要な機構は `kagiroi_rt` へ入れ、`common` は compatibility facade に縮退させる。
* service crate から `linux_compat` への新規直接依存を禁止する。必要な exo-facing substrate は `kagiroi_rt` または専用の薄い service substrate 経由で提供する。
* `task` / `permit` / `obs` の移設は P0 であり、trace/status/waitset と別扱いにして先送りしない。

## 2. 提供する API（実装単位）

### 2.1 クレート構成（提案）

* `kagiroi_rt`（no_std）

  * `sys`：raw_syscall（arch別）/ errno→Status 変換 / ABI query
  * `cap`：CapToken/Rights/ResId の操作、grant/publish 補助
  * `waitset`：WaitSetFlags、wait/timeout/cancel
  * `ipc`：shared-mem ring（SPSC + req/resp）/ doorbell governor / close semantics
  * `task`：Poll/WaitSet combinators（現行 `task.rs` を移設）
  * `permit`：PermitRunner（現行 `task_permit.rs` を正式化）
  * `trace`：trace_id/span_id の生成・伝搬（no_std）
  * `obs`：log/telemetry/perf への最低限の emit API（リングに書くだけ）

> 初期（90日）では、まず `sys/cap/waitset/ipc/trace` を確立し、FS など高級抽象は残す。

### 2.2 代表 API（シグネチャ例）

```rust
// Status は errno/i32 と trace_id を持ち、retryable 等のフラグを持つ
pub struct Status { pub errno: i32, pub flags: u32, pub trace_id: u64 }

pub type RtResult<T> = core::result::Result<T, Status>;

pub fn wait(mask: WaitSetFlags, timeout_ns: u64) -> RtResult<WaitSetFlags>;

pub struct Ring<T> { /* header + entries + doorbell */ }
impl<T> Ring<T> {
  pub fn try_push(&self, v: &T) -> RtResult<()>;
  pub fn try_pop(&self, out: &mut T) -> RtResult<bool>;
  pub fn signal_if_needed(&self) -> RtResult<()>;
}
```

## 3. WaitSet v2 の位置づけ（重要：docs の表現を統一）

* **WaitSet v1 は “ブロッキング機構”**である（`SYS_EXO_WAITSET_WAIT` は HLT 等で停止する）
* “hint” は「待つ対象ビット集合」であり、**登録機構（複数 doorbell ハンドル登録）ではない**
* FUTEX/EVENTFD など将来ビットは `abi::waitset` に存在するため、runtime はビットを欠落させない

### 3.2 object-centric emulation layer（As-Is）

* `kagiroi_rt::waitset::WaitMux` / `kagiroi_rt::event::EventPoller` を追加し、`WaitObjectClassV1` 単位で object-centric な ready/cancel を扱えるようにした。
* 現段階では kernel へ新しい primitive を増やさず、`WaitObjectClassV1::waitset_hint()` を使って既存 `WaitSetFlags` 上へエミュレートする。
* cancel は fail-closed で signal より優先し、doorbell storm は object ごとに coalesce して 1 件の ready record に束ねる。
* ready object が残っている間は `wait_hint()` が `NONE` を返すため、lost wakeup を userland 側で避けられる。
* round-robin で ready object を回収するため、mixed workload でも特定 object が取りこぼされにくい。

### 3.1 キャンセルと nohang

* `WAITSET_CANCEL` は userland の内部通知専用（wait_any には渡さない）
* nohang は runtime API のフラグで表現し、PermitRunner が境界を踏む規約を守る

## 4. IPC の共通化

* `docs/architecture/target/ipc_spec_v2.md` を唯一の設計規約とし、runtime 実装はそれに従う
* doorbell（EventTx）周りは governor を共通化し、**signal storm を防ぐ**

## 5. Task モデル（v0.8 → v0.9 PermitRunner）

* 現行 `Poll<T> = Ready | Pending(WaitSet)` を維持しつつ、
* “待ちを必ず boundary 越えさせる”ために PermitRunner（`Permit`/`Pending`/`Driver`）を正式採用する

  * Task から `wait()` を直接呼ぶことを禁止し、`Pending` を返す

## 6. エラー伝搬（Status/trace_id）

* すべての runtime API は `RtResult<T>` を返す
* `Status.trace_id` は **ログ/telemetry の相関キー**として必須
* 既存 ABI（ring の `errno`）は維持しつつ、v2 では “拡張ヘッダ/拡張レスポンス”で trace_id を段階導入する

## 7. 既存 docs とのマッピング

* 置換/統合

  * `docs/architecture/as-is/runtime.md` / `docs/architecture/as-is/network_ipc.md` の「Task/WaitSet/doorbell/IPC 共通規約」→ 本書 + `ipc_spec_v2`
* 参照

  * `docs/specs/waitset_v1.md`（v1 syscall 契約）
  * `docs/specs/perf_protocol_v1.md`（性能計測の運用）

## 8. DoD

* [x] `abi` 由来の型（CapToken/ResId/WaitSetFlags）を使用し、重複定義がない（ref: `libraryOS/kagiroi_rt/src/cap.rs`, `libraryOS/kagiroi_rt/src/waitset.rs`）
* [x] IPC/WaitSet API が no_std で単体テスト可能（ref: `libraryOS/kagiroi_rt/src/ipc.rs`, `libraryOS/kagiroi_rt/src/waitset.rs`, `libraryOS/kagiroi_rt/tests/no_std_compile_harness.rs`, `libraryOS/kagiroi_rt/tests/no_std_harness/src/lib.rs`; test: `cargo test -p kagiroi_rt --test no_std_compile_harness`, `cargo check --manifest-path libraryOS/kagiroi_rt/tests/no_std_harness/Cargo.toml --no-default-features`）
* [x] PermitRunner により “待ちが直接呼べない”パスが主要箇所で成立（ref: `libraryOS/kagiroi_rt/src/permit.rs`, `libraryOS/common/src/task_permit.rs`; test: `cargo test -p kagiroi_rt`, `cargo test -p libos_common task_permit`）
* [x] trace context（root_span / child_span）の root-child 伝搬を単体テストで検証済み（ref: `libraryOS/kagiroi_rt/src/trace.rs`; test: `cargo test -p kagiroi_rt`)
* [x] 共通ログ/telemetry に trace_id を付与できる（ref: `libraryOS/common/src/telemetry_ring.rs`; test: `cargo test -p libos_common telemetry`）。旧 DiagnosticsOS RemoteOps send queue は transport security floor への切替で削除済み。

## 9. 依存関係

* `abi` の型集約
* `xtask` のテスト/CI 連携（qemu E2E の最小化）

## 10. ロールバック戦略

* `libraryOS/common` 側に旧 API を残し、呼び出し先を `kagiroi_rt` に段階切替
* 失敗時は feature flag で旧 API に戻す（ワイヤ互換は維持）

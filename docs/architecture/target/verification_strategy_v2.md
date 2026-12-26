---
doc_id: ARCH-TARGET-VERIFICATION-V2
type: design
status: draft
owner:
  - xtask
version: v2
source_of_truth: docs
applies_to:
  - xtask/src/**
  - tests/**
related_tests: []
supersedes:
  - docs/design/verification_strategy_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Verification Strategy v2（Tests / Perf / Fault Injection）

最終更新: 2026-02-28 (JST)
ステータス: Draft

> 本文の `CI`、`nightly`、workflow の job は設計時の想定を示す。いま GitHub で変更のたびに動く検査は
> `ci.yml` の1本だけで、ほかの2本は手動でだけ起動できる。残りの検査は手元で実行する。内容と制限は
> `docs/ops/runbooks/github-actions-posture.md` にある。チェック欄は試験と配線があることだけを示し、
> 遠隔の job が動いたことは示さない。

## 1. 目的

* v2 設計の導入が “壊れないこと”を機械的に保証する
* 互換（Linux/Win）を “テスト可能な契約”に落とす
* 性能 regressions を再現可能に捕まえる

## 2. テストピラミッド

### 2.1 Unit

* abi layout: size/align/offset（CapToken/ResId/ring headers 等）
* runtime: ring 状態機械、doorbell governor、WaitSet flags の欠落検出
* LinuxForward: request/response 構造体のサイズ/バージョン
* syscall parity: `abi/src/syscall.rs` と arch dispatch（x86_64/aarch64）の差分検出

### 2.2 Integration（サービス単位）

* net_socket ring: bind/send/recv（NetworkOS と client）
* spawn_transport: req/resp の往復、error handling
* diagnostics: log ring を読み、保存する

### 2.3 E2E（QEMU）

* boot → orchestrator → display 起動
* spawn → app 実行（KEX）
* net: UDP demo（hostfwd を使う）
* linux: L0 シナリオ（簡単な I/O）
* win: W0 シナリオ（win_hello）
* arch parity: WaitSet snapshot/grant influence/storage legacy の arch 差がないこと

## 3. 性能検証（perf_protocol_v1）

* 変更前後の比較を必ず 3 runs で取る（CPU/IPC は中央値+p90、UI frame は p95）
* CI の常時実行は重いので、nightly か merge gate（重要 PR のみ）で運用
* 2026-03-13 時点の blessed lane は `xtask test --lane core|service|fullstack|semantic-pr|semantic-nightly` とし、semantic hotspot は PR と nightly で分離して回す
* ECK-B2 spec-boundary oracle:
  * `tests/property/tests/boundary_oracles.rs` は CapTokenV3 / Commit witness kind / xchan2 descriptor / Spawn KEX request / LinuxForward mode / GPU DMA witness / Storage recovery precondition を valid/invalid pair で fuzz し、acceptance と rejection を同じ property で分離する

## 4. 障害注入（最低限）

* doorbell storm（signal 連打）→ governor が抑制し、観測できる
* lease expiry → WAITSET_LEASE で通知され、クリーンアップが走る
* linux_compat_server crash → Orchestrator が rollback（mode down）/再起動

## 5. 受け入れ基準（DoD）

* [x] ABI/型の layout が CI で固定される
* [x] 主要 E2E が green（boot/spawn/net/log）
* [x] 互換（Linux L0, Win W0）にテストがあり、回帰が捕まる（参照: `.github/workflows/xtask-ci.yml` の `Linux compat L0 contract (CI gate)` / `linux-personality-evidence-aarch64`）
* [x] blessed lane (`core/service/fullstack`) と semantic lane (`semantic-pr` / `semantic-nightly`) が `xtask test --lane ...` と CI job で再現可能
* [x] fault injection 3 本が自動化される

## 6. 依存関係

* QEMU 実行環境（ops 手順）
* xtask のログ回収（`xtask logs locate` など）
* diagnostics 保存の実装

## 7. ロールバック戦略

* テスト追加は後方互換で導入
* failing が出た場合も feature flag や互換 fallback で旧経路を残さない（AGENTS.md の Pre-Maturity Legacy Policy）。一次証跡で回帰を確認した場合だけ `docs/ops/runbooks/rollback-runbook.md` に従って `git revert` で戻し、原因切り分けを優先する

## 8. 既存 docs とのマッピング

* `docs/specs/perf_protocol_v1.md` を本書の下位規約として参照
* `docs/ops/runbooks/ops.md` の “実行環境固定”をテスト実行基準へ反映

## 9. 確かめるコマンド

1. ABI の配置: `cargo test -p abi cap_token_layout_is_stable`、`cargo test -p abi c_layout_sizes_are_expected`
2. Linux と Windows の互換: `cargo test -p linux_compat --features linux-compat-server --test compat_l0_contract`、`cargo test -p windows_compat`

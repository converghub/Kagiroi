---
doc_id: PLAN-ROADMAP
type: plan
status: active
owner:
  - architecture
version: 2026-12
source_of_truth: docs
applies_to:
  - docs/**
  - xtask/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/roadmap.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# 版の区切り方と 1.0 の条件

この文書は、版をいつ上げるか、`1.0.0` に何を求めるか、設計で守る原則を定めます。何を作るかは[開発方針とロードマップ](exokernel-evolution-2026-09-05/exokernel-roadmap.md)に、いま動くものはリポジトリ直下の [STATUS.md](../../STATUS.md) にあります。

製品版は `0.0.x` です。番号の種類と付け方は[製品版の番号の付け方](releases/product-versioning-policy.md)で決めています。

## 1. 設計の原則

1. カーネルは、資源の保護、分離、多重化と、そのための最小の機構だけを持つ。これは目標で、いまの差は[全体設計の A1.6.2](../architecture/as-is/architecture.md#a162-いまカーネルにあるもの)にあります。
2. 通信の形式とシステムコールの ABI は `abi` クレートだけで定義する。
3. Linux と Windows の互換層は、カーネルの外で完結させる。
4. プロセス間通信の型、エラー、観測の形式をそろえる。
5. 検査に失敗したら拒否する。開発用に条件を緩める場合は、黙って切り替えず、設定に明示する。

構造の方針は次のとおりです。

- 層は、カーネル、Runtime（`kagiroi_rt`）、基本サービス、互換層、アプリの順に重ねる。
- capability の形式は `abi::capability::CapToken`、資源 ID は `u32` とし、別の型を定義しない。
- 共有リングの先頭は `abi::ipc::IpcRingHeaderV1` にそろえる。通知は EventTx の capability と `kagiroi_rt::ipc::DoorbellGovernor` を通す。
- 名前空間の割り当ては Orchestrator が行う。各サービスは独自に発行しない。
- エラーは `kagiroi_rt::sys::Status { errno, flags, trace_id }` で返し、`trace_id` をログと計測まで引き継ぐ。

## 2. 版を上げる条件

作業量では版を上げません。次のどれかが変わったときに、`0.x` を一つ進めます。

- 既定の動作が変わる。例: これまで選択式だった厳しい検査が標準になる。
- 責任を持つ部品が変わる。例: 保存領域の管理が DisplayOS から StorageOS へ移る。
- 新しい使い方を支えられるようになる。例: デスクトップを日常的に操作できる。
- リリースの手順が定着する。例: 段階的な公開と巻き戻しを毎回同じ手順で行える。

不具合の修正、契約を変えない整理、同じ用途の中での性能改善は、パッチ版で扱います。文書だけの変更と、既定では無効の試作は版を変えません。

版を上げるときは、変わったこと、新しい既定の動作、使えなくなったもの、確認の方法、巻き戻しの方法をリリースノートに書きます。

## 3. `1.0.0` の条件

すべての機能がそろうことではなく、標準の使い方の中に暫定の抜け道が残っていないことを条件とします。

- **境界**: カーネルに上位の方針が戻っていない。Linux 互換をカーネルから外した構成が標準になる。サービスが `linux_compat` を直接使わない。サービスの起動と資源の配布は Orchestrator が一元的に行う。
- **権限**: 利用者が起動するプログラムと遠隔操作に、名前空間、内容の検証、隔離の設定、発行済みのセッションを必ず求める。条件を緩めた経路は起動処理と開発用に限る。
- **通信と観測**: `trace_id`、`Status`、待機の形式のずれを自動の検査で防ぐ。障害の原因を構造化した記録からたどれる。
- **対応範囲**: Linux と Windows の互換の程度を文書に明記する。Windows を試験段階のままにするなら、そのことも書く。デスクトップと画面なしのサービスの両方に受入の条件がある。
- **リリース**: 段階的な公開、昇格、巻き戻しを、続けて複数回、同じ手順で行えている。

## 4. `1.0.0` までに約束しないもの

次は研究の段階です。`1.0.0` の条件には入れません。

- WASI と K-WasmRT を標準の実行環境にすること
- スケジューラの ABI を外部へ公開すること
- OS が自分の構成を自動で採用すること

長期の構想は[Future OS](../architecture/target/future_os_v1.md)と[常駐する AI の設計](../architecture/target/resident_intelligence_v1.md)にあります。

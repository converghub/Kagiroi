---
doc_id: PLAN-RELEASE-PRODUCT-VERSIONING-POLICY
type: plan
status: active
owner:
  - architecture
  - release
version: v1
source_of_truth: docs/plans/releases/product-versioning-policy.md
applies_to:
  - Cargo.toml
  - package.json
  - package-lock.json
  - Cargo.lock
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending-product-version-correction
  ci_job: pending-doc-governance
replaced_by: null
generated_from: null
---

# 製品版の番号の付け方

Kagiroi には、製品版、部品ごとの版、機能の段階、過去の release line という性質の違う番号がある。
混ざらないように、番号の種類ごとに正本と検査を分ける。

## 1. 今の製品版

製品版は `0.0.x` である。公開前の開発リポジトリで作った Release `Kagiroi 3.0.0`（tag `v3.0.0`）は、内部の機能段階の番号を製品版として使った誤りで、
中身は `0.0.3` に当たる。その tag と Release は開発リポジトリに履歴として残し、付け替えも削除もしない。
数値の大きさでは `0.0.4` が `3.0.0` より小さいが、`0.0.x` が正しい系列である。

## 2. 検証を続ける版

`0.9.0`〜`3.0.0` の検証は 2026-12-24 に終えた。その版の検証に使ったコマンドと文書は今の版に含まれない。
tag `v0.2.0`〜`v1.1.0` と `v3.0.0` も、公開前の開発リポジトリに残る。`3.1.0`〜`4.0.0` の検証は 2026-12-25 に終えた。いま検査するのは、製品の番号の照合（§5）だけである。

## 3. 番号の種類と正本

| 種類 | 正本 | 例 | 扱い |
| --- | --- | --- | --- |
| 製品版 | `Cargo.toml` の `[workspace.package].version` | `0.0.4` | §3.1 の値をそろえる。tag は `v<製品版>` |
| 部品の版 | 各 crate の `[package].version` | `0.1.0`、`0.20.0` | 製品版とは別。製品版に合わせて変えない |
| 機能段階 ID | `Cargo.toml` の `active_milestone_id` | `poi-m3.0`、`autogenesis-m3.1` | §4 の形で書く。製品版と同じ形にはしない |
| 過去の release line | 公開前の開発リポジトリの tag | `v0.2.0`〜`v1.1.0`、`v3.0.0` | 履歴の識別子。製品版として読まない |
| schema と ABI の版 | 各 schema 名、`abi/src/version.rs` | `state.snapshot.v1` | 製品版とは別。ABI の現在値は `abi/src/version.rs` を見る |
| 構想の番号 | `docs/goal.md` の frontmatter | `major_epoch` | 製品版でも段階 ID でもない |

`active_track` や `active_milestone_id` は、機能が完成したことを表さない。

### 3.1 製品版の同期集合

`[workspace.package].version` を変えたときは、次をすべて同じ値にする。

- `package.json` の `version`
- `package-lock.json` の root `version` と `packages[""].version`（`node_modules` 以下は対象外）
- `[workspace].members` のうち `version.workspace = true` で継承する全 crate（固定の数
  ではなく manifest から決まる集合。製品版の更新に member manifest の編集は不要）
- 継承 crate を含む Cargo.lock 2 つ: root の `Cargo.lock` と
  `libraryOS/kagiroi_rt/tests/no_std_harness/Cargo.lock`。
  正規の `cargo update`（broker 経由）で再解決し、第三者依存の解決が変わっていないことを
  diff で確認する。

strict_boundary_worker の独立 lock、および版を継承しない crate は同期集合に含めない。

## 4. 機能段階 ID の契約

文法は `<track>-m<major>.<minor>` とする。

- `<track>` は `[a-z][a-z0-9]*` を `-` でつないだもの。
- `<major>` / `<minor>` は先頭 0 のない 10 進数（`0` は可）。
- 文字列全体のどこにも `数字.数字.数字` を含まない。文法上 `.` は 1 個しか現れないが、
  semver 形の拒否は独立した検査として持つ。

### 4.1 以前の表記

POI `3.0.0` は `poi-m3.0`、Autogenesis `3.1.0` は `autogenesis-m3.1` と書く。`product_epoch = "v3"` は廃止した。

## 5. 検査

`npm run check:identity` で調べる。
[日常の検査](../../../scripts/kagiroi_check_identity.py)は次を確かめる。`npm test` では、この検査の後に
[検査自体の試験](../../../scripts/tests/kagiroi_check_identity_test.py)と[同梱物の照合](../../../scripts/tests/kagiroi_source_attribution_test.py)も動く。

- 製品版が `X.Y.Z` の形で、`package.json`、`package-lock.json`、2つの `Cargo.lock` と一致すること
- `active_milestone_id` が §4 の形であること
- 廃止した `product_epoch` と `active_milestone` が残っていないこと
- npm の package 名、toolchain の固定、`active_track` が決めた値であること

この検査の成功は、機能が動くことの証明ではない。

## 6. この文書が主張しないこと

製品版を付けても、機能の検証や受入の状態は変わらない。番号の照合が通ることは、番号と tag がそろっていることだけを示す。

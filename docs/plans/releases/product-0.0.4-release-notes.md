---
doc_id: PLAN-RELEASE-PRODUCT-0-0-4-RELEASE-NOTES
type: plan
status: active
owner:
  - release
version: product-0.0.4
source_of_truth: docs/plans/releases/product-0.0.4-release-notes.md
applies_to:
  - Cargo.toml
  - package.json
  - docs/plans/releases/product-versioning-policy.md
related_tests: []
supersedes: []
validated_at:
  commit: pending-product-0.0.4-integration
  ci_job: pending-doc-governance
replaced_by: null
generated_from: null
---

# Kagiroi 0.0.4 リリースノート（案）

この文書は案である。tag `v0.0.4` と GitHub Release はまだない。番号の決め方は[製品版の番号の付け方](product-versioning-policy.md)に従う。

## 位置づけ

- 0.0.4 は、番号を訂正した製品系列 `0.0.x` の版である。公開前の開発リポジトリで作った Release `Kagiroi 3.0.0` は 0.0.3 に当たる。
- 同じく公開前の `0.3.0`、`0.4.0`（tag `v0.3.0`、`v0.4.0`）とは別のものである。
- 何が動いて何が動かないかは、リポジトリ直下の [STATUS.md](../../../STATUS.md) にまとめる。

## 番号の扱いの変更

- 製品版の正本を `Cargo.toml` の `[workspace.package].version` にし、`package.json`、`package-lock.json`、2つの `Cargo.lock` を同じ値にそろえた。`npm test` が一致を確かめる。
- 機能の段階は `autogenesis-m3.1` のような ID で表し、製品版と区別した。
- MCP bridge の `serverInfo.version` は、crate の版を返す。

## 含まないもの

- 配布用のバイナリは用意していない。
- 番号の照合が通ることは、機能が受け入れられたことを示さない。

## 発行時の確認

tag と Release は、公開するリポジトリの `main` のコミットに付ける。全体の順序は[版を出す手順](../../ops/runbooks/release-publication.md#版を出す)に従う。

`npm test` で、製品版の番号がそろっていることを確かめる。

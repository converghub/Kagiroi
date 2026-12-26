---
doc_id: DOCS-REFERENCE-CATEGORY
type: category
status: active
owner:
  - docs
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/reference/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Reference

- [用語集](glossary.md): コード、検査の出力、設計資料によく出てくる言葉
- `generated/`: コードから生成した参照表。[ABI の参照表](generated/abi-docs.md)がここにあります
- `samples/`: 構成ファイルのサンプル
- `traceability/`: 文書の索引、検査と文書の対応表、変更の影響範囲を決める表
- `research-ledger/`: 参考にした研究の一覧

`generated/` のファイルと `traceability/` の `doc-index.generated.yaml`、`traceability-matrix.md`、`interface-governance-matrix.md` は直接編集しません。`xtask docgen` で作り直します。手順は [Workflow Gates](../ops/runbooks/workflow-gates.md) にあります。

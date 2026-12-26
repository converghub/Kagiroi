---
doc_id: DOCS-PLANS-RELEASES-CATEGORY
type: category
status: active
owner:
  - docs
  - xtask
version: 2026-12
source_of_truth: docs/plans/releases/README.md
applies_to:
  - docs/plans/releases/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: not-run
replaced_by: null
generated_from: null
---
# 版と段階の記録

**`0.3.0`〜`0.8.2` は製品の版ではありません。** 公開前の開発で使った段階の番号です。製品の版は `0.0.4` のような番号で、[製品版の番号の付け方](product-versioning-policy.md)に従います。

*The numbers 0.3.0 to 0.8.2 in this folder are names of development stages used before publication, not product versions. The product version is 0.0.4.*

| ファイル | 中身 |
| --- | --- |
| [product-versioning-policy.md](product-versioning-policy.md) | 製品の版の付け方と、残っている番号の種類 |
| [product-0.0.4-release-notes.md](product-0.0.4-release-notes.md) | 0.0.4 の変更点 |
| `0.3.0`〜`0.8.2` | 当時の段階で決めた境界と制約。`xtask check boundary-policy` がいまも読む |

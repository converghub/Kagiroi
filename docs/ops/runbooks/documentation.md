---
doc_id: OPS-RUNBOOK-DOCUMENTATION
type: runbook
status: active
title: 文書の追加と検査
owner:
  - docs
  - devex
version: 2026-12-26
source_of_truth: docs/ops/runbooks/documentation.md
applies_to:
  - docs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/docs_audit.rs
  - xtask/src/tests/ci_inputs.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: not-run
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
---

# 文書の追加と検査

[文書の目次](../../README.md)から Markdown を直接開けます。新しい文書も `docs/` の該当する分野に置き、目次か関連する文書からリンクします。
同じ分野の文書に合わせて、先頭の YAML に固有の `doc_id`、種類、状態、担当、対象、関連試験を記載してください。
まだ試していない変更は `validated_at` に未実施と記録します。

## Fast Docs Audit

編集途中の確認には、次のコマンドを使います。目次を一時ディレクトリに生成して追跡中のファイルと照合し、文書の規約と参照関係も並行して調べます。

```bash
out/broker/bin/kagiroi-broker --scope docs-audit --execution-class authority-free-local-diagnostic --timeout-secs 900 -- cargo run --package xtask -- docs audit --report out/review/docs-audit/latest.json
```

レポートの `phases` に検査ごとの結果と所要時間が出ます。追跡中のファイルは書き換えません。
診断結果は `acceptance_eligible=false`、`release_proof=false` です。

## 変更を確定する前に

目次と参照表に差分が出たら、次のコマンドで作り直し、変更を確認してください。続いて文書の検査を実行します。

```bash
out/broker/bin/kagiroi-broker --scope doc-index --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- docgen doc-index
out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- check doc-lint
```

`AGENTS.md` や手順書の変更では、実行例を `out/broker/bin/kagiroi-broker --check-instructions` で調べます。
統合時は [変更の種類ごとの検査](workflow-gates.md#gate-matrix) に従い、境界の検査も実施してください。

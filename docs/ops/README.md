---
doc_id: DOCS-OPS-CATEGORY
type: category
status: active
owner:
  - docs
  - xtask
version: 2026-07
source_of_truth: docs
applies_to:
  - docs/ops/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Ops

- `runbooks/`: 実行、検証、障害対応
- `policies/`: 昇格・運用ポリシー

current canonical:
- `runbooks/ops.md`: umbrella / index
- `runbooks/guest-codex-runtime-v1.md`: Dawn の端末から公式の Codex CLI とブラウザを使う手順
- `runbooks/build-and-run-runbook.md`: build / run / test の最短導線と、失敗時の証跡収集・層分離（Failure handling）
- `runbooks/remote-ops-runbook.md`: Diagnostics / MCP / RemoteOps の運用
- `runbooks/external-ai-reachability-probe.md`: 外部の AI サービスから届くかを、無害な受け口で確かめる手順
- `runbooks/release-publication.md`: ソース書庫を作り、版を出す手順と、安全に関わるリポジトリの設定（保守者向け）
- `../architecture/as-is/runtime.md`: runtime / scheduler / proc IPC
- `../architecture/as-is/network_ipc.md`: net socket / TVD flow
- `../architecture/as-is/observability.md`: logging contract
- `../architecture/as-is/remote_ops.md`: control / observe plane

運用判断はこの配下を正とする。

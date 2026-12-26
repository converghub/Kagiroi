---
doc_id: DOCS-ARCH-CATEGORY
type: category
status: active
owner:
  - docs
  - architecture
version: 2026-07-25
source_of_truth: docs
applies_to:
  - docs/architecture/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending-phase-3-architecture-adrs
  ci_job: not-run-phase-3-docs-only
replaced_by: null
generated_from: null
---
# Architecture

- `as-is/`: 現行実装と同期した説明
- `decisions/`: 実装前に固定したADRと置換・削除条件
- `target/`: v2 を中心とした到達目標

判断ルール:
- 現行実装の説明、障害切り分け、設計境界の確認は `as-is/`
- 線形化点、trust/proof boundary、依存DAG、rollback、legacy削除条件は
  `decisions/`
- 将来設計、未完了項目の収束先は `target/`

## Decision index

- [Flight Linearization V1](decisions/adr-flight-linearization-v1.md)
- [Execution Generation Cohort V1](decisions/adr-execution-generation-cohort-v1.md)
- [RemoteOps Authenticated Channel V2](decisions/adr-remoteops-authenticated-channel-v2.md)
- [Evidence-Derived Goal Facts V1](decisions/adr-evidence-derived-goal-facts-v1.md)

ADRの`status=design_frozen_implementation_pending`は設計固定だけを意味する。
implementation、local acceptance、release proof、`docs/goal.md`の現在値を進めない。

---
doc_id: OPS-RUNBOOK-ROLLBACK
type: runbook
status: active
owner:
  - docs
  - release
version: 2026-04
source_of_truth: docs
applies_to:
  - AGENTS.md
  - docs/ops/runbooks/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-docs-governance-2026-04-29
replaced_by: null
generated_from: null
---
# Rollback Runbook

## Trigger
- timeout 増加、未応答、クラッシュ再発、データ破損、互換性退行を一次情報で確認したとき
- release / live verification / runtime gate で regression が明確になったとき

## Non-Goals
- 原因不明のまま雑に戻すこと
- unrelated changes を巻き込むこと
- `git reset --hard` や `git checkout -- <path>` で履歴を消すこと

## Preconditions
- 失敗コマンド、終了コード、ログ、artifact path を保存していること
- regression の前後差分または再現条件が説明できること
- revert 対象 commit と機能境界が分かっていること

## Procedure
1. ExecPlan または devlog に incident を記録する。
2. regression signal を保存する。
3. revert 対象を機能境界単位で決める。
4. `git revert <commit>` で履歴を残して戻す。
5. 影響範囲に応じて `docs/ops/runbooks/workflow-gates.md` の gate を再実行する。
6. 再適用条件を ExecPlan または devlog に残す。

## 記録の形が変わる broker へ移るとき

- broker は、知らない形の記録を読み替えず、理由を示して止まる。broker の記録の形が変わる commit をまたぐときは、進む場合も戻す場合も、先に今の broker で小さな command を1つ流して、途中で止まった実行を閉じる。
- そのあと `development_history_pointer_invalid` で止まったら、表示された `broker-process-exit-current.json` を checkout の外へ移す。次の実行から、新しい履歴が始まる。

## Required Record
Rollback 記録には次を含める。
- 何を戻したか: commit hash / files / functional boundary
- なぜ戻したか: reproduction command / failure signal / artifact path
- 何を戻していないか: unrelated changes
- 検証: post-revert commands and result
- 再適用条件: structured witness（KLog2 / Contract VM / structured runtime artifact）の fail-closed verifier verdict による受入条件 / 1RUN procedure / missing root-cause proof

## Resident Intelligence Rollback

Rollback targets:

- resident session state
- memory graph
- preference graph
- trust graph
- generated tools
- mode policy
- workstation state
- agent ecology roles

Rules:

- rollback must not delete evidence
- rollback must produce rollback receipt
- rollback must preserve negative evidence
- rollback must invalidate derived preferences or trust when source evidence is reverted

## Done Criteria
- revert commit が存在する。
- regression signal が解消した証跡がある。
- unrelated changes を巻き込んでいない。
- 再適用条件が記録されている。

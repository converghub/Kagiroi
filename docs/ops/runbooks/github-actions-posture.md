---
doc_id: KAGIROI-GITHUB-ACTIONS-POSTURE
type: runbook
status: active
title: GitHub Actions で動かす検査
owner:
  - devex
  - proof
  - release
  - xtask
version: 2026-12-25
source_of_truth: docs/ops/runbooks/github-actions-posture.md
applies_to:
  - .github/workflows/**
  - .github/dependabot.yml
  - tools/kagiroi_broker/**
  - xtask/src/cmd/autogenesis/**
  - docs/ops/runbooks/workflow-gates.md
related_tests:
  - xtask/src/tests/ci_inputs.rs
  - scripts/tests/host_bootstrap_contract_test.py
supersedes: []
validated_at:
  commit: local-working-tree
  ci_job: pending-first-run
replaced_by: null
generated_from: null
release_proof: false
---

# GitHub Actions で動かす検査

変更のたびに動かす検査は `ci.yml` の1本である。`xtask-ci.yml` は手動でだけ起動でき、
成功した実績はまだない。どちらが成功しても、リリースの合格根拠にはしない。

| Workflow | 起動 | 内容と制限 |
| --- | --- | --- |
| `ci.yml` | `main` か `master` への push、pull request、手動 | Linux と macOS で、手元と同じ検査を実行する。文書の検査は、どちらの OS でも結果が同じなので、CI では macOS でだけ動かす。手元では、Linux（Ubuntu 24.04 の Arm64）でも合格している。 |
| `xtask-ci.yml` | 手動 | カーネルや QEMU まで広く検査する。broker は Linux でも xtask を起動できるが、Linux のジョブが成功するかは、まだ確かめていない。 |

## 手元で同じ検査をする

`ci.yml` の各手順は、書いてあるコマンドをそのまま手元で実行できる。失敗した時は、その手順の
コマンドを手元で動かして直す。

```bash
npm test

npm run test:web

out/broker/bin/kagiroi-broker --check-instructions
```

## ワークフローを直す時の決まり

- Cargo と試験は broker 越しに実行する。Web 版の試験のように複数のコマンドをまとめたものは、
  `package.json` の別名（`npm test`、`npm run test:web`）を使う。直接書いたコマンドは
  `--check-instructions` が拒む。
- ジョブごとに `KAGIROI_JOB_EXECUTION_CLASS` を書き、broker に渡すクラスとそろえる。
- Action は公式の `actions/*` だけを使う。コミット ID で固定し、行末に版を書く。
- 使ってよいコミット ID は `scripts/kagiroi_runbook_command_scan.py` の
  `official_action_policy` にも書いてある。Dependabot が作る更新はワークフローだけを
  書き換えるので、そのままでは検査に落ちる。新しい版の内容を確かめてから、この一覧と
  `scripts/tests/fixtures/runbook_command_governance_cases.json` のコミット ID を同じ
  pull request でそろえる。
- `xtask-ci.yml` のジョブ名と手順は、上の `related_tests` と boundary-policy が照合している。
  消したり名前を変えたりする時は、照合する側も同じ変更で直す。

## 状態の記録

- 有効か無効かは変わるので、報告する時は `gh workflow list --all` で見直す。24時間を過ぎた
  観測は、いまの状態として使わない。
- `DevelopmentCycleV1` の `github_actions_remote_state_observed` は、
  `kagiroi.github_actions_state.v1` の記録があり、全部の workflow が `disabled_manually` の
  時だけ `true` になる。`ci.yml` を有効にした後は `false` になるが、合否の判定には使わない。
- 有効化や無効化は、費用と運用に関わる。この文書や手元の検査の成功だけを理由に変えない。

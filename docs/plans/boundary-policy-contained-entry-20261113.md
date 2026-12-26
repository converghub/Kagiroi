---
doc_id: PLAN-BOUNDARY-POLICY-CONTAINED-ENTRY-20261113
type: plan
status: in_progress
owner:
  - broker
  - xtask
version: 2026-11-13
source_of_truth: docs
applies_to:
  - tools/kagiroi_broker/src/**
  - tools/strict_boundary_worker/**
  - tools/mac_vz_execution_domain/containerization_controller/**
  - xtask/src/cmd/boundary_policy/**
related_tests:
  - tools/kagiroi_broker/src/containerization_projection/tests.rs
  - tools/kagiroi_broker/src/native_guest/containerization_runtime/tests.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending
replaced_by: null
generated_from: null
---

# boundary-policy の固定 VM 入口

## 原因と範囲

初期調査の master `cc28ac7b` の `descendant-contained` は4種類の固定 Containerization
workload を実装する。runbook の Cargo 形式の boundary-policy command はその
grammar に該当せず、検査前に `containerization_lifecycle_command_shape_invalid`
となる。timeout の変更、authority-free class への降格、native command の無条件
許可では解消しない。

既存 `tools/strict_boundary_worker` の Linux checker を、固定
`--boundary-policy-capture` workload として Apple Containerization VM で実行する。
Kernel / NetworkOS の変更を含めず、通知修正とは別ブランチでレビューする。

## 契約

- preparation は authority-free diagnostic。current clean source、checker の
  source digest、静的 Linux worker、必要な repository / metadata inputs を封印する。
  native producer の成功は contained check の成功ではない。
- #130 の正規の Cargo 要求は上限 1800 秒。broker が元の argv と class を確認し、現行世代の producer・boot・builder・workload を固定 VM の上限 900 秒の selector に結び付ける。worker は実測ソースと組み込んだ checker の 4 ファイル、Git commit、private stage の inode を照合する。
- execution は `descendant-contained` の exact command、署名した controller、
  boot / builder / workload の digest pair と fresh evidence root を要求する。
  host controller は外部 control plane。host descendant containment は主張しない。
- VM 内の固定 worker command は `check boundary-policy` のみ。source / metadata
  archive inputs は読み取り専用で mount し、source を VM の private directory に
  展開する。checker 前後で file set / digest を照合し、最後に回収する。
  host の PID / inode custody を Linux へ流用せず、native producer が検証した
  Cargo metadata と tool version は封印したデータ入力として同じ検査本体へ渡す。
  追加 command / secret / network / fallback は認めない。
- 固定 builder の signed offline mirror から `git=2.47.2-r0` を VM の破棄可能な
  rootfs に準備する。worker が package と `/usr/bin/git` の固定 digest を確認し、
  `--no-network` と明示した `/mirror` のみで依存を解決する。これは固定 checker の
  前提準備であり、caller から package / command / repository を選択できない。
  原 builder と入力 mount は不変のまま保ち、source identity は実 Git で検査する。
- success は実 worker の exit 0、同一 run の checker report、source / worker /
  input digest、guest create / start / wait / reap / delete、VM stop の完結で決める。
  stderr / serial text / host-generated report を checker 実行の代用にしない。
- missing / wrong command / source drift / producer mismatch / worker failure /
  deadline / cleanup failure は fail-closed。未検証・診断を合格にしない。
- TerminalV2 の診断境界は保持する。review 用の検査結果と release authority を
  混同せず、`release_proof=false`, `direct_merge=false` とする。

## 検証と運用

positive と negative corpus は実 parser / producer / verifier の関数を使う。
再開時の master は `3065faba0af4b93eed5603ccac80329686fbb582`。#214 / #234 は
未マージのため、本体枝へ混ぜず採用 SHA を記録した独立の RT06 統合枝で検査する。
全 build / test / VM は独立 checkout の broker で実行する。ほかの checkout の lease、
process、cache は変更しない。

builder は `--boundary-policy-builder-input` で固定 OCI から生成する。
契約上の EXT4 digest は
`sha256:6da589d4dcdc2f2fcda2dc2b989d4f3699fafbd8cab84bb6c6a69ea94b272793`、
容量は 6,442,450,944 bytes。UUID と inode 時刻を正規化してから画像と record を照合する。
固定 VM 起動時に作業用の独立 inode へ複製し、元画像との digest 一致と入力の不変性を確認する。
生成と起動の正規入口は [Contained boundary-policy](../ops/runbooks/workflow-gates.md#contained-boundary-policy)
に記載する。#215 の初回検証に使った画像と失敗 receipt は証跡として保全する。

Effect class: local implementation / bounded contained verification。
Authorization mode: user-requested completion of the blocked RT06 required gate。
Rollback anchor: `cc28ac7b`。回帰時は `git revert` でこの入口だけを無効化し、
既存 class の意味と no-fallback 境界を維持する。
Preference / trust / memory mutation: none。

## Runtime root の結合

固定Linux workerにはxtaskのビルド元pathを持ち込まない。boundary checkerの既存
`boundary_policy_repo_root` がcurrent directory / executableのGit identityから選ぶrootを
versioned-hint検査とexecution-publication検査にも使い、純粋collectorにはそのrootを渡す。
foreign absolute sourceを相対suffixだけで一致させることは認めない。

この3箇所は master に取り込まれた #199 のworkspace relocationとも重なる。
結合後も、実行時に束縛した同じrootを純粋collectorへ渡す意味を維持する。
`CARGO_MANIFEST_DIR` の残存箇所はtest fixtureのみであり、workerのproduction検査では使わない。

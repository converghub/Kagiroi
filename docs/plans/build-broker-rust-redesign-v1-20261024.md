---
doc_id: PLAN-BUILD-BROKER-RUST-REDESIGN-V1-20261024
type: design
status: active
title: build broker の設計
version: 2026-12-25.1
owner:
  - xtask
  - proof
  - devex
source_of_truth: docs
applies_to:
  - tools/kagiroi_broker/**
  - xtask/support/broker-policy.v1.json
  - xtask/support/broker-conformance/**
  - scripts/kagiroi_process_identity.py
  - scripts/kagiroi_broker_install.py
  - xtask/support/broker-entry.v1.json
  - xtask/src/cmd/autogenesis/host_gate.rs
  - xtask/src/cmd/autogenesis/gate_plan.rs
  - xtask/src/paths/out_paths.rs
  - crates/autogenesis_core/src/schema.rs
related_tests:
  - tools/kagiroi_broker/tests/flight.rs
  - tools/kagiroi_broker/tests/flight/completed_owner.rs
  - tools/kagiroi_broker/tests/flight/prelaunch_recovery.rs
  - tools/kagiroi_broker/tests/flight/lane_recovery.rs
  - tools/kagiroi_broker/tests/flight/snapshot_witness.rs
  - tools/kagiroi_broker/tests/flight/unknown_records.rs
  - crates/kagiroi_contract_checks/tests/broker_policy_v1.rs
  - xtask/src/cmd/tests/broker_binary_reader.rs
  - scripts/tests/kagiroi_process_identity_test.py
  - scripts/tests/kagiroi_broker_install_test.py
supersedes: []
validated_at:
  commit: pending
  ci_job: pending
replaced_by: null
generated_from: null
acceptance_eligible: false
release_proof: false
direct_merge: false
---
# build broker の設計

`out/broker/bin/kagiroi-broker` は、cargo、xtask、QEMU を動かす唯一の入口である。同じ checkout での実行を1つずつに並べ、
子プロセスの後始末と結果の記録を受け持つ。実装は `tools/kagiroi_broker`、読み込む設定は `xtask/support/broker-policy.v1.json` にある。

以前は同じ役目を bash のスクリプトが持っていた。Rust への置き換えは終わっており、bash 版は残っていない。
コードと設定の注釈は、置き換えの計画だったこの文書の節の番号を使っているので、番号ごとの意味を下にまとめる。

## 変えない決まり

- 実行の種類（execution class）は4つあり、毎回はっきり指定する。既定値も、ほかの種類への読み替えもない。
- 秘密の値を引数や環境変数で受け取らない。
- 1回の実行につき、判定の記録を1つ残す。子プロセスが残っていないことを確かめるまで、成功とは記録しない。
- 途中で止まった実行の記録は、原因を推測して閉じない。持ち主が止まったこと、子が残っていないこと、記録の中身が一致することを確かめてから閉じる。
- `--check-instructions` は文書の中のコマンドを調べるだけで、ロックもプロセスも作らない。

## 節の番号

| 節 | 内容 |
| --- | --- |
| §4.1 | 1つの Rust の実行ファイルにまとめ、checkout ごとに導入する。導入した実行ファイルは、起動のたびに `out/broker/entry-lock.v1.json` と照らす（`entry_lock.rs`） |
| §4.7 | 子をまとめて止められるグループで動かし、時間切れと、残ったプロセスを調べる（`supervise.rs`） |
| §6.1 | 記録を読む側は、対応する読み取り処理がある記録だけを扱う |
| §6.7、§6.9 | 持ち主が途中で止まった実行の回復。公開する前後にファイルの SHA-256 と、開いたままのファイルの同一性を照らす |
| §6.13 | xtask が、いまの持ち主が起動した子であることを署名と OS の親子関係で確かめる |
| §6.15 | この版の broker が書いた形の記録だけを扱う。違う形の記録は、引き継ぎも回復もせず、理由を示して止まる。記録の形が変わる版へ移る手順は [Rollback Runbook](../ops/runbooks/rollback-runbook.md) にある |
| §6.16 | 開発時の診断を `check` に統合した。旧形式の起動要求を拒否し、保存済みの観測結果は通常の検査に流用しない。 |
| §6.19 | あらかじめ作った実行ファイルを使う条件。入力が作った時と同じであることを、実行の前後で確かめる |
| §12.29 | 実行時間の内訳（`phase_timing_v1`）。調べるための値で、合否には使わない |
| §12.30 | 認証情報もネットワークも使わない QEMU ゲストの実行と、その持ち主が止まったときの回復 |
| §12.31 | 標準の入口を Rust の実行ファイルに切り替えた。導入は `scripts/kagiroi_broker_install.py` で行い、照合できない実行ファイルは動かない |
| §12.32 | macOS の Containerization で動かす実行。検証用の Python は読み取りだけに使い、使わなくなった種類は拒否する |

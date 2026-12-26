---
doc_id: GOAL-KAGIROI-DESKTOP-USABLE-20260927
type: goal
status: active
owner:
  - architecture
  - displayos
  - kernel
  - xtask
version: 2026-12-25
source_of_truth: docs/goals/desktop-usable-20260927.md
applies_to:
  - kernel/src/**
  - libraryOS/displayos/**
  - libraryOS/orchestratoros/**
  - libraryOS/storageos/**
  - xtask/src/qemu/**
related_tests:
  - kernel/tests/wait_dispatch_return.rs
  - libraryOS/displayos/tests/wayland_dbus_activation_policy_tests.rs
  - libraryOS/displayos/tests/wayland_window_ownership_tests.rs
  - xtask/src/qemu/autoscript.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: null
artifact_root: out/review/desktop-usable-20260927
acceptance_eligible: false
release_proof: false
direct_merge: false
---
# 操作・実アプリ・GPU・永続ストレージの実用化

デスクトップを使える状態にする作業の、項目と完了の条件です。[長期の構想](../goal.md)の検査がこのファイルを読みます。
いま何が動くかは [STATUS.md](../../STATUS.md) にまとめています。

## 項目と完了の条件

| 項目 | 完了の条件 |
| --- | --- |
| 1 | シリアルへ送った命令の受信、処理、応答の観測を分けて確かめ、応答の見落としを回帰試験で防ぐ |
| 2 | aarch64 の IOMMU を通した装置で、マウスとキーボードの入力が画面の操作に届く。IOMMU を迂回しない |
| 3 | GTK の実アプリで、窓の大きさの変更、移動、前面化、閉じる操作への応答と、終了した後の資源の回収を確かめる。タイトルバーと外枠は二重に出さない |
| 4 | GPU での合成、カーソル、変わった部分だけの表示と、ブロック装置への保存を確かめる。保存は再起動した後に同じ内容を読めること。CPU での描画や、RAM の中だけの保存では完了にしない |

どの項目も、ホストだけの試験や見本の応答だけでは完了にしません。画面の画像は人が見るための記録で、合否の判定には使いません。

## 継承条件A–G/GT1

以前の目標から引き継いだ条件です。内部で終わっていないものを、外部の都合で止まっているものとして数えません。
M04は`hello_world`の差し替え、M05はXChan2の記録の受け渡しの段階です。

| 条件 | 完了条件 |
| --- | --- |
| A | 関連する既存差分・候補を棚卸し、意図・所掌・必要gate・復旧anchorを確定 |
| B | 現在source/goal/実行権限とcanonical開発baseline、最小runtime feasibilityを確定 |
| C | fresh same-runのM05 completeness/ACK/cursor、次いでM04 apply/behavior/rollbackを受入 |
| D | 固定workloadの主要コスト一系統を同条件before/afterと回帰で評価 |
| E | 下に固定したGT1を実行 |
| F | 実production保護述語のRust対応、正常入力、定理、公理closure、独立checkerを結ぶ |
| G | 既存差分を含む統合review、必要doc gate、rollback、再開情報を完成 |

- GT1（E）: 単一taskの非secret challengeとfresh official backend responseを、同じguestの
  `task/command/source/domain/request` identityに結び付ける。canonical producer、実request/response、
  durable terminal、review projection、独立検証、restart/replay境界を必要とし、別のgoal testで代替しない。
  旧 `OutcomeUnknown` は照合が済むまで維持し、未確認の再実行やhost echoを成功として採用しない。
- F: 対象は `active_resource_observation_authorized_exact` の実callerから呼ばれる
  `active_resource_observation_core::authorized`。machine integer、full capability、scope、phase、epochと
  上位認証の意味を保ち、実production述語とのexact iff、constructive positive cases、zero required rights
  とpure zero PIDの現行意味を示す。source/translation/spec/theorem/axiom/toolchain/checkerを同一の
  検証対象へ固定し、独立再検査、Rust correspondence、tamper/stale/missingの拒否を必要とする。
  モデルだけの証明をproduction proofにせず、証明を容易にするためにKernelのruntime契約を変更しない。

## 進め方

- IOMMU の資源の寿命、明示した結び付け、装置との接続は [IOMMU V2](../plans/iommu-endpoint-domain-authority-v2.md) に従う。
- 装置の選択と方針は OrchestratorOS と libOS に置き、カーネルに足すのは保護・隔離・資源多重化に要る機構だけにする。
- 変更は小さく分け、関係する回帰試験、必要な検査、差分のレビューの順に通してからコミットする。

変更した範囲の検査は、次のコマンドでまとめて実行できます。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed --artifact-dir out/reactor/development-cycle-v1
```

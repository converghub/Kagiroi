---
doc_id: PLAN-GTK-IDLE-DISPATCH162-20261023
type: design
status: active
version: v1
title: 起動した副コアが最初の利用者プロセスを実行するまでの手順
owner:
  - kernel
source_of_truth: code-tests-and-structured-runtime-artifacts
applies_to:
  - kernel/src/arch/aarch64/entry.rs
  - kernel/src/arch/aarch64/irq.rs
  - kernel/src/sched/arch/aarch64/selected_dispatch.rs
  - abi/src/image_replacement_timing.rs
related_tests:
  - kernel/src/arch/aarch64/secondary_dispatch_core.rs
  - kernel/tests/wait_dispatch_return.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending
replaced_by: null
generated_from: null
---
# 起動した副コアが最初の利用者プロセスを実行するまでの手順

AArch64 の副コアは、起動した直後は実行するプロセスを持たない。この状態から通常の切替処理だけを使って EL0 へ進むための決まりをまとめる。
実装は `kernel/src/arch/aarch64/secondary_dispatch_core.rs` と `kernel/src/sched/arch/aarch64/selected_dispatch.rs` にある。

## 起動の受け入れ

- 副コアは MMU、FP、例外ベクタ、GIC、タイマーを初期化し、現在のプロセスがないことを確かめてから「準備完了」を公開する。
- オンラインのコア一覧を書き換えるのは起動コアだけで、準備完了を見てから登録する。
- 期限までに準備できなかったコアは「取消」に閉じる。遅れて準備できても、自分でオンラインにはならず停止したままになる。
- 受け入れが済むまで、副コアは利用者プロセスの選択も割り込みの受付も行わない。

## 最初の切替

- 待機中のコアは、コア番号、いま設定されているページ表、現在のプロセスがないことの3つに結び付いた所有権を1つだけ持つ。
  この3つを確かめたときだけ、通常の切替処理へ進む。
- 切り替える前のプロセスがないので、前のレジスタは保存しない。EL1 の待機状態を利用者プロセスとして保存することも、仮のプロセス番号を作ることもしない。
- 途中で失敗したときは、選んだプロセスと待機の所有権を元へ戻す。一度成功すると待機の所有権は使い終わり、以後の EL1 の処理を待機と取り違えない。

## 次に動かす候補の扱い

起床の通知で渡された候補は、実行待ちの列から実際に取り出せたときに初めて使い終わったものとする。取り出せなければ候補を元へ戻す。

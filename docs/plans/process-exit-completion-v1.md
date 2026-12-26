---
doc_id: PLAN-PROCESS-EXIT-COMPLETION-V1
type: plan
status: draft
owner:
  - kernel
version: 2026-11-06-v1
source_of_truth: code
applies_to:
  - kernel/src/proc/exit_completion_core.rs
  - kernel/src/proc/exit_completion.rs
  - abi/src/waitset.rs
  - libraryOS/kagiroi_rt/src/wait.rs
  - kernel/src/proc/thread_exit.rs
  - kernel/src/sched/wait_request.rs
  - kernel/src/sched/waitset.rs
  - kernel/src/sched/blocked_wait_dispatch_core.rs
  - kernel/src/sched/arch/aarch64/selected_dispatch.rs
related_tests:
  - kernel/src/proc/exit_completion_core.rs
  - kernel/src/proc/child_completion.rs
  - kernel/src/sched/waitset_registered_completion_tests.rs
  - kernel/src/sched/blocked_wait_dispatch_core.rs
  - kernel/tests/wait_dispatch_return.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending-broker-validation
replaced_by: null
generated_from: null
---
# Process exit completion V1

## 問題と境界

Issue #89 の実 guest で、出力後の exact PID が wait と直後の observe の
両方で NotFound になった。原因の時系列は未確定だが、現実装には ProcTable
release と exit status 公開の間、および status 読取と PID 存在確認の間に窓がある。
libOS は Retiring と本当の Absent を区別できない。ENOENT の再試行では直さない。

この変更は exact process retirement、原子的公開、消費と待機通知の mechanism
だけを扱う。Linux の parent/group、status encoding、pidfd readiness は既存の
compat adapter、hello の成功判定・deadline は libOS に残す。実装の統合 baseline は b423c72c3202e84d553ebb8b93e2b0de86c8f8e4。
直近の guest failure は 707aeed979206eeca5ed33ee27ae94b5a36ca18c の実行記録を保持する。

## 単一 completion 契約

- 既存 status store を full PID ごとの Retiring / Committed に置換する。
  status、parent、group は同一 entry の payload とする。別 pending 台帳は作らない。
- Retiring を不可逆 release より前に予約する。drop は取消・成功を作らず保持する。
  exact live generation を確認した失敗経路だけが明示取消する。
- Committed は実 architecture retirement を呼ぶ private continuation の成功後だけ
  公開する。public Copy receipt や boolean を commit authority にしない。
- Observe は Committed を保持する。Consume は一度だけ payload ごと削除する。
  永続 Consumed tombstone、保持上限による新しい exit 拒否は追加しない。
- query は ledger → exact liveness → ledger の固定 fence で窓を閉じる。
  Retiring は Pending、未知の不在は NotFound のまま。数値 0 は状態判定に使わない。
- x86 は既存 target-publication claim を取得中に retirement fence を読む。
  準備中の fence を terminal とせず、committed zombie を Live と混同しない。
  これは execution retirement であり資源回収完了ではない。

## Reader と待機の完結性

AArch64 と x86_64 の native wait は、現在の呼び出し元に exact PID の
購読を設定してから同じ終了台帳を確認する。終了の確定は共通 WaitSet の
`PROC_EXIT` に通知される。libOS は通常の WaitSet で待ち、通知のあとで
同じ PID を照会する。終了ステータスは台帳から一度だけ消費できる。
実行主体の世代が一致しない通知では完了しない。

Linux の wait4 / waitid の対象選択は libOS の契約で扱う。pidfd の
終了準備中は Pending のまま保持し、既にステータスが消費された場合も
pidfd が保持する世代を現在の実行主体と照合する。出力と status の変換は
Linux のレイアウトを保つ。詳しくは [WaitSet V1](../specs/waitset_v1.md) を参照。

## 検証と rollback

同じ production core を host harness で実行し、release/publication の両窓、
cancel、full PID 再利用、Observe/Consume、status 0/7/137、pidfd、wait4 Retiring、
arm の各 interleaving、x86 zombie、private frontier を検査する。build/test は
broker の source freeze 後に実行し、両 production arch compile と boundary gate、
同一 source の固定 guest で別に確認する。host green を live closure にしない。

retirement 状態だけで今回の guest 原因を確定とは呼ばない。失敗 artifact は保持し、
実証された回帰時だけ git revert する。source revert は既に終了した guest の
effect を巻き戻さない。acceptance_eligible=false、release_proof=false。

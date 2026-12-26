---
doc_id: PLAN-GUEST-CODEX-RUNTIME-LINUX-PERSONALITY-BURNDOWN-2026-06-20
type: plan
title: カーネル内 Linux 互換実装の削減
status: active
owner:
  - architecture
  - linux_compat
  - guest_codex_runtime
  - xtask
version: 2026-06-20
source_of_truth: docs
applies_to:
  - abi/src/net.rs
  - abi/src/linux_entry.rs
  - abi/src/linux_operation.rs
  - libraryOS/linux_libos/src/image/**
  - kernel/src/proc/resident_call.rs
  - kernel/src/proc/compat_service_binding.rs
  - kernel/src/arch/aarch64/syscall/trap_entry.rs
  - libraryOS/common/src/spawn_policy.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - libraryOS/linux_compat/src/net/socket/**
  - libraryOS/networkos/src/virtio/transport/socket.rs
  - libraryOS/networkos/src/ipc_only.rs
  - xtask/support/boundary-policy/**
  - xtask/src/cmd/run_parts/run_command_impl.rs
  - docs/goal.md
related_tests:
  - abi/src/net.rs
  - libraryOS/common/src/spawn_policy.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - crates/remoteops_auth_protocol/src/tests.rs
  - libraryOS/linux_compat/src/net/socket/**
  - libraryOS/networkos/src/virtio/transport/socket.rs
  - libraryOS/networkos/src/ipc_only.rs
  - xtask/src/cmd/run_parts/run_command_impl.rs
  - xtask/src/cmd/boundary_policy.rs
  - kernel/src/memory/mapping_lease/tests.rs
  - xtask/support/boundary-policy/**
supersedes: []
validated_at:
  commit: pending-guest-codex-runtime-linux-personality-burndown
  ci_job: local-guest-codex-runtime-review-lineage
replaced_by: null
generated_from: docs/goal.md
---
# カーネル内 Linux 互換実装の削減

以前は `kernel/src/compat` に Linux のシステムコールの動作があり、行数の上限を決めて、増やすたびに理由を記録していた。
この文書はその記録だった。**`kernel/src/compat` は 2026-12 に削除した**ので、日付ごとの記録は省き、結論と今の決まりだけを残す。

- 削除する直前の大きさは 53 ファイル、64,345 行だった。Linux の動作は、ユーザー空間の `libraryOS/linux_libos/` と `libraryOS/linux_compat/` に移した。
- 番号の受付、待機と通知、ページと capability の検査、記述子の表、シグナルの配送、プロセスの作成と終了などは、カーネルに残っている。
  一覧は [全体設計の A1.6.2](../architecture/as-is/architecture.md#a162-いまカーネルにあるもの)、今の分担は [Linux personality の実装状況](../architecture/target/linux_personality_v2.md#41-eck-s3-semantic-owner-contract) に書く。
- `xtask check boundary-policy` が `kernel/src/compat` の再導入を拒否する。許す行数は 0 である。
- カーネルの中で Linux に関わる部分を変えるときは、`xtask/support/boundary-policy/release_budgets.yaml` の `ownership_reviews` に、
  変えた理由、方針を持つユーザー空間側のファイル、確かめる試験を書く。

`xtask/support/boundary-policy/` の注釈に残る日付や行数は、削除する前の経過を示すもので、今の上限ではない。

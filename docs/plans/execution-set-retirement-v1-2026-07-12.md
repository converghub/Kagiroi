---
doc_id: PLAN-EXECUTION-SET-RETIREMENT-V1-2026-07-12
type: plan
status: active
owner:
  - architecture
  - scheduler
  - process
  - memory
version: 2026-12-10
source_of_truth: docs
applies_to:
  - kernel/src/sched/**
  - kernel/src/proc/arch/aarch64.rs
  - kernel/src/arch/aarch64/irq.rs
  - kernel/src/arch/aarch64/exception.rs
  - kernel/src/arch/aarch64/usermode/context.rs
  - kernel/src/arch/x86_64/ap.rs
  - kernel/src/arch/x86_64/apic/lapic.rs
  - kernel/src/arch/x86_64/cpu.rs
  - kernel/src/arch/x86_64/entry.rs
  - kernel/src/arch/x86_64/interrupts.rs
  - kernel/src/arch/x86_64/paging/map.rs
  - kernel/src/arch/x86_64/usermode/**
  - kernel/src/event/arch/x86_64/ring.rs
  - kernel/src/storage/queue.rs
  - kernel/src/memory/arch/aarch64.rs
  - kernel/src/memory/arch/x86_64.rs
  - kernel/src/proc/arch/x86_64.rs
  - kernel/src/cap/res_table.rs
  - kernel/src/proc/thread_exit.rs
  - abi/src/proc.rs
  - abi/src/execution_creation.rs
  - abi/src/proc_event.rs
  - libraryOS/common/src/proc_event.rs
  - libraryOS/linux_compat/src/proc_control.rs
  - libraryOS/linux_compat/src/process_lifecycle.rs
  - libraryOS/linux_compat/src/server/mod.rs
  - libraryOS/linux_compat/src/terminal_exit.rs
  - docs/goal.md
related_tests:
  - kernel/src/sched/execution_creation.rs
  - kernel/src/sched/execution_retirement_core.rs
  - kernel/src/mapping_lease_core_lib.rs
  - libraryOS/linux_compat/src/terminal_exit.rs
  - libraryOS/linux_compat/src/process_lifecycle.rs
  - libraryOS/linux_compat/tests/server_fail_closed.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-execution-set-retirement-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
---
# ExecutionSetRetirementV1

## 2026-12-10 retirement of the provisional Linux terminal transport

Syscalls 611–616 are reserved and return `ENOSYS` on AArch64 and x86_64.
The provisional arm, origin, and completion transports had no production
producer. LinuxCompat always constructed its completion executor in the
disabled state, so the associated server queue returned without taking work.
The unused transports, wire models, queue, and executor have been removed.

Linux exit and group exit still use their existing kernel entry points.
LinuxCompat keeps its TGID generation fences and consumes the kernel's
child-exit records through syscall 672. The in-use execution retirement and
mapping-lease contracts retain their existing protection checks.

## Purpose

Linux `exit_group` が選んだ複数 process generation を安全に破棄する前に、
kernel scheduler がその exact execution set を再実行不能にし、全 core の
quiescence を記録で確かめる。

この contract は Linux thread-group policy を kernel へ移さない。kernel が持つのは
full generation-tagged PID 集合に対する execution admission、core quiescence、
protection-state retirement だけである。

## Root Cause

現行の ProcTable / MappingLease / ProcMem reservation は metadata mutation を止めるが、
他 core で同じ address space を実行中の peer を止めない。そのまま page-table
descriptor を消すと、peer が解放済み memory を参照できる。

check-only gate も不十分である。scheduler writer が fence 前に target を検査し、
fence publish 後に runqueue、handoff、または `CORE_CURRENT_PID` を publish できるため、
active operation drain を持つ linearization が必要になる。

## Contract State Machine

1. `Open`
2. `AdmissionClosed(epoch, exact_member_set)`
3. `ActiveOperationsDrained`
4. `RemoteCoresQuiesced`

`try_seal` は未達条件を `Pending(active_ops_mask, core_mask)` として返す。
timeout、scheduler nudge、serial marker、survival は success ではない。

## Admission Linearization

- execution-introduction writer は PID slot の fence epoch を検査し、active counter を増やし、
  fence epoch を再検査する。この別 atomic 間の handshake と drain は ARM 上でも単一順序に
  なるよう `SeqCst` で線形化する。
- fence中はexact full PIDを証跡として保持しつつ、同一slotの全generationへの新規導入を
  拒否する。ProcTable slot再利用はretirement reservation解放後に限る。
- fenced slotなら counter を戻して mutation authority を返さない。fence前に成立したguardは
  drain counterへ必ず現れ、fence後のguardは成立しない。
- 許可された RAII guard は runqueue/hint/handoff mutation または最終
  `set_current_pid` publish まで保持する。
- reservation は exact slot fence と epoch を `SeqCst` で publish した後、
  pre-fence active operation がすべて解放されるまで seal しない。

queue を commit 前に破壊しない。fenced exact PID は選択不能だが、abort 時の runnable
state は保持される。終了のときは fence を維持したまま stale queue、pending
wake、hint、handoff、preempted state を exact PID で消去する。

## Core Quiescence

- reservation 時点の online-core bitmap と monotonic topology generation を coherent
  snapshot として固定する。同一bitmapへ戻るoffline/online ABAも generation drift として
  invalidationする。
- ACK は `(epoch, core, observed_full_pid, observed_root_phys,
  observed_root_generation, quiescent_state)` を持ち、epoch、closed bit、active ACK
  operation countを単一atomic controlへ束縛する。
- ledger 自身が exact member set と retiring address identity を保持し、外部から渡された
  `member_current` boolean を authority にしない。last-root-owner は retiring root が残る
  観測を拒否し、shared-root survivor は同じ root physical でも exact incarnation だけを許可する。
- MappingLease lifecycle writer は `(exact full PID, root physical, incarnation)` をlock-free
  mirrorへroot/PID先行・incarnation最終でpublishし、detachではincarnationを先にclearする。
  safe pointはこのmirrorとhardware TTBR0、current exact PIDの再読だけを使い、lifecycle、
  ProcTable、allocator lockを取得しない。
- remote core は current PID が member でない safe point でのみ ACK できる。
- wrong epoch、conflicting duplicate ACK、member-current ACK、online bitmap drift は
  invalidationとし、exact duplicate ACKだけをidempotent replayとして受理する。
- caller exemption は exact caller PID、caller core、epoch の組だけに限定する。
  caller coreはreservation引数として受け取らず、実際にreservationを実行しているcoreから
  導出し、status確認時にも同じ実行coreとcurrent exact PIDを再検証する。

## Required Scheduler Ingress

- runqueue / deferred wake
- per-core scheduler hint
- preempted PID
- handoff target / resume
- waitset handoff target
- Linux peer picker and explicit target
- fork/vfork immediate switch
- service fallback and direct `set_current_pid`
- final `switch_to_pid` publication gate

最終 gate は `switch_to_pid` が持ち、source context save、target context/table activation、
`CORE_CURRENT_PID` publish まで guard を保持する。

## まとめて終える仕組み（実装は外した）

集合全体を1回の不可逆な操作で終え、別の実行者が後片付けをする案（TerminalCommitArmed、CallerPark、
交代する実行者、完了通知の箱）は、起動の経路へつながらなかった。実装は外した。
いまの終了処理は、次の節の順で一人ずつ資源を返す。

## Group revocation before Linux group release (2026-10-24)

Releasing a Linux thread group does not race executing peers. The mechanism is
policy-free:

- One published fence epoch revokes the exact member set
  (`execution_retirement::reserve`), and a cross-core execution kick (the
  former self-test SGI) makes every other online core take a safe point now.
- At every exception return (IRQ after EOI, synchronous EL0 after dispatch) a
  revoked member never resumes: the core switches to a non-member successor
  (the member stays runnable, so an aborted epoch resumes it) or parks into
  the EL1 idle loop with the member context saved and the parked root
  installed. Every Linux EL1 wait ends on revocation, independent of the
  scheduling bail heuristics.
- Every other core records its quiescence at that safe point; an idle
  secondary still in its one-shot launch park moves to the re-armable
  retirement park first.
- The parked root now carries exactly the shared Kernel identity and no user
  mapping. The Kernel executes from its low identity, so the formerly empty
  table could never be installed on an executing core; no production path had
  installed it before.
- Linux group exit, fault group exit and in-group signal termination revoke
  the group, wait without a lock for introduction drain and remote quiescence,
  then run the existing per-member release and abort the epoch. A caller
  already revoked by a concurrent exit of its own group leaves that exit to
  its owner.

Local evidence: the native gates and the fixed GTK diagnostic run recorded in
the workspace `group-exit-revoke` (`acceptance_eligible=false`,
`release_proof=false`); one four-thread fault group exit was revoked and fully
released. This is not acceptance or release proof.

## Structured Events

- `ExecutionRetirementFencePublished`
- `ExecutionCoreQuiesced`
- `ExecutionRetirementInvalidated`

これらは KLog2 / typed receipt へ運ぶ。text log は diagnostic fallback であり、
`acceptance_eligible=false`、`release_proof=false` を維持する。

## Tests

- check-before-fence / publish-after-fence interleaving
- guard active中のseal拒否とDrop後の進行
- same slot / different PID generation separation
- deferred wake generation mismatch rejection
- hint、handoff、peer picker、explicit target、direct switchのbypass拒否
- remote member current、missing/wrong/duplicate ACK、online bitmap drift
- seal outstanding 中の ledger clear/rebegin 拒否と、receipt Drop 後の clear 許可
- abort runnable-state preservation
- stale queue/cache cleanup before fence release
- timeout without serial dependency remains typed blocked

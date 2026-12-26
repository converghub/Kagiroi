---
doc_id: PLAN-X86-CURRENT-EXECUTION-PUBLICATION-V1-2026-07-14
type: plan
status: active
owner:
  - architecture
  - scheduler
  - process
  - memory
version: 2026-07-14
source_of_truth: docs/goal.md
applies_to:
  - kernel/src/arch/x86_64/**
  - kernel/src/exo/arch/x86_64.rs
  - kernel/src/log/arch/x86_64.rs
  - kernel/src/proc/arch/x86_64.rs
  - kernel/src/sched/arch/x86_64.rs
  - kernel/src/sched/execution_retirement.rs
  - xtask/src/cmd/boundary_policy.rs
  - docs/goal.md
related_tests:
  - kernel/src/proc/arch/x86_64.rs
  - kernel/src/arch/x86_64/paging/map.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-x86-current-execution-publication-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
---

# x86 Current Execution Publication V1

## Purpose

x86_64のexecution switchを、独立したraw `Cr3::write`とcurrent PID storeではなく、
exact PID generation、live root incarnation、Proc address revision、logical CPU topology
generation、execution introductionを一つのnon-Copy ownerで保持する不可分publicationにする。

Kernelに置くのはCR3 isolation、CPU resource multiplexing、exact lifetime、IRQ-safe
publication mechanismだけである。successor選択、Linux exit policy、retry、Codex/backend policyは
libOS/service側に残す。

## Root Cause

現行x86_64には次の同系統P1がある。

- production execution switchがtarget rootをscalarとして読み、`Cr3::write`後に
  unconditional `set_current_pid`を行う。この間にIRQまたはroot retirementが入れる;
- `sys_exit`とexternal killはall-core execution retirementなしでPID generationとlive rootを
  releaseできる;
- resume contextはPID generation/incarnationへ束縛されないraw entry/stack/CR3 tripleである;
- syscall中のtemporary kernel CR3 windowがcurrent PIDを保持したままIRQへ露出し得る;
- `mmap`/`brk`はcurrent publication欠落をDisplayOS PID推定で隠す。

これはcallsiteごとの順序修正では閉じない。current execution FSM、root pin transport、source
custody、temporary borrow、retirement observationを共通contractにする。

## State Machine

per-logical-slot stateは次のいずれかで、transition nonceはnonwrappingとする。

1. `Empty(kernel_root)`
2. `Stable(pid, root, root_incarnation, address_revision, topology_generation)`
3. `Switching(nonce, expected, target)`
4. `TemporaryKernel(nonce, saved_stable)`
5. `Parked(kernel_root, retirement_epoch)`
6. `Invalidated(reason)`

current observationはcontrol-payload-controlでcoherentに読み、raw APIC IDやfinal-slot clampを
indexに使わない。`PID=0`はtyped kernel/safe root readbackを持つ`Empty`/`Parked`だけで許可する。

## Prepared Publication Owner

`PreparedX86CurrentPublicationV1`は少なくとも次を所有する。

- exact selected source custodyまたはexplicit direct-target owner;
- `ProductionExecutionIntroductionGuardV1`;
- exact Proc `(full PID, root, address_revision)` pin;
- exact live root `(full PID, root, incarnation)` pin;
- coherent online topology read guardとlogical slot;
- expected current observationとtarget context;
- per-core publication writer claim。
- target PID generationごとのnonwrapping publication claim。

pre-frontierでは全ownerとhardware CR3を再検証する。frontierはIRQ mask下でのみ実行し、
`Stable|Empty -> Switching -> Cr3::write -> exact readback -> coherent current publication -> Stable`
の順に進む。target sourceはcurrent publication成功後だけconsumeし、old root pinはその後に解放する。
CR3 write後の不一致はrollbackせずfail-stopする。

## Temporary Kernel CR3 Borrow

execution switchとpage-table編集用temporary CR3を同じAPIにしない。
`X86TemporaryKernelCr3GuardV1`はprior IF state、exact current observation、saved CR3、nonceを所有し、
IRQ mask下の短いfrontierだけで`Stable -> TemporaryKernel`へ移る。caller本体ではprior IF stateを
復元し、typed `TemporaryKernel` stateによってnested publicationを拒否する。Dropは再度IRQをmaskして
saved CR3をrestore/readbackし、
`TemporaryKernel -> Stable`を確認してからprior IFを復元する。temporary stateはsafe-point ACKや
absence receiptに数えない。AP trampolineのboot-only `mov cr3`は明示allowlistとする。
guardが生存中のauthorization、seal、resource accountingはsaved observationのexact PID/rootのみを
使い、hardware CR3やstable-only global current readerを再読しない。

## Retirement Composition

non-bootstrap Proc releaseは次のownerを要求する。

- exact retiring PID setとexecution admission closure;
- exact Proc/live-root identity writer;
- coherent topology generation;
- all-online-core current/selected/preempt absence;
- `MemberCaller`または`ExternalController`のtyped initiator。

x86_64のProc releaseはどの経路からも呼ばれていなかったので、実装は外した。
`ExternalController`はretiring setのmemberではないexact current observationを必要とする。
same-slot generation、same bitmap/different topology generation、wrong root incarnation、kernel-CPL
observationはquiescenceに数えない。

現milestoneでは、PID-wide publication claimとpersistent `RETIRED_EXECUTION_PID` fenceにより、
`sys_exit`とremote killがexact generationの再publicationを禁止し、全typed current slotからの不在を
確定する。失敗不能な全cleanup-domain TerminalCommitが未接続の間は、Proc/root/memoryをzombieとして
保持する。`proc_mem::teardown`や`PROC_TABLE.release`をexit/killから直接呼ぶことは禁止し、resource
cleanupとfence clearはまだ実装がない。終わったプロセスの資源は、再起動するまで戻らない。

## Implementation Slices

1. Proc identityとlive-root pinをx86 registration/update/releaseへ合成する。
2. coherent current observationと`PreparedX86CurrentPublicationV1`を実装する。
3. boot、page-fault resume、handoff、timer hint、direct yieldをprepared publicationへ移行する。
4. temporary kernel CR3 callsiteをtyped borrowへ移行する。
5. x86 retirement reserve/observation/ACKをtopology generationへ束縛する。
6. versioned resume identity、QUERY/ACK、legacy 525 tombstone、all-core sealへ接続する。

各sliceは前sliceのtyped ownerをconsumeし、legacy pathへfallbackしない。途中milestoneは
`acceptance_eligible=false`、`dispatch_quiescence_proven=false`、`release_proof=false`とする。

Current implementation state:

- slice 1-4: local mechanism complete;
- slice 5: typed current absenceとpersistent retirement fenceまでcomplete。selected/preempt/all cleanup
  domainとのTerminalCommit compositionはpending;
- slice 6: resume read claimはcomplete。x86 QUERY/ACK、legacy 525 tombstone、all-core sealはpending。

AP publication callbackのrecoverable rejectionはtopology generationを進めず、current recordを
`Invalidated`にしてからboot descriptorも再利用不能tombstoneへ閉じる。resumeのevent root mirrorは
odd sequence writer内かつrelease publish前に更新する。production authorization pathでexact current
identityが欠落した場合は`EPERM`とし、DisplayOS/StorageOS PID、CR3 reverse lookup、その他scalar PIDを
合成しない。

## Negative Corpus

- compositor/temporary guard/boot allowlist外のproduction `Cr3::write`;
- standalone current PID set/clearまたはstore;
- exact root/incarnation pin、introduction、CR3 readback、expected-current CASの欠落;
- current publication前のsource consumeまたはold root pin release;
- CR3 writeとcurrent publication間のIRQ enable;
- IRQ enabled temporary kernel CR3、restore omission、ignored Drop failure;
- DisplayOS current PID推定;
- directまたはmultiline chainによるprivileged PID fallbackとCR3 reverse lookup;
- temporary kernel CR3中のglobal current再読、hardware kernel CR3によるcaller seal検査;
- rejected AP callbackでのtopology generation前進、current/topology tombstone不一致;
- resume event mirrorのstable sequence release後更新;
- stale PID generation、root reuse、wrong incarnation、wrong logical slot;
- same bitmap/different topology generation;
- retirement ownerなしのrelease/release_light;
- `MemberCaller`/`ExternalController`置換;
- serial、screenshot、timeout、host-only、Codex self-reportのacceptance昇格。

## Completion And Evidence

local completionにはfocused positive/negative tests、x86 target check、repo-wide test/build、
boundary-policy、doc-lint、strict goal auditが必要である。live closureにはfresh x86 SMP same-runの
structured `execution.current_publication.v1` episodeと、後続の
`execution_set.all_core_quiescence.v1`が必要である。text logはdiagnostic fallbackに限り、
このplan自体とhost buildはproduct messaging proofではない。

Current local evidence (2026-07-14):

- x86 kernel check;
- boundary negative corpus: 73/73 passed;
- boundary policy: 93/93 passed;
- standard test: 2884/2884 passed;
- isolated xtask test rerun: 2884/2884 passed;
- build-all;
- fmt;
- doc-index, doc-lint and strict goal audit;
- DevelopmentCycle attempt: `LOCAL_GATES_NOT_ACCEPTED`; one non-deterministic xtask test
  failure, diagnostic only, not a pass;
- independent architecture review: P0/P1 none, recommendation `accept`;
- proof boundary: `acceptance_eligible=false`, `dispatch_quiescence_proven=false`,
  `release_proof=false`, product progress `3/6`。

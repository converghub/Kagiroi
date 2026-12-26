---
doc_id: ARCH-ASIS-RUNTIME
type: architecture
status: active
owner:
  - runtime
  - architecture
version: 2026-10-03
source_of_truth: docs
applies_to:
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
  - abi/src/execution_creation.rs
  - abi/src/proc.rs
  - kernel/src/sched/execution_creation.rs
  - kernel/src/sched/execution_retirement_core.rs
  - kernel/src/proc/arch/aarch64.rs
  - kernel/src/proc/arch/x86_64.rs
related_tests:
  - libraryOS/kagiroi_rt/src/wait.rs
  - xtask/src/cmd/doc_governance.rs
  - abi/src/execution_creation.rs
  - kernel/src/sched/execution_creation.rs
  - kernel/src/sched/execution_retirement_core.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes:
  - docs/architecture/as-is/runtime_io.md
  - docs/runtime_io.md
validated_at:
  commit: pending-execution-creation-foundation-b23a40
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: null
---
# Runtime / Non-Blocking / Proc IPC
最終更新: 2026-10-03 (JST)

## 0. この文書の目的と位置づけ
- Runtime、スケジューラ、Storage 連携、プロセス間通信の実装を説明する。
- ABI の正規定義は [docs/specs/abi.md](../../specs/abi.md) を優先し、本書は実装同期の運用参照とする。
- Network socket / TVD flow は [docs/architecture/as-is/network_ipc.md](network_ipc.md)、logging は [docs/architecture/as-is/observability.md](observability.md)、RemoteOps は [docs/architecture/as-is/remote_ops.md](remote_ops.md) を参照する。

## 1. TL;DR
- libOS mainloop は non-blocking を基本とし、WaitSet / Task / PermitRunner を経由して kernel boundary を踏む。
- storage は shared-mem + doorbell RPC を既定とし、legacy syscall 群は ENOSYS へ統一済み。
- proc/ipc は shared page + doorbell を最小構成とし、schema検証済みstructured event / typed receiptを
  基準に検証する。
- execution creationはpolicy-free transaction FSMとproduction opaque admission mirrorを分離し、
  runnable admissionをKernelの最小mechanismとして閉じる。Linux lifecycle policyはlibOSが所有する。

## 1.0 実装同期注記（As-Is）
- 検証スナップショット: `review-bundle-bound-local-snapshot`（2026-03-22, local xtask gates + linux evidence lane closeout provenance）。
- `kagiroi_rt` は `sys/cap/waitset/ipc/task/permit/trace/obs/proc_ipc/spawn` の受け皿を持ち、`process::getpid` と `wait/cooperate` の traced path、`event/io/linux_forward/storage` の generated public-surface statement baseline、`lib.rs` facade statement の監査を持つ。`sys` の multi-line `#[cfg(...)]` / stacked attr を含む statement 正規化も baseline 化し、module-wide statement freeze を fail-closed に監査する。
- DisplayOS / NetworkOS の primary runtime path は `libos_common::task[_permit]` compat facade ではなく `kagiroi_rt` 直参照へ段階移行する。`libos_common` 側は legacy facade と shared utility の受け皿に縮退させる。旧 Poll task を Permit Runner に載せる `LegacyTaskAdapter`（`kagiroi_rt::permit::compat`）は caller-zero で削除済みであり、互換 facade として再導入しない。DisplayOS shell の Orchestrator / input / render の処理は Permit task 内の sub-step（`orch_executor::SubStep`: 進捗、wait 集合、自身の期限）であり、旧 `kagiroi_rt::task::Task` を実装しない。旧 Task 契約の残る caller は `StorageBootstrapTask`（task-permit runner なしの構成でのみ駆動）だけで、StorageOS の queue/attach 変更（#190）の後に移行する。
- Status / trace_id は `getpid` の width errorと `sched_set_next -> wait` でも維持する。
  blocking pid0 event waitはcanonical `SYS_EXO_WAITSET_WAIT` 一回だけを呼び、
  拒否時のerrno/flags/traceをそのまま返す。別の協調waitへ自動fallbackしない。
  対象 PID の終了待ちは `SYS_EXO_WAIT` で一つの対象を登録・照会し、libOS が `SYS_EXO_WAITSET_WAIT` で終了通知を待つ。非ブロッキング照会と PID 0 の協調呼び出しも `SYS_EXO_WAIT` を使う。
- service crate からの `linux_compat` 直接依存は縮退中であり、`0.3.0` 時点の residual debt は living service surface 上の direct refs に限定される。新規 direct manifest edge は target-specific dependency table と `workspace = true` 継承を含む manifest/path dependency 監査で `xtask check boundary-policy` が fail-closed に止め、残債は release budget で管理する。

## 1.1 2026 再設計追補（計画）
- Runtime 側は次の順で収束させる。
  1. ABI 単一化（CapToken / ResId を `abi` へ統合）
  2. ring / header / doorbell の共通規格化
  3. WaitSet doorbell 登録経路の実運用化
  4. `kagiroi_rt::sys::Status { errno, flags, trace_id }` の主要 wire 伝搬
- 現在の状態はリポジトリ直下の [STATUS.md](../../../STATUS.md) に記録する。

## 2. 非ブロッキング mainloop
- Task / Poll / WaitSet を基礎とし、`Pending(ws)` は wait-any で再評価する。スプリアス復帰は許容する。
- `cooperate()` は `wait()` / `yield()` / `sched_handoff` を経由させ、spin による飢餓を禁止する。
- PermitRunner 使用時は Task から直接 wait / exo_wait を呼ばない。待機は `Pending` で Driver に委譲し、nohang は `Hooks::hint_nohang()` を使う。
- 待機は `kagiroi_rt::wait` の registered wait 一つに従う。blocking pid0 wait は `SYS_EXO_WAITSET_WAIT` を一回だけ呼び、`try_wait_completion` は Kernel が書き戻した completion bits（ready event、または deadline 経過時の `TIMER0`）を返す。register → park → wake → resume は一つの Kernel 操作であり、libOS は再試行・別 primitive への fallback をしない。
- `cooperate(next, ws)` の `next` は advisory な scheduler hint である。Kernel が拒否しても（現行は両 production target で `SYS_SCHED_SET_NEXT` が `ENOSYS`）wait を省略・置換しない。戻り値は wait 自身の status とする。
- service は arch 別の nohang 既定、hint の重ね打ち、service 固有の yield fallback を持たない。nohang は task が明示した非 blocking 境界（`Hooks::hint_nohang()` / `wait_nohang`）に限る。DisplayOS の register / resume は KLog2 `RegisteredWaitArmed` / `RegisteredWaitResumed`（diagnostic、lossy-with-counter）で観測し、acceptance には使わない。
- `Pending(ws)` の `ws` が `NONE` または `CANCEL` のみになる場合、PermitRunner 側で `TIMER0` を補って空 wait を mainline に流さない。
- `common::task_permit` は互換 facade として残せるが、新しい PermitRunner の owner 実装や public surface 拡張は `kagiroi_rt::permit` 側で扱う。

### 2.1 Linux 互換実装の準拠方針
- 外から見える動作は、公開された呼び出し仕様、man ページ、実機での観察に合わせる。Linux のソースは動作の確認にだけ使い、コードやコメントを写さない。
- 互換の動作を変えるときは、合わせた仕様と、Linux と違う点の理由を変更の説明に書く。
- kernel 側には Linux 互換の高水準ポリシーを追加しない。再試行戦略や UI 都合の状態機械は libOS 側に置く。

## 3. WaitSet / 合成子 / Telemetry
- `Poll<T>=Ready|Pending(WaitSet)`、`StepErr=Io|Timeout|Cancelled|Protocol|Other(u32)` を基礎型とする。
- 合成子は `then` / `gate_pred(wait_hint)` / `timeout(deadline)` / `retry(n)` / `par_join` / `par_failfast` を持つ。
- `kagiroi_rt::waitset::WaitMux` は object-centric async API として `WaitObject(object_id,class)` を保持し、現行 bitset kernel 上では class→WaitSet hint の emulation で運用する。
- delivery は round-robin の 1-object-at-a-time とし、same-object signal storm は `coalesced_signals` に畳み込む。cancel は `WAITSET_CANCEL` を伴って返す。
- span ログは `task_id, op, result, wait, ts, lane` を記録し、trace / gate / cap epoch と結合する。
- Runtime span と Orchestrator key=value ログの結合方針は [docs/architecture/as-is/orchestrator.md](orchestrator.md) を参照する。

## 4. Storage 連携
- VirtIO blk は StorageOS が VRing / DMA / doorbell を管理し、他 libOS は shared-mem + doorbell RPC で利用する。
- kernel-managed storage IPC queue 互換経路は削除済みで、legacy syscall 群は x86_64 / aarch64 とも ENOSYS で返す。
- shared ring header は `magic/version/capacity` を毎回 fail-closed に検証し、header drift 時に poll-only や best-effort retry へ自動降格しない。
- `pipe` / `local socket` / `epoll_wait` の major wait path でも、shared ring corruption は `IOError` として fail-closed に返す。fd 集約層が `Err(_)` を握り潰して `TIMER0` 待ちや silent skip へ丸める実装は mainline に残さない。

### 4.1 Lease / Visible Revocation 協調
- `exo_revoke` の deadline upcall は WaitSet / Task のイベントとして扱う。
- libOS 側は `Lease<T, Active/Revoking/Revoked>` typestate により返却 / 再取得を強制する。
- owner==consumer の場合は kernel teardown が先行し、ack は fail-closed で `-EBUSY` を返しうる。

### 4.2 Demand Paging / Reclaim（Operational）
- `EVENT_TYPE_PGF` が ring に push され、`SYS_EXO_TELEMETRY` の `last_user_page_fault_*` で PID / addr を補足する。
- `exo_set_pgfault_v1` 設定時は pgfault upcall が有効になり、handler は `sys_exo_pgfault_return()` で復帰する。
- reclaim は `EVENT_TYPE_RECLAIM` + `WAITSET_RECLAIM` で通知し、libOS は `exo_reclaim_poll()` -> swap-out -> `exo_reclaim_release()` の順で返却する。
- `last_user_page_fault_pid==0` は unknown を意味し、誤復旧を避けるため trace / log で明示する。
- rootless window 外は `exo_alloc_and_map(rootless)` が拒否されるため、pager は map 先 VA を明示する。

### 4.3 M2 検証ゲート
- 旧 `reclaim-swap` / `reclaim-swap-storage` text scenario は廃止済みで、`[RECLAIM]` / `[PF]` / `[FS]` marker を acceptance に使用しない。
- reclaim closure は fault identity、swap transaction、page custody、readback、release、loss/invalidation を同じ run に bind した structured receipt と Contract VM verdict を必要とする。未実装の lane は未証明のまま fail-closed とする。

### 4.4 Native service demand heap（aarch64）

- aarch64 native（`target_os = "none"`）の OrchestratorOS / DiagnosticsOS / DisplayOS の heap は `kagiroi_rt::service_heap::NativeServiceHeap<LIMIT>` であり、各 service の private address space 内の固定 window `[0x3_1800_0000, 0x3_1c00_0000)`（`NATIVE_SERVICE_HEAP_BASE`、`NATIVE_SERVICE_HEAP_MAX` = 64 MiB）に置く。容量は OrchestratorOS / DiagnosticsOS 64 MiB、DisplayOS 32 MiB で、`LIMIT` は permission ではない。window は bootstrap scratch `[0x3_0800_0000, 0x3_0c00_0000)`（`SPAWN_BOOTSTRAP_SCRATCH_BASE_UVA_AARCH64`）と重ならない。
- backing は実 allocation 要求時だけ `SYS_EXO_ALLOC_AND_MAP`（root=0、R|W）で page 単位に増やす。growth は最低 64 KiB で残容量を上限とし、map に成功した page だけを allocator に公開する。
- 一つの allocator mutex が initialize・growth・allocation を守る。部分 mapping 失敗は commit 済み prefix と既存 allocation を保持して growth を terminal failure とし、失敗 page の再試行も static storage への fallback もしない。容量・size overflow と window 外要求は mapping 前に拒否し、dealloc は mapping を発行しない。最初の NULL 返却だけを `KAGIROI_NATIVE_HEAP_FAILURE_V1`（`abi::native_heap_failure`）へ診断として publish する。
- x86_64 / host target は compile-time の arch 選択で既存 static heap を維持する（aarch64 側に fallback・dual read はない）。static 実装は同等の mapping/cleanup 契約と negative corpus を検証した後に削除する。

## 5. ioOS / DiagnosticsOS / サービス runtime
- ioOS は sched / fb / kbd / pfault を提供する軽量 runtime で、`SchedulerPolicy` を差し替え可能とする。
- DiagnosticsOS は Telemetry + ProcStats + doorbell を収集し、shared-mem ring + doorbell を主経路として配信する観測専用 libOS である。
- UDP は既存 telemetry stream との互換のため補助経路として維持する。

### 5.1 User-space scheduling 境界

- 目標の分担では、Kernel は protection、per-core execution multiplexing、typed wait object、admission、resource accounting の機構を所有し、run-queue policy、priority、fairness、workload 分類、retry/backoff は libOS が所有する。いまの既定の実行順は Kernel が決めている。各 CPU の待ち行列から、到着順に3 tick ずつ動かす（`kernel/src/sched/config.rs`、`kernel/src/sched/arch/`）。
- scheduler effect は full PID generation と non-wrapping transition token で識別する。PID index や text marker は authority にならない。
- 破壊的 scalar の `SYS_SCHED_PULL_NEXT`（524）は両 arch で ENOSYS tombstone である。aarch64 の production preemption は typed `SchedPreemptEventV1` の QUERY/ACK（`SYS_SCHED_PREEMPT_EVENT_QUERY` / `SYS_SCHED_PREEMPT_EVENT_ACK`）を使う。x86_64 はこの QUERY/ACK を ENOSYS とし、残る互換経路は diagnostic-only で acceptance verdict を変えない。
- scheduler closure には exact PID generation・core・token・state transition に bind した same-run の schema 検証済み KLog2 episode と Contract VM verdict が必要である。HUD と `serial.log` 出力は `acceptance_eligible=false` の diagnostic に留める。

## 6. SpawnRequest transport V2
- DisplayOS は SpawnRequest の送信専用 client であり、policy / manifest 解釈は OrchestratorOS が行う。
- transport は shared-mem ring + doorbell（req / resp の 2 ring）を使い、ABI の正は `abi::spawn` とする。
- backpressure 時は DisplayOS がローカル queue へ退避し、render loop を停止させない。
- strict sandbox / explicit namespace / signed policy の未収束は [docs/specs/spawn_kex.md](../../specs/spawn_kex.md) と [docs/plans/roadmap.md](../../plans/roadmap.md) の残課題として管理する。

## 7. Proc / IPC v0
- `libos_common::ipc::fd_table` に FD 管理を集約する。
- `pipe` と `local socket` は shared-mem ring + doorbell へ移行済みで、WaitSet の IPC hint と連携する。
- `epoll` は fd poll を集約する最小 API とし、高水準意味論は `linux_compat` に閉じ込める。
- 起動時に `linux_compat::ipc_init()` を一度呼び、IPC fd table を初期化する。

### 7.1 Execution creation mechanism（B2.3A4.0）

- `ExecutionCreationV1`はfixed target-slot inventoryとnon-Copy typestate ownerを持つ、disconnectedな
  policy-free transaction FSMである。exact bindingはfull-generation target/initiator/endpoint PID、
  target root、Proc-owned target address revision、endpoint binding generation、transaction generation、
  registration nonce/digestを固定する。address revisionは全Procにあるuniversal mechanismであり、
  optionalなMappingLeaseをcreationの前提にしない。A4.1 bridgeまではexact address pinも未接続である。
- 正常遷移は`CREATING_CLOSED -> PREPARED_CLOSED -> COMMITTING_CLOSED ->
  COMMITTED_DORMANT`であり、final recordは`runnable_admitted=0`を必須とする。pre-final revokeは
  typed invalidationとclearを経由し、identity drift、reorder、owner loss、partial/unknown outcomeは
  closed quarantineへ進む。copyable recordはcreation、scheduling、recovery authorityではない。
- production execution introductionは別のlock-free opaque creation-admission mirrorで保護する。
  mirrorはfull PIDとphaseを一語にbindし、counter-firstのsingle exact PID/phase observation、quiescent
  close、Proc visibility前のclosed reservation、real phaseのlast publication、slot reuse前の
  close/drain/clearをAArch64/x86_64で強制する。successful COMMITTED publicationはProc-first/
  mirror-last、wrong/duplicate finalizeはmirror-first/Proc-secondである。post-publication mismatchは
  quiescent close後に両面POISONEDへ収束する。AArch64 group-exitは全member mirrorをclearしてから
  Proc visibility/slot reuseを消し、abortはmirror restoreをcoordinator releaseより先に行う。
- この二つはA4.0では別contractであり、production lifecycle registrationへbridge済みではない。
  A4.1 initial-image closed registrationとA4.2 clone/thread registrationが未完である。Kernelが所有するのは
  PID/phaseのprotection、fixed resource custody、execution admission mechanismだけで、TGID、parent、
  clone、set-tid、wait、signal、reap policyはlibOSが所有する。
- local evidenceはABI `5/5`、FSM `9/9`、admission `10/10`、close race `2/2`、negative corpus
  `2/2`、boundary-policy `118/118`、AArch64/x86_64 build-all greenである。これはlive/product
  evidenceではない。製品進捗は
  `3/6`、`guest_codex_process_launch=true`、`product_messaging=false`、
  `fresh_backend_response=false`、`acceptance_eligible=false`、`release_proof=false`である。

## 8. 運用 / 検証
- primary runtime evidenceはKLog2 binary episode、Contract VM verdict、digest-bound typed receipt、
  structured runtime artifactの順で確認する。same-run identity、source generation、artifact digest、
  completeness/invalidationをbindできない観測はacceptanceへ使わない。
- `serial.log`や`[SCHED]` / `[PROC]`等の文字列matchは、KLog2欠落・破損、service起動前のboot
  failure、legacy migrationに限るdiagnostic fallbackである。fallback artifactは
  `role=diagnostic_fallback`、`acceptance_eligible=false`を必須とし、product/live/release verdictを
  変更してはならない。
- sender signalやdoorbellの文字列統計はcompatibility diagnosticであり、
  structured event / typed receiptへ昇格されるまでacceptance eligibleではない。
- diagnostics / logging 契約は [docs/architecture/as-is/observability.md](observability.md) を正とする。

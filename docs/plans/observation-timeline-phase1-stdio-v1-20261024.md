---
doc_id: PLAN-OBSERVATION-TIMELINE-PHASE1-STDIO-V1-20261024
type: design
status: draft
title: 観測timeline Phase 1としてLinux stdioの出力元framingと受理・未受理・観測loss・分割の4契約をKernelのwrite経路で閉じ、収集をDiagnosticsOSへ寄せる詳細設計
version: 2026-10-25.2
owner:
  - kernel
  - diagnosticsos
  - displayos
  - xtask
  - proof
source_of_truth: docs
applies_to:
  - abi/src/log.rs
  - abi/src/klog2.rs
  - abi/src/syscall.rs
  - kernel/src/log/console_input.rs
  - libraryOS/linux_libos/src/image/console.rs
  - kernel/src/proc/resident_task.rs
  - kernel/src/memory/io_copy.rs
  - kernel/src/proc/thread_exit.rs
  - kernel/src/sched/descriptor_wait_active.rs
  - kernel/src/sched/descriptor_facts.rs
  - kernel/src/proc/view_output.rs
  - kernel/src/proc/descriptor_io.rs
  - kernel/src/log/arch/aarch64.rs
  - kernel/src/log/arch/x86_64.rs
  - kernel/src/log/arch/mod.rs
  - kernel/src/arch/aarch64/syscall/prelude_sched.rs
  - kernel/src/arch/x86_64/syscall/handlers/prelude_io.rs
  - libraryOS/diagnosticsos/src/lib.rs
  - libraryOS/common/src/log_ring.rs
  - libraryOS/common/src/artifact_stream.rs
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/displayos/src/log/stdout_ring.rs
  - libraryOS/displayos/src/log/output_capture.rs
  - libraryOS/displayos/src/log/logsink.rs
  - libraryOS/displayos/src/log/guest_command_output.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v1.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs
  - libraryOS/linux_compat/src/api.rs
  - xtask/src/cmd/observe.rs
related_tests:
  - abi/src/log.rs
  - kernel/src/memory/mapping_lease/tests.rs
  - libraryOS/displayos/src/log/output_capture.rs
  - xtask/src/cmd/observe_tests.rs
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
# 観測 timeline Phase 1（stdio）詳細設計

## 0. 要約

親設計（`docs/plans/observation-timeline-v1-20261024.md`）の §5.1「Phase 1 stdio」契約 1〜5 を、`3be8da564` 時点の code に根拠を置いて閉じる。Kernel の write 経路では、出力元情報（pid、tgid、fd、stdout と stderr の別、sink 内の順序番号、受理時刻）を ring V3 の record header として書く。投入結果は `Accepted`、`Full`、`Unavailable`、`Invalid` の 4 つに分け、待てるのは `Full` だけにする。UART fallback と 4,096 byte 打ち切りは削除する。収集方針は DiagnosticsOS に置く。DiagnosticsOS は唯一の consumer として、host への保持責任を引き受けた後にだけ source cursor を進める。console へは best-effort で配り、欠落は seq 範囲で記録する。

本書は設計案であり、実装・受入・release proof を主張しない。timeline の artifact は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を固定する。

## 1. 動機と範囲

### 1.1 code で確認した現状

| # | 現状 | 根拠 |
| --- | --- | --- |
| 1 | stdout と stderr はどちらも fd 引数の無い `write_stdout_routed(pid, buf, count)` に入る。fd 1 と 2 は fd table を見る前に番号で分岐するため、通常 file を `dup2` で fd 1 に付け替えても stdout sink へ行く | `kernel/src/compat/linux/path_fd_io.rs` `write_fd` の `if fd == FD_STDOUT \|\| fd == FD_STDERR`（shm・通常 file の判定より前） |
| 2 | `dup` で作った fd（`FdKind::Std`）は、`with_state_mut`（`PROC_STATE` の lock）の closure 内から `write_stdout_routed` を呼ぶ。user copy、`DEFAULT_SINK_LOCK`、sink lock、owner の page table pin を、この lock を保持したまま行う | `write_fd` の `FdKind::Std { fd }` arm |
| 3 | 4,096 byte 単位の chunk のうち 2,048 byte を超えるものは ring に入らない。投入単位 4,096 に対して `stdout_ring_record_wire_len_v2` が `None` を返し、`dropped` を +1 して UART へ流れる。5,000 byte なら先頭 4,096 byte が UART、残り 904 byte が ring に入る | `write_stdout_routed` の `WRITE_CHUNK`、`try_push_sink` |
| 4 | UART へは 1 回の write につき 4,096 byte まで書き、その分も書込み済みとして返す。`dropped` は Full と長さ超過の両方で 1 件ずつ増え、UART へ流れた分も数える | `UART_FALLBACK_MAX_BYTES`、`atomic_fetch_add_dropped` |
| 5 | 2 個目以降の chunk で `copy_bytes_from_user` が失敗すると `EFAULT` を返す。それまでに push した chunk は ring に残る | `write_stdout_routed` |
| 6 | route 0 は「serial」、つまり UART fallback の選択子である。OrchestratorOS は spawn 後に `sys_log_bind_serial`（= `sys_log_bind(0)`）で自身の route を 0 に戻し、binding の無い spawn の子は creator の route 0 を継承する。Linux clone は常に route を継承する | `request_v2_inner.rs` `create_with_spawn_stdout_sink`、`initial_image_create.rs` の `inherit_route(creator_pid, pid)`、`clone_plan.rs` `LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1` |
| 7 | 現行の stdout ring の consumer は DiagnosticsOS ではなく DisplayOS である。DisplayOS の `STDOUT_RING`（64 KiB）を `sys_exo_bind_stdout` で既定 sink（sink 1）にし、`drain_to` は callback の後に cons を進める。callback は失敗を返せない。stdout に host への配送経路は無い | `libraryOS/displayos/src/log/stdout_ring.rs` |
| 8 | DiagnosticsOS が読むのは DisplayOS→DiagnosticsOS の log mesh だけである。`log_ring::pop_record` が cons を進めてから `handle_record` を呼び、aarch64 では text record を捨てる | `libraryOS/diagnosticsos/src/lib.rs` `LogMeshConsumer::drain`、`libraryOS/common/src/log_ring.rs` |
| 9 | DisplayOS は同じ `STDOUT_RING` を `logsink::register_and_bind` で動的 sink としても登録し、自身をそこへ bind する。同じ memory に sink entry が 2 つあり、別々の `LOG_SINK_LOCKS` で直列化される。x86_64 では DisplayOS の native write が動的 entry へ、他の process が sink 1 へ push するので、同じ ring に producer が 2 つになりうる。aarch64 で両 entry へ同時に push する経路があるかは確認していない | `libraryOS/displayos/src/log/logsink.rs`、`boot/init.rs` |
| 10 | 専用 sink は DisplayOS の `OutputCapture` 7 instance である。内訳は guest command 256 KiB、gtk cold search 256 KiB、hello_world 4 KiB ×2、gio probe、endpoint mmio probe 4 KiB、gpu probe 4 KiB。いずれも strict capability（`owner_pid == DISPLAYOS_PID`）を持ち、executor が drain と reset を行う | `output_capture.rs`、`runtime/tasks/*` |
| 11 | fd table に entry の無い暗黙の fd 1 と 2 では、`F_SETFL` は成功を返すが `O_NONBLOCK` を保存しない | `net_ipc.rs` fcntl の `F_SETFL` arm |
| 12 | poll と epoll は、Std の fd 1 と 2 を常に `EPOLLOUT` とする | `poll_readiness.rs` |
| 13 | push のたびに `LogSinkUserAccessCustodyV1::capture` が ring 全体（最大 64 page）の mapping を 1 page ずつ確かめる | `kernel/src/log/arch/aarch64.rs` |
| 14 | Linux personality は aarch64 bare metal に限られる。x86_64 では native `SYS_WRITE` の fd 1 が `try_push_for_pid` を呼び、1,024 byte を超える write は 512 byte に切り詰め、失敗時は serial へ送る | `kernel/build.rs`、`kernel/src/arch/x86_64/syscall/handlers/prelude_io.rs` |
| 15 | `[LINUX][APPIO]` は、最初の 128 回の stdio write について先頭 160 byte を serial へ写す | `io_legacy.rs` `maybe_emit_app_stdio_log_from_user` |

### 1.2 Phase 1 で変えるもの、変えないもの

変えるもの:

- Kernel では、ring V3 の framing、型付き投入結果、write と待機の分離、sink の待機者登録と起床、UART fallback と 4,096 byte 打ち切りの削除。
- DiagnosticsOS では、既定 stdio sink の owner と唯一の consumer の役割、host 配送のための KLog2 stream、console への配送。
- OrchestratorOS では、spawn の既定 binding（`sys_log_bind_serial` の置換）。
- DisplayOS では、console が DiagnosticsOS の配送を購読するようにし、専用 sink を V3 に揃え、`logsink` を削除する。
- xtask では、`observe` に V3 と `linux.stdio.v1` の decoder、一致確認、`--export-stdio` の gap を足す。

変えないもの:

- KLog2 の wire、artifact stream の frame と ACK の規則、既存 producer の ring と overflow policy。
- `KlogGuestCommandOutputChunkV1` の契約。
- `[LINUX]` 系の文字 log と `[LINUX][APPIO]`（Phase 2 の範囲）。
- native `SYS_WRITE` の UART 出力。aarch64 は `sys_write_uart`、x86_64 は §4.2 の未決とする。
- dup した fd で `O_NONBLOCK` を共有しない現行の差（§7）。

## 2. 目的と非目的

目的:

1. Linux stdio の 1 record ごとに、出力元（pid、tgid、fd、stdout と stderr の別）、sink 内順序、受理時刻の有無を Kernel が付ける。
2. 受理した byte は欠けない。未受理は戻り値か errno で書込み元へ返る。観測用 copy の欠落は seq 範囲で記録する。record 上限による分割は順序を保ち、境界を示す。
3. 通常時は、console と host が消費した record の identity と payload が一致する。console の遅延や停止は欠落範囲で説明し、host 側の保持と配送を妨げない。

非目的:

- Kernel に retry、fallback、既定 sink の選択、drop policy を足さない。
- stdio を proof に使わない。
- `[LINUX]` 系の文字 log と native の文字 log の移行（Phase 2）は行わない。

## 3. 設計

### 3.1 投入結果の分類（契約 1）

`try_push_for_pid` と `try_push_sink` は、どの理由で失敗しても `false` を返す。Phase 1 ではこれを 1 record の push `push_stdio_record` に置き換え、次の型で返す。

```text
enum StdioPushOutcomeV1 { Accepted { sink_seq: u64 }, Full, Unavailable(StdioUnavailableV1), Invalid(StdioInvalidV1) }
```

関数を抜ける時点で、sink の operation guard、user access custody、sink lock はすべて解放済みとする。現行の `false` 条件は次のように対応付ける。

| 現行の関数と条件 | Phase 1 | 理由 |
| --- | --- | --- |
| `try_push_for_pid`: `begin_runtime_generation_operation(pid)` が `None` | Unavailable | 書込み元の generation が操作を受け付けない（終了中、slot 不正） |
| `try_push_for_pid`: `!route_owner_is_exact(pid)` | Unavailable | binding slot をこの pid が持たない（未 bind、古い pid） |
| `try_push_for_pid`: `route != 1` | 条件ごと削除。Linux 経路は route を読まない | route 0 は UART fallback の選択子だった（§1.1-6） |
| `try_push_for_pid`: `route_word == 0` の既定 sink 経路 | 条件ごと削除。binding が無ければ Unavailable | Linux 経路は明示 binding だけを使う（§3.5） |
| `try_push_for_pid`: `sink == 0 \|\| sink >= MAX_LOG_SINKS \|\| generation == 0` | Unavailable | 未 bind |
| `try_push_sink`: `begin_sink_operation` が `None`（lifecycle が `ACTIVE` でない、gate closed、operation 数の飽和、generation 不一致） | Unavailable | owner の終了 seal、route の失効、世代交代 |
| `try_push_sink`: storage 語が 0 か RESERVED（`hdr_uva == 0 \|\| … \|\| owner_incarnation == 0`） | Unavailable | sink の解体途中 |
| `try_push_sink`: `cap.checked_add(hdr_size())` の失敗、`buf_uva != hdr_uva + hdr_size()` | Invalid | registry の内部不整合 |
| `try_push_sink`: `LogSinkUserAccessCustodyV1::capture` の失敗 | Unavailable | owner の address space が無い、置換された、または権限が無い。`MappingLeaseKernelError::Busy` が一時的に起こるかは未決（§7 U5） |
| `try_push_sink`: lock 下の再検証の不一致（HDR、BUF、SIZE、OWNER_*、LIFECYCLE、GENERATION） | Unavailable | lock を取るまでに失効した |
| `try_push_sink`: `!explicit_binding` で strict な sink | 条件ごと削除 | 全 binding が明示かつ strict になる |
| `try_push_sink`: `!access.matches_exact(..)` | Unavailable | owner の identity が変わった |
| `try_push_sink`: `!access.ring_header_is_exact(..)` | Invalid | owner が header を壊した |
| `try_push_sink`: prod と cons の atomic load の失敗、`prod >= cap \|\| cons >= cap`、使用量の計算が `None` | Invalid | cursor が不正。現行は使用量 `None` が `stdout_ring_producer_admits_wire_len_v2` の `false` に含まれ、満杯と同じく `dropped` に数えられる |
| `try_push_sink`: `stdout_ring_record_wire_len_v2` が `None`（payload が 0 か上限超過） | Invalid | Phase 1 では Kernel が sink ごとの上限で分割するため起きない。起きれば Kernel の bug |
| `try_push_sink`: cursor は正しく、空きが record に足りない | **Full** | 待機できるのはこれだけである |
| `try_push_sink`: `write_byte` か prod の `atomic_store_release_u32` の失敗 | Invalid | prod を進めないため、書きかけの record は consumer から見えない |

V3 では、空きの判定の前に使用量を計算する。使用量が `None` なら Invalid とし、Full と混同しない。空の ring には必ず 1 record が入る。sink ごとの上限は `min(2048, capacity − gap − record header)` とするので、Full が永久に続くことはない。

### 3.2 write 経路の再構成（契約 2）

#### 関数の分け方

| 現行 | Phase 1 |
| --- | --- |
| `write_fd` の fd 番号分岐と、`with_state_mut` 内の `FdKind::Std` arm | `resolve_stdio_target(pid, fd)`。`with_state_mut` 内で entry を読むだけで、`FdKind::Std { fd: 1\|2 }`、または entry が無い fd 1 と 2 を暗黙の Std とする。`fd_can_write`、`O_NONBLOCK`、stream（1 か 2）を返し、lock を離す。他の kind は既存経路へ回す。判定は eventfd、socket、pipe、shm、通常 file の後に置くため、`dup2` で付け替えた fd 1 は付け替え先へ行く |
| `route_for_pid` と `try_push_for_pid` の binding 解決 | `crate::log::stdio_binding_for_pid(pid)`。generation operation guard を取り、`PROC_STDOUT_OWNER_PID` と `PROC_STDOUT_SINK`（明示 binding）を読んで、guard を離して返す |
| `try_push_sink`（bool） | `crate::log::push_stdio_record(binding, header, payload) -> StdioPushOutcomeV1`。1 record を書く。順序は現行どおり operation guard、custody の capture、sink lock、再検証で、その後に V3 の header 検証、空き判定、record header 40 B と payload の書込み、prod の Release 公開、`sink_seq` の +1 を行う |
| `write_stdout_routed` の 4,096 byte chunk の loop | `write_stdio(pid, target, source)`。source は単一 buffer か iovec 列。lock を持たずに stack 上の 2,048 byte buffer へ copy し、push する。`Accepted` なら続け、`Full`、`Unavailable`、`Invalid`、copy の失敗で止まり、`{ accepted, stop }` を返す |
| `write_fd_linux` と writev の stdio 部分 | syscall 層。次の表で戻り値を決め、待機を行う |

#### 戻り値

| 受理 byte | 停止理由 | blocking | non-blocking |
| --- | --- | --- | --- |
| 全量 | なし | count | count |
| 1 以上、全量未満 | 任意 | 受理 byte 数（short write） | 受理 byte 数 |
| 0 | Full | 待機して `write_stdio` をやり直す | `EAGAIN` |
| 0 | Unavailable か Invalid | `EIO` | `EIO` |
| 0 | user copy の失敗 | `EFAULT` | `EFAULT` |
| 0 | 待機中の signal や bail | `EINTR`（既存の pipe 経路と同じ） | ― |

- 部分受理は short write として返す。既存の pipe も、空きがあれば一部だけ受け取ってその量を返し（`write_pipe_fd_resource`）、`EAGAIN` は 0 byte のときだけ返す。既存の blocking loop は `EAGAIN` のときだけ同じ buffer でやり直すので、同じ規則にすれば再送による重複が起きない。
- `EFAULT` は 1 byte も受理していない場合だけ返す。受理済みがあればその byte 数を返し、次の write が `EFAULT` を受ける（§1.1-5 の不一致を解消する）。
- `Unavailable` には `EIO` を返す。理由は 3 つある。(1) process が開いた pipe ではないため、「読み手が閉じた」意味の `EPIPE` は当たらない。(2) Linux では `EPIPE` が SIGPIPE とともに返る。SIGPIPE の既定動作は終了（`linux_default_fatal_signal`）であり、DiagnosticsOS の終了で application まで終了する policy を Kernel に持ち込むことになる。(3) 端末が hang up した後の write が `EIO` を返す Linux の挙動が、出力先の消失にいちばん近い。
- writev は iovec 列を 1 回の `write_stdio` で扱う。受理が 1 byte 以上ある状態では待機も defer もせずに合計を返す。現行の writev は iovec ごとに `write_fd_linux` を呼ぶため、途中で `Deferred` になると、それまでの合計が戻り値から落ちる。

#### 待機と起床

- 待機は既存の blocking I/O 機構に載せる。`io_read_copy_core::RetainedIoResource` に 4 つ目の variant として `Stdio { sink_id, generation, stream }` を足し、`BoundBlockingIoResource::bind` と `run`、`blocking_io_try_defer_wait`、in-place の待機 loop を共用する。wait mask は pipe と同じ `WAITSET_IPC_STOR` とする。
- `kernel/src/log` に、sink ごとの待機者集合（pid の列、leaf lock）を置く。待機の手順は次のとおり。
  1. push が Full を返すときに、custody の下で ring header の `writer_waiting` に 1 を SeqCst で書き、`full_refusals` を +1 する。
  2. 待機者集合に登録する。
  3. push を 1 回やり直す。
  4. まだ Full なら待機する。
- 起床源は 3 つある。
  - 空きの発生: consumer は cons を SeqCst で進めた後、`writer_waiting` を SeqCst で読む。1 なら 0 に戻し、新しい syscall `SYS_LOG_SINK_NOTIFY`（strict capability を必須とする）を呼ぶ。Kernel は capability を検証し、その (sink, generation) の待機者を全員起こす。Kernel は cons を読み直さない。起こすだけである。writer 側の「flag の書込み、登録、cons の読直し」と consumer 側の「cons の書込み、flag の読出し」をどちらも SeqCst にすれば、どちらかが相手の書込みを必ず観測するので、起床を取りこぼさない。
  - route の失効と owner の終了: `prepare_log_group_terminal_seal_with` が sink を `LOG_SINK_SEALED` にした直後に、同じ待機者集合を起こす。binding の世代が変わるのは、sink の退役と再登録のときだけであり、どちらも seal を通る。
  - writer 自身の終了や signal: 既存の `linux_el1_wait_should_bail` と `cooperative_wait_pause_blocking` を使う。
- 起床したら binding を引き直し、`begin_sink_operation(sink, generation)` で世代を確かめる。失効していれば Unavailable として `EIO` を返す。
- 待機中は次のどれも保持しない。

| 保持しないもの | 保持すると起きること |
| --- | --- |
| `PROC_STATE` | その process の Linux fd 操作がすべて止まる。`resolve_stdio_target` は entry を読むだけで lock を離す |
| `LOG_SINK_LOCKS` | 他の writer と owner の登録処理が止まる |
| `LogSinkOperationGuardV1` | owner の終了 seal が `SinkOperationsPending` で失敗し続ける |
| `LogSinkUserAccessCustodyV1`（ExecutionUserAccess reader、MappingLease range guard、owner の page table pin） | owner の address space の変更と解体を止める |
| `RuntimeGenerationOperationGuardV1` | 書込み元の終了 drain が進まず、seal が `GenerationNotTerminalDrained` になる |

- lock の順序は、generation operation、sink operation、custody（reader、mapping、pin）、`LOG_SINK_LOCKS`、待機者集合の順に固定する。待機者集合は leaf であり、保持中に他の lock を取らない。起こす相手の pid を集めて lock を離してから、`waitset::signal` と `wake_pid` を呼ぶ。
- fcntl では、暗黙の fd 1 と 2 への `F_SETFL` で `FdEntry { kind: Std }` を実体化し、`O_NONBLOCK` を保存する。
- poll と epoll では、Std の fd 1 と 2 を、sink が最小の record（header と 1 byte）を受け取れるときだけ `EPOLLOUT` にする。Unavailable なら `EPOLLOUT | EPOLLERR` とし、writer が write で `EIO` を受け取れるようにする。待機は同じ待機者集合に登録する。判定は header page だけの custody で行う。

### 3.3 framing: ring V3

#### 選択

ring V3（record ごとに出力元を持つ形式）を選ぶ。pid と fd ごとの sink binding は採らない。

- sink binding では Linux process 1 つに 2 本の sink が要る。Kernel の sink 表は `MAX_LOG_SINKS = 8` の静的配列で、id 1 は legacy、動的に使えるのは 6 本しかない。さらに spawn のたびに owner が ring memory を登録する必要があり、spawn server は route の変更を `SPAWN_STDOUT_SINK_CREATE_LOCK` で直列化している。
- sink binding では、1 process 内の stdout と stderr の前後関係が時刻なしでは失われる。V3 は sink 内の `sink_seq` で全順序を保つ。
- push ごとの custody の page 確認（§1.1-13）が sink の数だけ増える。
- V3 は現行の SPSC の骨格を保てる。record を byte 単位で ring に巻き付ける書き方、予約 gap、Acquire と Release の cursor、custody、strict capability はそのままで、header の中身だけを変える。

#### ring header V3（64 B、8 B 整列）

| offset | size | field | 書く側 |
| --- | --- | --- | --- |
| 0 | 4 | magic `KSO3` | owner |
| 4 | 2 | version 3 | owner |
| 6 | 2 | flags 0 | owner |
| 8 | 4 | capacity（buffer の byte 数） | owner |
| 12 | 4 | prod（AtomicU32） | Kernel |
| 16 | 4 | cons（AtomicU32、store は SeqCst） | consumer |
| 20 | 4 | full_refusals（AtomicU32、wrap する累積値） | Kernel |
| 24 | 4 | writer_waiting（AtomicU32） | Kernel が 1、consumer が 0 |
| 28 | 2 | counter_kind（`abi::stop_record::CounterKind` の code、0 は時刻なし） | Kernel（登録時） |
| 30 | 2 | 予約 0 | ― |
| 32 | 8 | counter_frequency_hz（0 は時刻なし） | Kernel（登録時） |
| 40 | 24 | 予約 0 | ― |

#### record header V3（40 B、little endian、capacity を法として byte 単位で巻き付ける）

| offset | size | field |
| --- | --- | --- |
| 0 | 4 | payload_len（1 以上、sink ごとの上限以下） |
| 4 | 1 | record_version 3 |
| 5 | 1 | stream: 1 stdout、2 stderr（`FdKind::Std { fd }` の値） |
| 6 | 2 | flags: bit0 `TIME_PRESENT`、bit1 `WRITE_START`、他は 0 |
| 8 | 4 | pid（書込み thread。generation を含む Kagiroi pid） |
| 12 | 4 | tgid（`linux_tgid(pid)`。thread group が無ければ pid） |
| 16 | 4 | fd（syscall に渡された fd 番号。dup 後の番号の区別に使う） |
| 20 | 4 | 予約 0 |
| 24 | 8 | sink_seq（sink の generation ごとに 1 から始まる） |
| 32 | 8 | t_accept（受理時の counter tick。`TIME_PRESENT` が無ければ 0） |

- `sink_seq` は Kernel の静的配列 `LOG_SINK_NEXT_SEQ[MAX_LOG_SINKS]` に置き、sink lock の下で増やす。sink が `ACTIVE` になるときに 1 から始め直す。owner が header を reset しても戻さない。consumer は reset 後の最初の record から始点を知る。
- `t_accept` は sink lock の下、header を書く直前に `read_cntvct()` で読む。sink 内では単調である。counter_kind は `VirtualCount`（停止記録 V1 と同じ counter）とし、周波数は `read_cntfrq()` の値を登録時に header へ書く。x86_64 では時刻を付けない（`TIME_PRESENT` は 0）。TSC の周波数を確定するのは本 phase の範囲外とする。
- `WRITE_START` は、1 回の syscall（write か writev）が書く最初の record にだけ立てる。同じ pid の record は `WRITE_START` から次の `WRITE_START` までが 1 回の syscall である。1 つの thread が同時に 2 つの syscall を実行することはないので、この連結は一意に決まる。別の writer の record が間に入ることはある。原子性は record 単位（2,048 byte 以下）までとする。
- fd 番号は診断用であり、stdout と stderr の区別には stream を使う。`2>&1`（`dup2(1, 2)`）では、fd 2 への write が stream 1 になる。

#### ABI 定数（`abi/src/log.rs`。V2 の定数と関数は削除する）

| 名前 | 値 |
| --- | --- |
| `STDIO_RING_MAGIC_V3` | `u32::from_le_bytes(*b"KSO3")` |
| `STDIO_RING_VERSION_V3` | 3 |
| `STDIO_RING_HEADER_BYTES_V3`、`STDIO_RING_HEADER_ALIGN_V3` | 64、8 |
| `STDIO_RECORD_HEADER_BYTES_V3` | 40 |
| `STDIO_RING_RESERVED_GAP_BYTES_V3` | 40（`prod == cons` を空に限るための gap。V2 と同じく record header の大きさ） |
| `STDIO_RECORD_MAX_PAYLOAD_BYTES_V3` | 2,048（V2 と同じ。Kernel stack の bounce buffer と、`OutputCapture::drain_record` の 2,048 byte 再組立てに合わせる） |
| `STDIO_RING_MIN_CAPACITY_BYTES_V3` | 81（gap + header + 1） |
| `STDIO_RECORD_FLAG_TIME_PRESENT`、`STDIO_RECORD_FLAG_WRITE_START` | 1 << 0、1 << 1 |
| `STDIO_STREAM_STDOUT`、`STDIO_STREAM_STDERR` | 1、2 |
| `STDIO_DEFAULT_SINK_TOTAL_BYTES` | 262,144（header を含む 64 page。`MAX_LOG_SINK_PAGES = 64` が上限で、既存の 256 KiB capture と同じ大きさ。capacity は 262,080） |

関数は V2 の関数群を V3 に置き換える。`stdio_ring_capacity_is_valid_v3`、`stdio_ring_max_payload_bytes_v3`、`stdio_ring_record_wire_len_v3`、`stdio_ring_used_bytes_v3`、`stdio_ring_producer_available_bytes_v3`、`stdio_ring_record_is_readable_v3`、record header の encode と decode である。`SYS_LOG_SINK_NOTIFY` の番号は、実装時に `abi/src/syscall.rs` の未使用番号から割り当て、`docs/specs/abi.md` に載せる。

#### 既定容量と backpressure

| 段 | 容量 | 満杯時 |
| --- | --- | --- |
| source（DiagnosticsOS の既定 stdio sink） | 262,144 B | writer は待機するか、`EAGAIN` か short write を受ける。byte は失われない |
| host 配送（DiagnosticsOS の stdio 専用 KLog2 ring） | chunk 64 KiB（`KLOG2_DEFAULT_CHUNK_SIZE`）× frozen slot 8 = 512 KiB。host の ACK でだけ解放する | DiagnosticsOS が source の消費を止める。その結果 source が満杯になり、writer まで backpressure が伝わる |
| console 配送（DiagnosticsOS→DisplayOS の console feed、V3 形式） | 64 KiB（現行の `STDOUT_RING` と同じ） | 書けない record は console 側の欠落として範囲を記録する。host 配送も source も止めない |

host の retention を source の 2 倍にするのは、source 1 本分の ACK 遅延では writer を止めないためである。

#### overflow の数え方

- source では byte を落とさない。`full_refusals` は「Full で受理できなかった push の回数」であり、未受理の記録であって loss ではない。
- host 配送では、lane がある限り落とさない。envelope の `dropped` には、DiagnosticsOS が host stream について報告する累積 loss を入れる。lane がある間は 0 である。lane の無い run の扱いは未決（§7 U4）。
- console 配送の欠落は、DiagnosticsOS が `linux.stdio.gap.v1`（kind `console_undelivered`）として、seq_first、seq_last、byte 数、累積 record 数を host へ送る。DisplayOS は `sink_seq` の飛びから欠落を検出し、画面に印を出す。
- 専用 sink の観測用 copy（§3.6）は、DisplayOS の KLog2 で `LossyWithCounter` の event として送る。欠落は viewer が `sink_seq` の飛びから範囲として示す。

### 3.4 byte の保持責任の移転（契約 3）

DiagnosticsOS を既定 stdio sink の唯一の consumer とする。1 record ごとに次の順で処理する。

1. prod を Acquire で読み、cons にある record header を検証する。version、stream、長さの範囲、読み取り可能か、`sink_seq` が期待値と一致するかを見る。
2. host 配送の KLog2 ring に、この record が chunk の回転も frozen slot の不足も起こさずに入るかを先に確かめる。入らなければ cons を進めずに止める（backpressure）。可変長の事前判定 API は、既存の `can_emit_pod_without_chunk_rotation` と `artifact_snapshot_freeze_blocked_by_backpressure` を可変長に広げて追加する。
3. `linux.stdio.v1` の event を host 配送の ring へ emit する。ここで保持責任を引き受ける。
4. console feed へ同じ V3 record を書こうとする。空きが無ければ console 側の欠落範囲を伸ばす。待たない。
5. cons を wire 長だけ SeqCst で進め、期待する `sink_seq` を +1 する。
6. `writer_waiting` が 1 なら 0 に戻し、`SYS_LOG_SINK_NOTIFY` を呼ぶ。
7. host の ACK（`artifact_accept_host_ack`）で chunk が committed になったら、その chunk の保持を解く。

- 手順 1 で検証に失敗したら、cons を進めない。`linux.stdio.gap.v1`（kind `source_invalid`）を送って stream を invalidated にする。owner が自分の sink を失効させる手段は現行に無い（§7 U6）。
- host 配送と console 配送は別々の進捗を持つ。host 配送の進捗は KLog2 chunk の ACK、console 配送の進捗は console feed の cons と DiagnosticsOS が持つ `console_next_seq` である。console が遅くても、host 配送も source の消費も止まらない。host が止まれば、DiagnosticsOS は source の消費を止める。console への配送は手順 4 にあるため、console もそこで止まる。console だけが先に進むことはない。
- DiagnosticsOS は、現行の log mesh の drain と同じく、loop の毎回に source を drain する。kernel から consumer への doorbell は Phase 1 では足さない。

#### `linux.stdio.v1`

新しい `KlogEventId::LinuxStdioRecord` の KLog2 V2 event とし、`emit_raw` で固定 header 64 B と data を続けて送る。class は `Diagnostic`、overflow policy は `overflow_policy_of` の明示列挙で `LosslessOrInvalidate` にする。Diagnostic class で lossless にする既存の例に `GpuProbeParentStateObserved` がある。producer kind は `KlogProducerKind::DiagnosticsOS` とする。

| offset | size | field |
| --- | --- | --- |
| 0 | 4 | sink_owner_pid |
| 4 | 4 | sink_id |
| 8 | 4 | sink_generation |
| 12 | 1 | stream（1、2） |
| 13 | 1 | flags（V3 record flags の写し） |
| 14 | 2 | data_len（1〜2,048） |
| 16 | 8 | sink_seq |
| 24 | 4 | pid |
| 28 | 4 | tgid |
| 32 | 4 | fd |
| 36 | 2 | counter_kind |
| 38 | 2 | 予約 0 |
| 40 | 8 | t_accept |
| 48 | 8 | counter_frequency_hz |
| 56 | 8 | host_lost_records_total（lane がある間は 0） |
| 64 | data_len | data |

- `linux.stdio.gap.v1`（`KlogEventId::LinuxStdioGap`、Diagnostic、LosslessOrInvalidate）は 48 B とする。sink の識別子 3 語、kind（u16: 1 `console_undelivered`、2 `source_invalid`、3 `host_lane_absent`）、予約、seq_first、seq_last、byte 数、kind ごとの累積 record 数を持つ。
- `linux.stdio.console_ack.v1`（`KlogEventId::LinuxStdioConsoleAck`、DisplayOS が送る、Diagnostic、LossyWithCounter）は 80 B とする。sink の識別子 3 語、予約、seq_first、seq_last、record 数、byte 数、digest 32 B を持つ。DisplayOS は console feed を drain するたびに、連続した範囲ごとに 1 件送る。
- 専用 sink の観測用 copy（`KlogEventId::LinuxStdioObservedCopy`、DisplayOS、Diagnostic、LossyWithCounter）は、`linux.stdio.v1` と同じ配置にする。event id を分けるのは、overflow policy が event id ごとに決まり、DisplayOS の stream を lossless の stdio で invalidate しないためである。
- envelope への写し方は次のとおり。`stream` は `stdio:<sink_owner_pid>/<sink_id>/<sink_generation>`、`producer` は `Linux{pid=<tgid>,fd=<stream>}`、`seq` は `sink_seq`（producer basis で、欠番は loss）、`t_origin` は `{domain: guest.VirtualCount, ticks: t_accept, frequency_hz}`（`TIME_PRESENT` が無ければ `unknown`）、`dropped` は `host_lost_records_total`。thread の pid と fd 番号は属性として残す。

#### 一致の確認

record の digest は、各 record について `sink_seq`（u64 LE）、stream（u8）、data_len（u16 LE）、data を連結し、seq の順に並べたものの sha256 とする。console 側の欠落範囲は除く。viewer は stream ごとに次を確かめる。

1. host の record は、最初の seq から連続している。`linux.stdio.gap.v1` の無い欠番は新形式 producer の契約違反であり、`capture_coverage` を fail にする。
2. console_ack の各範囲 [a, b] について、host の record から [a, b] を取り出して `console_undelivered` を除くと、record 数と digest が ack と一致する。
3. host の各 seq は、console_ack のどれか、`console_undelivered` のどれか、または最後の console_ack より後（pause 時点で配送中。`console_in_flight` として表示する）のいずれかに入る。
4. 2 か 3 が崩れたら `STDIO_CONSOLE_HOST_MISMATCH` として fail にする。

### 3.5 binding と既定 stream

- Kernel は Linux 経路で既定 sink を持たない。各 pid の明示かつ strict な binding（`PROC_STDOUT_SINK`）と、作成時と clone 時の継承（既存）だけを使う。誰を既定にするかは policy であり、Kernel の外に置く。
- DiagnosticsOS は起動時に既定 stdio sink を strict で登録し、capability を OrchestratorOS に渡す。渡す経路は未決（§7 U1）。
- OrchestratorOS は、起動時に自身をこの capability に bind する。spawn 時は、専用 sink の binding があれば従来どおり一時的に bind し、作成後は `restore_serial` の代わりに `restore_default`（DiagnosticsOS の capability への再 bind）を行う。失敗時に `SPAWN_STDOUT_SINK_ROUTE_POISONED` を立てる規則は変えない。
- binding の無い pid の stdio write は Unavailable、つまり `EIO` になる。DiagnosticsOS の登録より前に Linux process を spawn すると、その process の stdio は `EIO` になる。起動順は未決（§7 U2）。
- `linux_compat` の `sys_route_set(0)` に続けて Linux の write を呼ぶ caller（storage client の log 関数）では、その byte が自 pid の stdio stream に入るようになる。reserved pid は Linux dispatch で write を通さない（`linux_bridge::dispatch` の `reserved_legacy_passthrough_allowed`）ので、届くのは Linux に enrolled された process だけである。

### 3.6 既存の専用 sink（契約 4）

| sink | capability | 終了 | reset | 決定 | 理由 |
| --- | --- | --- | --- | --- | --- |
| DisplayOS の `STDOUT_RING`（64 KiB、sink 1 と動的 sink の二重登録） | DisplayOS | DisplayOS の group seal | `drop_pending` と再登録 | aarch64 では DiagnosticsOS の既定 sink に置き換え、DisplayOS console は console feed を購読する。`logsink` は削除する | consumer が console だけで host 配送が無い。owner を固定する理由がなく、二重登録の危険がある（§1.1-7、9） |
| `guest_command_output`（256 KiB） | DisplayOS executor | 同上 | executor の single-flight 境界 | 専用 owner を維持する。共通 envelope へは、既存の `KlogGuestCommandOutputChunkV1` を viewer が `kind=stdio` に射影して転送とする。fd は `unknown`（combined stream）とする | executor が output digest、`sink_dropped`、command identity を持ち、host への配送契約が既にある |
| gtk cold search、hello_world ×2、gio probe、endpoint mmio probe、gpu probe guest | DisplayOS executor | 同上 | executor が child の終了後に行う | 専用 owner を維持する。消費した record を DisplayOS が `LinuxStdioObservedCopy` として KLog2 へ送る | bytes が executor の verdict（解析、`is_empty`、`loss_count`）の入力であり、配送を別 service に依存させない |

- 専用 sink も V3 にする。backpressure の規則はすべての sink で共通である（Full なら writer が待つ）。現行は満杯時に UART へ溢れていたが、V3 では child が待つ。そのため executor は、child の終了か seal まで drain を続けなければならない。各 executor が実際にそうしているかは未決（§7 U11）。
- 親設計 §4 の「task ごとに違う ring 容量」は、既定 stream について 1 つにまとめる。専用 sink の容量は executor の verdict 契約の一部なので、各 executor のままとする（例: gio probe の `wire::OUTPUT_RING_BYTES`）。

### 3.7 viewer（`xtask observe`）の追従

- `linux.stdio.v1`、`linux.stdio.gap.v1`、`linux.stdio.console_ack.v1`、`LinuxStdioObservedCopy` の decoder を足し、§3.4 の一致確認を行う。
- guest command の output chunk を `kind=stdio`、fd `unknown` として射影する。
- `--export-stdio` は `stdio/<tgid>.out.log` と `.err.log` を stream ごとに書く。gaps には `record_boundary`（`WRITE_START` の位置を含む）、`console_undelivered`、`observation_copy_gap`、`source_invalid`、`host_lane_absent` を出す。
- V2 snapshot の decoder（`decode_stdout_ring_v2`）は、V2 の producer が無くなるので V3 の decoder に置き換える。実 run の capture は stdout ring の snapshot を保存していないので、置き換えで読めなくなる実 run data は無い（親設計 §10 改訂 6）。
- 段 0（`8a8c5b4de`）では V3 の decoder を追加し、V2 の decoder は残した。viewer は `stdout-ring*.bin` の magic で V2 と V3 を判別する。V2 の ABI と decoder の削除は、段 0 の commit 本文の Future work のとおり段 2 で行う。

## 4. 置換と削除（Pre-Maturity policy）

### 4.1 Phase 1 で削除するもの

行番号は `3be8da564` 時点のものである。

| 旧経路 | 現行 caller | 置換先 | negative guard |
| --- | --- | --- | --- |
| UART fallback（`write_stdout_routed` 内の `arch_uart_putc` の loop） | `path_fd_io.rs:1280-1294`。`arch_uart_putc`（`prelude_state.rs:138`、`:144`）の caller はこの loop だけ | §3.2 の errno | production の Kernel source に `arch_uart_putc` と `UART_FALLBACK_MAX_BYTES` が無いこと |
| 4,096 byte 打ち切り（`UART_FALLBACK_MAX_BYTES`） | `path_fd_io.rs:1263` | short write と分割 | 同上 |
| fd を持たない `write_stdout_routed(pid, buf, count)` | `path_fd_io.rs:2030`（fd 番号分岐）、`:2052`（`with_state_mut` 内の `FdKind::Std`） | `resolve_stdio_target` と `write_stdio` | `write_fd` に fd 番号の分岐が無く、`with_state_mut` の closure 内に `write_stdio` と `push_stdio_record` が無いこと |
| `route_for_pid` | `path_fd_io.rs:1265` だけ（x86_64 の定義と fallback mod は caller 0） | 削除 | 名前が source に無いこと |
| aarch64 の `try_push_for_pid`（bool） | `path_fd_io.rs:1275` | `push_stdio_record` | aarch64 の log module に bool を返す push が無いこと |
| stdout ring V2 の ABI（`STDOUT_RING_*_V2`、`StdoutRingHeaderV2`、関数群） | Kernel の log の両 arch、DisplayOS の `stdout_ring.rs` と `output_capture.rs`、`observe.rs` の `decode_stdout_ring_v2` とその fixture | V3 | `abi` の test で V2 の名前が無いこと。既存の `mapping_lease/tests.rs` の `try_push_sink` 順序 guard は V3 の名前（`full_refusals`、`stdio_ring_producer_available_bytes_v3`）に更新する |
| DisplayOS の `logsink::register_and_bind`（非 strict の登録、数値 bind、`sys_route_set(1)`） | `boot/init.rs:254` | 削除（二重登録の解消） | `logsink` module が無いこと |
| `sys_log_bind_serial`（= `sys_log_bind(0)`） | `request_v1.rs:798`、`request_v2_inner.rs:1633`、定義は `api.rs:1402` | `restore_default` | 名前が source に無いこと |
| 非 strict の `SYS_LOG_REGISTER_SINK` と数値の `SYS_LOG_BIND` | 上の 2 行の削除後は caller 0 | strict だけ | Kernel が legacy 形式を `EINVAL` で拒否する負例 |

各 Kernel source の変更では、`xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt` の digest と edge を同じ変更で更新する。

### 4.2 残す旧経路（x86_64 の native write に限る）

| 旧経路 | 具体的な現行 caller | 削除条件 | 診断境界 |
| --- | --- | --- | --- |
| x86_64 native `SYS_WRITE` の fd 1 の ring push、512 byte 切詰め、serial fallback | `kernel/src/arch/x86_64/syscall/handlers/prelude_io.rs` の `try_push_for_pid` 2 箇所 | §7 U8 が決まるか、Phase 2 で native の文字 log を KLog2 へ移した時点 | `acceptance_eligible=false`。ring に書く record は V3（stream 1、`TIME_PRESENT` 0） |
| `DEFAULT_SINK_ID`、`LEGACY_SINK_ID`、`SYS_EXO_BIND_STDOUT` | 上の x86_64 push、DisplayOS の `stdout_ring::init_and_bind`（x86_64 に cfg で限る） | 同上 | aarch64 の Linux 経路からは読まないことを source guard で固定する |
| `SYS_ROUTE_SET` と `PROC_STDOUT_ROUTE` | x86_64 push の serial 選択。aarch64 では読む caller が無く、継承の copy だけが残る。呼ぶ側は DisplayOS（`serial.rs`、`log/serial.rs`、`host/syscall.rs`、`boot/init.rs`、`runtime/loop.rs`、`shell_loop_verify.rs`、`step_input.rs`、`builtins_autoscript.rs`、`dispatch.rs`）、NetworkOS `serial.rs`、DiagnosticsOS `serial.rs`、StorageOS `log/serial.rs`、`kagiroi_rt` `io.rs`、`linux_compat`（`api.rs`、`storage_client.rs`、`storage/unified_log.rs`、`storage/client/mod.rs`） | Phase 2 で native の文字 log の macro を KLog2 化し、呼ぶ側が 0 になった時点 | 同上 |

aarch64 の DisplayOS console は、`stdout_ring` を読む箇所（`shell/commands/dispatch.rs`、`runtime/tasks/udp_sched_demo.rs`、`runtime/loop/shell_task_impl/step_tick/bootstrap.rs`、`shell/commands/builtins_autoscript.rs`）を段 3 で console feed の読出しに置き換える。`STDOUT_RING` の module は x86_64 だけで compile する。片方の arch でだけ使われなくなった経路を、両 arch に残すことはしない。

### 4.3 rollback anchor

設計の anchor は `3be8da564` とする。実装の各段は、段の直前の commit を anchor とする（§5.2）。

## 5. 段階と確認

### 5.1 確認 case（契約 5）

| case | fixture | 期待結果 |
| --- | --- | --- |
| 満杯、blocking | Kernel log test。小さい capacity の sink を `install_sink` で作り、consumer を止める | writer が待機し、待機中は §3.2 の表の lock と guard を何も持たない。cons を進めて notify すると再開し、byte 順が保たれる。`full_refusals` は 1 以上で、loss は 0 |
| 満杯、non-blocking | 同上。`O_NONBLOCK` は暗黙の fd 1 に `F_SETFL` で付ける | 受理 0 なら `EAGAIN`。一部だけ入れば short write。`O_NONBLOCK` が保存される |
| owner の終了 | 待機中に owner group の seal を行う | 待機者が起き、`EIO` を受ける。seal が `SinkOperationsPending` で失敗しない |
| route の失効 | sink を退役させ、同じ id を新しい generation で再登録する | 古い binding の writer は `EIO` を受け、新しい generation の ring に古い seq の record は入らない |
| `dup` 後の 2 本の fd | `dup(1)` で得た fd 5、`dup2(1, 2)`、通常 file への `dup2(file, 1)` | fd 1 と fd 5 の record は stream 1、fd 欄 1 と 5、同じ sink で、write 順に seq が続く。`2>&1` では fd 2 の write が stream 1 になる。file に付け替えた fd 1 の byte は file に入り、sink には入らない |
| 下流の片方だけの停止 | DiagnosticsOS の consumer の host test。console feed を止める場合と host の ACK を止める場合 | console を止めると、host は全 record を受け、`console_undelivered` の範囲が記録され、writer は止まらない。ACK を止めると、retention が満杯になった後に source が満杯になり、writer は待つか `EAGAIN` を受ける。console だけが先へ進むことはない |
| 分割 | 5,000 byte の write と、record をまたぐ writev | record は 2,048、2,048、904 byte で、最初の record にだけ `WRITE_START` が付く。writev では、受理が 1 byte 以上あれば defer しない |
| EFAULT | 末尾が unmap された buffer | 受理済みの byte 数を返し、次の write が `EFAULT` を受ける |
| poll | 満杯の sink に対する poll と epoll | 満杯の間は `EPOLLOUT` が立たず、notify で立つ |
| header 不正 | owner が magic を壊す | `EIO`。ring に書き込まない |
| 通常出力の一致 | fixed GTK 1 run | console_ack の digest が host の record と一致する。`--export-stdio` の out と err は、host の record を tgid と stream ごとに連結したものと一致し、`t_origin` が known になる |

### 5.2 実装の段取り

各段の gate は、[workflow-gates.md](../ops/runbooks/workflow-gates.md) の Kernel Native Check（host lib test、待機系の core を変える段では `host-registered-wait-contract`、両 arch の `--bin kagiroi_kernel --features kernel-build`）、`cargo fmt --check`、boundary inventory、`check boundary-policy`、docs gate set（`docgen doc-index`、`check doc-lint`、ABI を変える段では `check abi-docs`）とし、すべて broker 経由で 1 flight ずつ実行する。guest に効く段は、既存の fixed GTK 導線で新しい source を 1 run 走らせ、retry 0 で閉じる。

| 段 | 内容 | 追加の gate | effect_class |
| --- | --- | --- | --- |
| 0 | `abi/src/log.rs` の V3 と codec の負例、`observe` の V3 decoder と fixture | abi と xtask の native test | `observation_timeline_phase1_stdio_abi` |
| 1 | Kernel の `push_stdio_record`、型付き結果、`sink_seq`、待機者集合、`SYS_LOG_SINK_NOTIFY`、seal 時の起床、x86_64 の V3 framing | §5.1 の満杯、owner の終了、route の失効の Kernel test | `observation_timeline_phase1_stdio_kernel_push` |
| 2 | Linux 経路の `resolve_stdio_target`、`write_stdio`、戻り値、writev、fcntl、poll と epoll。UART fallback、`write_stdout_routed`、`route_for_pid`、aarch64 の `try_push_for_pid` の削除と negative guard | dup、分割、EFAULT、poll の test | `observation_timeline_phase1_stdio_kernel_write` |
| 3 | DiagnosticsOS の consumer と host stream と console feed、OrchestratorOS の `restore_default`、DisplayOS の console feed 購読と console_ack、`logsink` と `sys_log_bind_serial` と非 strict 形式の削除 | DiagnosticsOS、DisplayOS、OrchestratorOS、`linux_compat` の native test、fixed GTK 1 run | `observation_timeline_phase1_stdio_collection` |
| 4 | 専用 sink の V3 化と観測用 copy の転送、executor の drain 条件の確認、viewer の一致確認と export | DisplayOS と xtask の native test、fixed GTK 1 run | `observation_timeline_phase1_stdio_viewer` |

- 段 3 は、§7 の U1〜U4 と U9 が決まってから始める。段 0〜2 は、それらに依存しない。
- authorization_mode は、利用者の承認までは `design_proposal_pending_user_approval` とする。承認後は承認された範囲に限る。各段の rollback anchor は段の直前の commit とする。
- 停止条件は次のとおり。typed block。新しい crash、hang、または writer が起きないまま待ち続けること。両 production bin の compile 失敗。新形式 producer の契約違反（gap record の無い欠番、`STDIO_CONSOLE_HOST_MISMATCH`）。seal の後に待機者が起きないこと。boundary-policy の失敗。いずれかが出たらその段を止め、一次 artifact と理由を共有する。

## 6. 範囲・境界・停止条件

- effect_class は `observation_timeline_phase1_stdio_design`、authorization_mode は `design_proposal_pending_user_approval`、rollback anchor は `3be8da564` とする。
- Exokernel 境界: Kernel に足すのは、Kernel が write の時点で知っている事実の framing（pid、tgid、fd、stream、seq、時刻）、型付きの投入結果、待機者の登録と起床（`SYS_LOG_SINK_NOTIFY` と seal 時）、UART fallback の削除だけである。既定 sink の選択、保持、retry、drop、console への配送は Kernel に置かない。保持と配送の方針は DiagnosticsOS、既定 binding は OrchestratorOS が持つ。
- Proof Boundary: `linux.stdio.*` と viewer の出力は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` とする。console の表示、serial text、agent の自己報告を一致の根拠にしない。一致は host が受けた record と console_ack の digest だけで判定する。
- 停止条件は §5.2 のとおりとする。旧形式に由来する `partial` は停止条件にしない。

## 7. リスクと未決

リスク:

- backpressure によって、DiagnosticsOS か host の停止が Linux writer の待機として表れる。これは契約どおりの挙動だが、hang に見える。§5.2 の停止条件で扱う。
- 4 KiB の専用 sink では、溢れた分を UART に流す代わりに child が待つようになる。executor が drain を止めると、child の終了を待つ executor と、drain を待つ child が互いに待つ。
- 動的に登録できる sink は 6 本（`reserve_dynamic_sink`）で、専用 sink 7 instance と既定 sink 1 本を同時には登録できない。専用 sink は executor の初回 capture のときに遅延して登録するので、同時に何本要るかは run の構成で決まる。`logsink` の削除で 1 本空き、既定 sink で 1 本使う。
- push ごとの custody の page 確認（最大 64 page）が、record 数に比例して増える。段 1 で計測し、header と書く page だけに絞る最適化は別に判断する。
- Linux の write を使う `linux_compat` の storage log が、Phase 2 までは自 pid の stdio として console と host に出る。
- dup した fd 間で `O_NONBLOCK` を共有しない（fd ごとの flags を dup の時点で複製する現行の差）。Phase 1 では変えない。

未決（code からは決められない点と、何を確かめれば決まるか）:

| # | 未決 | 確かめること |
| --- | --- | --- |
| U1 | DiagnosticsOS の strict capability を OrchestratorOS へ渡す経路 | spawn ring の control entry（`bootstrap_ring_transport.rs` の `register_spawn_stdout_sink_binding` は DisplayOS が所有し、1 回で消費される）を常設の binding に広げるか、BootInfo の TLV で渡すか |
| U2 | DiagnosticsOS の sink 登録が、最初の Linux spawn より前に終わるか | OrchestratorOS の起動順と、DiagnosticsOS の起動の完了を知る手段 |
| U3 | DiagnosticsOS の host lane | 既定 build で DiagnosticsOS に export grant を与える経路（feature `input-bootstrap-export` の `InitialImageExportBootGrantV1` が先例）と、host の capture（`mac_graphics_capture.rs`）が 2 つ目の producer を見つける規則 |
| U4 | host lane の無い run での保持責任 | lane の有無を DiagnosticsOS が起動時に知る手段。無い場合に `host_lane_absent` として console だけに配るか |
| U5 | custody の capture 失敗が一時的なことがあるか | `acquire_mutation_guard_for_root` の `Busy` が、通常運用で sink の ring に起こりうるか。起こりうるなら、待てるようにするための起床源が要る |
| U6 | source record が不正なときの sink の失効 | 現行で失効させる手段は owner group の終了 seal だけである。owner が自分の sink を失効させる syscall を足すか、DiagnosticsOS を終了させるか |
| U7 | stdio stream の `end` を出す契機 | fixed GTK の capture 終了時に、`transport_closure` を complete にするための flush と `end` の要求を、host から出せるか |
| U8 | x86_64 native write の ring 表示を残すか | x86_64 の DisplayOS console で native process の出力を見る運用があるか。利用者の判断事項である |
| U9 | console feed の memory の用意 | DiagnosticsOS→DisplayOS の共有 page を、`log_ring_caps` と同じく BootInfo で配るか、実行時に grant するか |
| U10 | DiagnosticsOS の wake の頻度と throughput | `diag_wait` の TIMER0 の周期。不足するなら、kernel から consumer への doorbell を別に足すか判断する |
| U11 | 専用 sink の executor が child の終了まで drain を続けるか | `gio_probe.rs`、`endpoint_mmio_probe.rs`、`gpu_probe/guest.rs`、`hello_world_process.rs`、`gtk_cold_search119.rs`、`guest_command_executor.rs` の drain loop の終了条件 |
| U12 | ring snapshot に sink の owner pid、sink id、generation を記録する規約 | snapshot を保存する capture path（親設計 §10 改訂 6 の既知の制限）を足すときに、capture path 自身が記録するか sidecar に書くか。段 0 には記録する経路が無く、viewer は stream を `stdio:unknown/unknown/unknown@<file>` とする。file 名から読む規約は、書く側が無く推測になるため段 0 で採らなかった（`8a8c5b4de` の commit 本文） |

## 8. 完了条件と rollback

- 完了: 親設計 §5 の「1 stdio」行の確認が fixed GTK 1 run と §5.1 の fixture で成り立ち、§4.1 の旧経路が削除され、negative guard が入った時点。§4.2 の旧経路は、caller と削除条件が明示されたまま残ってよい。
- rollback: 一次情報で回帰を確認した場合だけ、`docs/ops/runbooks/rollback-runbook.md` に従って段単位で `git revert` する。UART fallback の復活は revert によってのみ行い、並存はさせない。

## 9. 関連文書

- `docs/plans/observation-timeline-v1-20261024.md`（親設計。§3.2、§3.5、§5.1）
- `docs/plans/unified-stop-record-v1-20261024.md`（counter と counter kind の扱い）
- `docs/plans/unified-primitives-inventory-v1-20261024.md`（観測経路の primitive と inventory rule）
- `docs/plans/build-broker-rust-redesign-v1-20261024.md`（gate の実行経路）
- `docs/specs/klog2_binary_trace_v1.md`、`docs/specs/artifact_transport_v1.md`、`docs/specs/abi.md`（現行の wire と syscall）
- `docs/ops/runbooks/workflow-gates.md`（gate matrix と Kernel Native Check）

## 10. 改訂履歴

- 2026-10-25 初版。親設計 §5.1 の Phase 1 契約 1〜5 を、`3be8da564` の code に基づいて閉じた。読み取りだけで行い、build と guest の実行はしていない。
- 2026-10-25 改訂 2: §11 に進捗節を追加し、段 0 の統合（`f883fe06e`）と実装で確定した差分を記した。§3.4 の `t_origin` の domain を、段 0 の viewer と停止記録の表記に合わせて `guest.VirtualCount` に揃えた。§3.7 に V2 decoder を段 2 まで残すことを追記し、§7 に未決 U12（snapshot の sink identity の記録規約）を加えた。

## 11. 進捗（2026-10-25 時点）

2026-10-25 時点の開発ブランチの git log と code で確認できた事実だけを書く。commit ID は公開前の履歴のもので、このリポジトリには無い。状態は `完了`、`進行中`、`未着手`、`待ち`（依存が解けるまで着手しない）の 4 値とする。完了の証跡は各 merge commit の本文にある。本節は受入や release proof を主張しない。

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| 詳細設計（本書） | 完了 | merge `b3919f8d3`（本体 `619daea5c`） | 読み取りだけで閉じた（§10） | なし |
| 段 0 ABI と viewer の V3 decoder | 完了 | merge `f883fe06e`（本体 `8a8c5b4de`） | 証跡は merge commit 本文。`abi` と `observe` の test、両 arch の production bin の check（rootfs 付きの別 workspace）は pass と記録されている。`check boundary-policy` は macOS の既知の pre-exec typed block で、当時の短い診断は未実施である。V3 の producer はまだ無い（caller 0） | なし |
| 段 1 Kernel の push | 待ち | ― | `push_stdio_record`、型付き投入結果、`sink_seq`、待機者集合、`SYS_LOG_SINK_NOTIFY`、seal 時の起床、x86_64 の V3 framing（§5.2） | A5（`docs/plans/execution-set-retirement-v1-2026-07-12.md` の A5。別セッションの clone / exit_group 作業）の共有ブランチへの merge |
| 段 2 Linux の write 経路 | 待ち | ― | `resolve_stdio_target`、`write_stdio`、戻り値、writev、fcntl、poll と epoll。UART fallback などの旧経路の削除と negative guard。V2 の ABI と `decode_stdout_ring_v2` の削除（`8a8c5b4de` の Future work） | 段 1、A5 の merge |
| 段 3 収集 | 待ち | ― | DiagnosticsOS の consumer、host stream、console feed、OrchestratorOS の `restore_default`、DisplayOS の console feed 購読と console_ack、`logsink` と `sys_log_bind_serial` と非 strict 形式の削除 | §7 の U1〜U4 と U9 の確定（§5.2）、段 2 |
| 段 4 専用 sink と viewer | 未着手 | ― | 専用 sink の V3 化と観測用 copy、executor の drain 条件（§7 U11）、viewer の一致確認と export | 段 3 |

段 0 の実装で確定した差分（`abi/src/log.rs`、`xtask/src/cmd/observe.rs`）:

- `STDIO_RING_MIN_CAPACITY_BYTES_V3` は §3.3 のとおり 81 だが、`stdio_ring_capacity_is_valid_v3` は 81 以上かつ 8 の倍数（`STDIO_RING_HEADER_ALIGN_V3`）を要求する。有効な capacity の最小値は 88 である。
- record header の `sink_seq` が 0 なら不正とする。`TIME_PRESENT` の無い record で `t_accept` が 0 でなければ不正とする。
- ring header の `counter_kind` と `counter_frequency_hz` は、両方 0（時刻なし）か両方非 0 でなければ不正とする。`writer_waiting` は 0 か 1 だけを受け付ける。
- ring snapshot には sink の owner pid、sink id、generation を記録する経路が無い。viewer は stream を推測せず、`stdio:unknown/unknown/unknown@<file>` という明示の値にする。§3.4 の `stdio:<sink_owner_pid>/<sink_id>/<sink_generation>` は段 3 の `linux.stdio.v1` に使う。記録規約は §7 U12 とした。
- `t_origin` の domain は `guest.<CounterKind の名前>` で、aarch64 では停止記録と同じ `guest.VirtualCount` になる。§3.4 の表記をこれに揃えた。
- V2 の ABI と decoder は残した。viewer は magic で V2 と V3 を判別する。削除は段 2 で行う（§3.7）。

---
doc_id: PLAN-UNIFIED-STOP-RECORD-V1-20261024
type: design
status: implementation
title: Kernel停止を単一機構へ束ね、停止したcoreが必ず説明される統一停止記録
version: 2026-10-25
owner:
  - kernel
  - proof
  - xtask
source_of_truth: docs
applies_to:
  - abi/src/stop_record.rs
  - kernel/src/stop/mod.rs
  - kernel/src/stop/mirror.rs
  - kernel/src/stop/reason.rs
  - kernel/src/sync.rs
  - crates/kagiroi_artifact_stream_host/src/stop_verdict.rs
  - xtask/src/cmd/stop_record.rs
  - xtask/src/cmd/kernel_terminal_park_inventory.rs
  - gen/kernel_stop_reasons.json
  - kernel/src/sched/execution_retirement.rs
  - kernel/src/proc/arch/aarch64.rs
  - kernel/src/proc/arch/x86_64.rs
  - kernel/src/memory/mapping_lease.rs
  - kernel/src/sched/waitset.rs
  - kernel/src/arch/aarch64/entry.rs
  - kernel/src/arch/aarch64/exception.rs
  - kernel/src/arch/x86_64/entry.rs
  - abi/src/execution_rejection.rs
  - abi/src/image_replacement_timing.rs
  - xtask/src/qemu/run_parts/mac_graphics_capture.rs
related_tests:
  - abi/src/stop_record.rs
  - kernel/src/stop/mirror.rs
  - kernel/src/sync.rs
  - crates/kagiroi_artifact_stream_host/src/stop_verdict.rs
  - xtask/src/cmd/kernel_terminal_park_inventory.rs
  - kernel/src/proc/image_replacement_timing.rs
  - kernel/src/memory/mapping_lease/fatal_page_fault_observation.rs
  - abi/src/execution_rejection.rs
supersedes: []
validated_at:
  commit: 5969f0bbb
  ci_job: pending
replaced_by: null
generated_from: null
acceptance_eligible: false
release_proof: false
direct_merge: false
---
# 統一停止記録 V1 設計案

## 0. 要約

Kernel の「停止」を単一の primitive に束ね、その入口が「機械が停止時点で知っていること」を型で強制して固定 wire へ記録し、host 側 verdict が「説明されていない停止 core がある」こと自体を fail にする。これにより、停止するたびに失敗枝ごとの record・Site・codec・decoder を足す現在の反復を構造的に終わらせる。本書は設計案であり、実装・受入・release proof を主張しない。

## 1. 問題の定義と現状の証跡

2026-10-24 時点の `kernel/src` と `abi/src` を読んだ結果、停止原因が確定しない構造は次の 4 点に集約される。

### 1.1 停止入口が分散し、記録の有無が入口ごとに違う

| 入口 | 位置 | 停止前に残すもの |
| --- | --- | --- |
| Proc invariant 停止 | `kernel/src/proc/arch/aarch64.rs` `proc_group_exit_preclaimed_fail_stop` | `execution_rejection` row（site28、track_caller の line/column） |
| Mapping lease 終端 | `kernel/src/memory/mapping_lease.rs` `mapping_lease_terminal_fail_stop` | なし（quarantine 後に wfi） |
| Mapping lease quarantine 付き | 同 `quarantine_mapping_lease_terminal_and_fail_stop` | 専用 atomic 4 語（reason/reservation/root/pid） |
| waitset 終端 | `kernel/src/sched/waitset.rs` `waitset_terminal_fail_stop` | なし |
| 共通 extern C 終端 | `kernel/src/sched/execution_retirement.rs` `__kagiroi_terminal_invariant_fail_stop` | per-core terminal cleanup quarantine 語のみ |
| panic / alloc_error | `kernel/src/arch/aarch64/entry.rs` | serial text（`[PANIC]` / `[ALLOC-ERROR]`） |
| EL1 同期例外終端 | `kernel/src/arch/aarch64/exception.rs` | serial text（`[EXC]`）と `KAGIROI_EL1_FATAL_V1` |
| x86_64 の各 fail_stop | `kernel/src/proc/arch/x86_64.rs` ほか | なし（spin_loop / hlt） |

kernel 非テストの never-return 関数は 124、`*_fail_stop` 系は約 20、生の `wfi` ループは 16 箇所ある。serial text は AGENTS.md の Proof Boundary により証跡にならない。

### 1.2 記録の設計が「著者が重要だと推測した field」を site ごとに型付けしている

`abi/src/execution_rejection.rs` は global な `Site` enum、site ごとの `reason_valid` 表、3 row 共有の 16 語 record を持つ。新しい失敗枝を観測するたびに Site 追加、reason 表、codec 負例、host decoder、Python preflight、fixture を同時更新している。停止用途の別 symbol も `KAGIROI_FATAL_PAGE_FAULT_FAILURE_V1`、`KAGIROI_EL1_FATAL_V1`、`KAGIROI_NATIVE_HEAP_FAILURE_V1`、`KAGIROI_SCHED_CONFIG_FAILURE_V1` など 10 個に分かれ、それぞれ magic/version/decoder を持つ。副コアの最初の切替（`docs/plans/gtk-idle-dispatch162-20261023.md`）を調べたときも、v10 群、v11 群、v12 三群、v2 UserExceptionStop register、site26、site27、site28 と、この追加を繰り返した。

### 1.3 共有 3 row の first-wins が停止原因を消す

同じ category row を複数 site が共有し「最初の記録を保持し上書きしない」ため、先行する非致命 record が row を占有すると停止時の原因は書けない。結果として毎回「empty は無故障証明ではない」と注記する必要が生じる。

### 1.4 停止と record が束縛されておらず、hang は記録ゼロ

record は caller が任意に書き、host は pause 後の PC/LR を sealed ELF で symbolize し、推測で突き合わせる。複数枝が同一 call へ合流すると LR では区別できない（candidate17/22/25）。hang は停止ではないため record がなく、lock owner も無記録で、循環待ちは手作業の disassembly 読解で推定している（candidate12/20）。

## 2. 保証したい不変条件

pause 時点の全 core について、次のいずれかが structured witness として成立する。

1. idle loop にいる（idle 入口は固定 symbol で識別できる）。
2. 停止 primitive の中にいて、その core の stop slot が `Complete` である。
3. 停止しておらず、progress slot の stamp が host deadline 内にある。

いずれにも該当しない core が 1 つでもあれば、host verdict は `UNEXPLAINED_STOP` となり、その core の PC と slot 状態を出力して fail-closed に止まる。この条件を満たさない停止は「機構側の穴」であり、個別 record の追加ではなく primitive・gate 側の修正で閉じる。

## 3. 範囲・境界・停止条件

- effect_class=`unified_kernel_stop_record_mechanism`、authorization_mode=`design_proposal_pending_user_approval`、rollback anchor=`81794fd20`。
- Exokernel 境界: primitive は「record を書いて park する」だけの mechanism である。retry、fallback、deadlock 解決、policy、timeout の緩和、成功条件の変更を持たない。lock 待ち witness も観測のみで待ち順序や所有権を変えない。
- Proof Boundary: 本機構の artifact は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`、`direct_merge=false` を固定する。停止原因の確定は acceptance や release proof ではなく、次の修正の一次情報である。
- 非範囲: 停止しない rejection の観測（copy row、return row 等の errno 変換観測）は本機構の対象外とし、非 terminal observation として現行 ABI に残す。KLog2/WPSC の libOS 側の停止記録は別領域であり、本書は Kernel 停止のみを扱う。
- 停止条件: 各 phase で typed block、新 crash/hang、両 production bin の compile 失敗、inventory gate の未説明 wfi 検出が出た場合は当該 phase を止めて一次 artifact と理由を共有する。無変更再実行はしない。

## 4. 最小設計

### 4.1 単一停止 primitive

```text
#[cold] #[track_caller] #[inline(never)]
pub(crate) fn kernel_stop(class: StopClass, domain: StopDomain, reason: u32, held: &[(u16, u64)]) -> !
```

- Kernel 内で terminal な `wfi` / `hlt` ループを持つ関数は `kernel_stop` と idle 入口の 2 つだけにする。
- 処理順は固定する: 自 core の stop slot を `Empty→Writing` に CAS、header の `stop_seq` を fetch_add、`Location::caller()`、held 値、counter、HW context、FP chain を書く、`Writing→Complete` を Release で公開、既存の terminal cleanup quarantine を呼ぶ、割込 mask、park。
- 同一 core での再入（停止処理中の例外）は slot が `Writing` のままになることを許容し、再入側は書かずに park する。host は `Writing` を partial として報告する。
- `__kagiroi_terminal_invariant_fail_stop` は extern C 線形化名として残すが、本 primitive の C ABI そのものとし、別実装や shim にしない。
- lock を取らない。slot は per-core 単一 writer の `AtomicU64` 配列で、heap・Mutex・Proc lookup に依存しない。
- 記録順は「記録してから quarantine」で、現行 site28 の判断（caller 位置を quarantine 前に保存する）を全停止に一般化する。

### 4.2 wire: `KAGIROI_STOP_V1`

固定 symbol 1 つ。header 8 語、core ごとに stop slot 64 語と progress slot 16 語、4 core 固定で合計 2,624 B。語は 8 B little-endian。

header:

| 語 | 内容 |
| --- | --- |
| 0 | magic `KSTOP001` |
| 1 | version 1 |
| 2 | core capacity 4 |
| 3 | stop slot 語数 64、progress slot 語数 16 をパック |
| 4 | boot identity（既存 boot nonce。未取得は 0 と presence bit） |
| 5 | global `stop_seq`（fetch_add、最初の停止が 1） |
| 6 | build flags: frame pointer 有効、diagnostic build、LockWaitBound 有効 |
| 7 | 予約 0 |

stop slot（core ごと 64 語）:

| 語 | 内容 |
| --- | --- |
| 0 | state 0 Empty / 1 Writing / 2 Complete |
| 1 | `stop_seq` |
| 2 | `StopClass` |
| 3 | core id |
| 4 | file id（source path 文字列の 64-bit digest。host が同 source generation で解決） |
| 5 | line |
| 6 | column |
| 7 | `StopDomain` |
| 8 | reason code（domain 内 enum の discriminant） |
| 9 | presence mask（語 10..57） |
| 10 | 停止時 counter（CNTPCT 等 raw tick、単位を明示） |
| 11 | その core の observed current PID（lookup せず、既に手元にある値のみ） |
| 12..27 | held 値 8 組（key u16、value u64）。判断時に保持していた入力だけを投影し、事後 lookup しない |
| 28..35 | FP chain return address 8 段 |
| 36..41 | HW context: ESR / FAR / ELR / SPSR / SP / LR（x86 は arch tag を語 42 に置き同欄へ RIP / CR2 / error code / RFLAGS / RSP / 戻り先） |
| 42 | arch tag と Secondary の cause core |
| 43..47 | LockWaitBound 用: lock id、owner core、owner file id、owner line、待ち開始 tick |
| 48..63 | 予約 0 |

progress slot（core ごと 16 語、停止前も更新する単一 writer）:

| 語 | 内容 |
| --- | --- |
| 0 | seq（更新ごとに +1） |
| 1 | phase: ExceptionEntry / SyscallDispatch / UserReturn / Idle / LockWait / Stopped |
| 2 | observed PID |
| 3 | syscall nr |
| 4 | tick |
| 5 | 待機中 lock id（0 は待機なし） |
| 6 | 待機開始 tick |
| 7 | 待機 caller file id |
| 8 | 待機 caller line |
| 9..15 | 予約 0 |

### 4.3 閉じた class と開いた site/reason

- `StopClass` は小さく閉じた enum に固定する: Invariant、Panic、HwException、AllocError、Quarantine、Secondary、LockWaitBound、BootReject。新しい失敗枝で class は増やさない。
- site は global enum にしない。site は (source generation、file id、line、column) の組であり、`#[track_caller]` が compiler 由来で与える。
- reason は domain ごとの `#[repr(u32)]` enum とし、名前は build 時に `gen/` 配下へ生成する辞書（domain、discriminant、variant 名、定義 file:line）で host が解決する。Kernel は文字列を持たない。辞書は source generation digest に束縛し、不一致なら host は `foreign_source` として数値のまま出す。
- これにより新しい失敗枝の追加は「domain enum に variant を 1 つ足す」だけになり、ABI・codec・decoder・preflight は変わらない。

### 4.4 FP chain と HW context

- kernel target に frame pointer を強制し、primitive 自身が自 core の FP chain を最大 8 段歩く。歩行範囲は `KAGIROI_EL1_FATAL_V1` と同じ per-core normal/emergency stack 境界内に限り、16 B 整列と範囲外で打ち切る。
- これは「複数枝が同じ機械命令へ合流し LR で区別できない」問題を site 単位の対処ではなく全停止で解く。
- HwException では例外入口で読める ESR/FAR/ELR/SPSR/SP/LR をそのまま入れ、user 領域は読まない。

### 4.5 lock 待ち witness と progress stamp

- `spin::Mutex` を同一 API の newtype `WitnessMutex` で包み、定義側の型だけを置換する。契約: contended な acquire に入るとき自 core の progress slot 語 5..8 を書き、acquire 成功時に lock 内の owner 語（owner core、owner file id、owner line）を書き、release 時に 0 へ戻す。非競合 acquire の追加 store は owner 語 1 回のみ。
- host は pause 後、各 core の「待機中 lock id」から lock の owner 語を読み、wait-for graph を data として出す。循環の有無を推定でなく記録から判定できる。
- 診断 build 限定で、待機 tick が bound を超えたら `kernel_stop(LockWaitBound)` へ変換する。release / strict path には入れず、timeout を pass 条件にしない。bound 超過は原因ではなく「hang を停止に変換した」class であり、verdict は owner 側の記録を主原因候補として出す。

### 4.6 host decoder と `StopVerdictV1`

- 1 symbol、1 decoder、1 verdict。既存の verified RAM FD と sealed ELF digest に束縛して `KAGIROI_STOP_V1` を読む。
- `StopVerdictV1` は run identity、kernel digest、source generation、各 core の状態（Idle / Stopped / Progressing / Partial / Unexplained）、decode 済み record、辞書解決した reason 名、symbolize 済み FP chain、wait-for edge、`coverage=complete|unexplained` を持つ。
- 完全性 guard: 第 2 節の条件を満たさない core があれば `UNEXPLAINED_STOP` で fail-closed。既存の paused-kernel-symbols 診断は主観測から cross-check へ降格する。
- verdict は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を固定する。

### 4.7 強制 gate

- source guard: `asm!("wfi"` と `hlt()` を含む無限ループは `kernel_stop` と idle 入口以外で禁止し、既存 inventory と同じ fail-closed 検査にする。
- sealed ELF guard: candidate7 で導入した fatal 実 call graph 検査を拡張し、production ELF の terminal loop が allowlist 2 symbol の内部にだけ存在することを確認する。
- 両 production bin（`--bin kagiroi_kernel --features kernel-build`、両 arch）を gate に含める。

## 5. 既存機構との関係と置換

Pre-Maturity Legacy Policy に従い、互換 shim・dual-read・暗黙 fallback は作らず置換する。

| 現行 | 扱い | 削除条件 |
| --- | --- | --- |
| `*_fail_stop` 約 20 関数、panic / alloc_error / `[EXC]` 終端、`rejected_secondary_park` | `kernel_stop` 呼出へ付け替え | 呼出側 0、inventory gate が allowlist 外 wfi 0 を確認 |
| `execution_rejection` の停止用途 site（UserExceptionStop、RegisteredWaitInvariant、FreshProcAbortInvariant、ProcInvariantStop） | stop slot へ移し Site から削除 | 同等 record を verdict が出す native 負例と同 run binding の確認後 |
| `execution_rejection` の非 terminal 観測 site（copy / return / waitset 登録等） | 残す | 対象外 |
| `MAPPING_LEASE_TERMINAL_QUARANTINE_*`、`PROC_TABLE_GROUP_EXIT_QUARANTINE_*` の診断専用 atomic | held 値へ移し削除 | 現行 reader 0 の確認 |
| per-core terminal cleanup quarantine 語 | 残す（resume 機構の状態であり診断ではない） | 対象外 |
| `KAGIROI_EL1_FATAL_V1` | HwException として stop slot へ統合し削除 | host decoder 切替と負例の確認後 |
| serial `[PANIC]` / `[EXC]` 出力 | 残す（diagnostic fallback） | 対象外 |

## 6. 段階と gate

各 phase は native（broker `authority-free-local-diagnostic`）、format-check、両 production bin、inventory/docs を通過し、guest を要する phase は新 source 1 run / retry 0 の既存 fixed GTK 導線で確認する。

- Phase 0: kernel target の frame pointer 強制。sealed ELF で frame layout を確認し、既存 stack-capacity 解析に対する増分を記録する。
- Phase 1: `abi/src` に stop record の wire と codec、Kernel に `KAGIROI_STOP_V1` static と `kernel_stop`、xtask に decoder と `StopVerdictV1`、`gen/` に reason 辞書生成を追加する。既存 11 caller の extern C 終端を primitive の C ABI へ束ねる。
- Phase 2: 第 5 節の付け替えを行い、停止用途 site と診断専用 atomic を削除する。x86_64 も同 primitive に揃える。
- Phase 3: progress slot と `WitnessMutex` を導入し、host の wait-for graph 出力を追加する。
- Phase 4: source guard と sealed ELF guard を inventory gate に組み込み、`UNEXPLAINED_STOP` を verdict に実装する。
- Phase 5: 診断 build 限定の LockWaitBound 変換を追加する。

## 7. 観測と回帰

- codec: 未知 class、未知 domain、0 や u32 範囲外の line/column、presence 不整合、Writing のままの slot、旧 version を拒否する負例。
- primitive: per-core first-wins、再入時の Writing 保持、`stop_seq` の単調性、Secondary の cause core 束縛、held 値 8 組上限、FP chain の範囲外打ち切り。
- source 接続: 各付け替え先が `kernel_stop` を呼ぶ guard、allowlist 外 wfi/hlt の検出、`__kagiroi_terminal_invariant_fail_stop` の単一実装。
- host: 同 run binding（RAM FD、ELF digest、source generation）、辞書不一致時の `foreign_source`、全 core 分類と `coverage` 判定、wait-for graph の循環検出。
- live: 既存 fixed GTK 1 run で、停止した場合は verdict が `coverage=complete` を返し、停止しなかった場合も全 core が Idle / Progressing に分類されることを確認する。stop が起きないことを本機構の成功条件にしない。

## 8. 前提・リスク・未決

- frame pointer は `.cargo/config.toml` の `aarch64-unknown-none` / `x86_64-unknown-none` に未設定であり、Phase 0 の前提である。stack 消費と code size の増分は sealed ELF で測る。
- pre-MMU、nested、emergency stack 外の停止は現行 `KAGIROI_EL1_FATAL_V1` と同様に record を書けない場合がある。これを隠さず、verdict が Unexplained として PC を出す。
- `WitnessMutex` の store は競合 acquire で 4 語、非競合で 1 語である。性能影響は既存 perf 群で測り、問題があれば owner 語の書込を診断 build 限定にする判断を別途行う。
- boot identity を guest 内で持たない場合、header 語 4 は 0 と presence で表し、run binding は現行どおり host 側の RAM FD と ELF digest で閉じる。
- LockWaitBound の bound 値は運用値であり、source に埋めず diagnostic build の明示 argv で渡す。

## 9. 完了条件と rollback

- 完了: 第 2 節の不変条件を実装した verdict が、既存 fixed GTK 1 run と native 負例で `coverage=complete` または明示 `UNEXPLAINED_STOP` を返し、第 5 節の削除条件が揃い、inventory gate が allowlist 外 wfi/hlt 0 を確認した時点。通常 GTK の機能閉鎖や release acceptance は別物として扱う。
- rollback: 一次情報で回帰を確認した場合だけ、`docs/ops/runbooks/rollback-runbook.md` に従い phase 単位で `git revert` する。class fallback や record 省略で代替しない。

## 10. 実装状況と設計からの差分（2026-10-24）

本節は実装の記録であり、受入・release proof を主張しない。native gate の結果は各 commit message と `out/review/unified-stop-record-v1/` に残す。

| Phase | commit | 内容 |
| --- | --- | --- |
| 0 | 5d3f7b0e9 | Kernel target の frame pointer 強制 |
| 1/2/4 | 21f2e8a14 | wire・primitive・host verdict・reason 辞書、全終端停止の付け替え、停止用途 row と診断 atomic と `KAGIROI_EL1_FATAL_V1` の削除、source guard と sealed ELF guard |
| 3 | 2c24430fc | progress stamp、`crate::sync::Mutex`（WitnessMutex）、wait-for graph |
| 5 | 5969f0bbb | 診断 build 限定 LockWaitBound |

設計からの差分:

- header 語 7 は予約ではなく counter frequency（`COUNTER_FREQUENCY_PRESENT` flag 付き）。整列は 2624 B に合わせて 64 B。
- AArch64 の counter は仮想 count（CNTVCT）。HVF 下で物理 count の読出しが trap しうるため、progress stamp と stop record を同じ counter に揃えた。
- ProgressPhase に `Boot` を追加した。最初の stamp より前の lock 待ちを復元しても phase 0 を残さないため。
- WitnessMutex の owner 語は `core+1`（8 bit、`0xff` は core 未記録）・line（24 bit）・file id 下位 32 bit。`file_id` は `#[inline]` で call site ごとに定数畳み込みされ、非競合 acquire の追加は core 判定と 1 store だけである。
- x86_64 は APIC id の読出しが VM exit を伴うため progress stamp を行わず、owner 語の core を未記録とする。lock 待ちの記録は競合時だけ行う。
- source guard は、wait 命令（wfi/wfe/hlt/enable_and_hlt/halt_cpu）の file 単位 exact inventory と、終端 park の allowlist（primitive の park、idle 入口、stack/slot 前の asm park、x86_64 の AP と診断 shell の idle）の二層である。
- sealed ELF guard は AArch64 Kernel build ごとに wfi/wfe の短い back edge と `b .` を走査する。allowlist は primitive、idle 入口、`_start`、`__aarch64_secondary_entry`、`__kagiroi_el1_fatal_unavailable_v1` である。
- image-fill 診断の独自 park も primitive へ寄せた。
- LockWaitBound は Cargo feature `lock-wait-bound-diagnostic` と、xtask `build-kernel --lock-wait-bound-ticks <N>` が渡す compile 時の bound の組でだけ有効になる。bound の無い feature build は compile で拒否される。

### live 確認（固定 GTK、2026-10-24）

live は独立 workspace で行った。shared checkout が別 session に編集されていて、source generation が flight の途中で変わったためである。

1. candidate04（Phase 5 までの source）では、boot core が serial 出力 0 行のまま PC=0x200（VBAR 未設定の同期例外ベクタ）で止まった。X30 は `StopMirrorV1::stamp_progress` の seq fetch_add（`ldxr`）の直前を指していた。Phase 3 で `kernel_entry` に置いた Boot stamp が、MMU 有効化前の Device memory で排他 atomic を実行していた。record には phase=Boot と tick だけが残り、seq=0 を decoder が `Progress` で拒否した（fail-closed）。native gate では検出できなかった。
2. 修正（e0599af 相当）: 記録側で SCTLR_EL1 の M と C を確認し、Normal memory になるまで claim・publish・progress・lock wait の atomic を一切行わない。Boot stamp は各 core の MMU 有効化直後へ移した。EL1 fatal vector の pre-MMU 判定にも C を加えた。回帰 test を追加した。
3. candidate05（修正後）では guest が通常どおり boot し、capture は変更前の candidate26 と同じ既存の `INITIAL_EXPORT_CAPTURE_INCOMPLETE: operation_record` で終わった。`stop-verdict.json` は decode され、`UNEXPLAINED_STOP`（unexplained_cores [0, 3]）を返した。
   - core1: `Stopped`。Invariant / Proc / `GroupExitPreclaimed`、site `kernel/src/proc/arch/aarch64.rs:6721:13`、pid 4107。frame chain は `sync_el0_rust → handle_syscall → handle_syscall_io_legacy → linux_cleanup_thread_group_exit → linux_cleanup_thread_exit → release_transaction_with_quarantine_receipt → release_transaction_with_prepared_generation` である。selector 閉鎖後の execution user access teardown（`begin_selector_closed_teardown_exact`）が拒否を返した分岐で停止した（当時の record は拒否理由を持たなかった）。
   - core0・core3: `USER_CONTEXTS`（`kernel/src/arch/aarch64/usermode/context.rs:731` で取得待ち）を待って spin している。owner 語は core1・`context.rs:1153` を示す。core1 は lock を保持したまま停止していた。
   - core2: `Progressing`（ExceptionEntry の stamp が deadline 内）。
   - 停止した core の lock を待つ core は、§2 の 3 状態のどれにも当たらない。そのため verdict は設計どおり fail-closed の `UNEXPLAINED_STOP` を返し、原因は wait-for graph と core1 の record が data として示している。capture の失敗（hang）は、この Kernel Invariant 停止と lock 保持の組合せで説明できる。

付随して見つけて直した点: cold-search / GIO 診断の build が keymap relay を build せず、以前の生成物（shared checkout では 2026-10-16 版）を黙って埋め込んでいた（xtask、c8daa80 相当）。また verdict は lock id を static 名で示し、数字で終わる module の後の path を正しく読むようにした（df837a2 相当）。`GroupExitPreclaimed` の停止は Kernel 側の既存不具合で、続く 4.〜6. で原因を絞って直した。

4. 拒否理由の計装（625728e・f89bd48 相当）:
   - teardown の拒否時に、拒否した分岐を CODE に、core error を DETAIL に、held 値として残す。CODE の値は 1 disarmed、2 foreign permit、3 admission 公開中、4 observe、5 unregister。
   - あわせて counter 周波数を Boot stamp で記録する。これで、停止の無い run が deadline 0 のため `UNEXPLAINED_STOP` になる誤判定を解消した。
   - 同じ封印済み workload を計 6 回 capture したが、再現しなかった。代わりに次の停止が出た。
     - waitset の `RegisteredWaitInvariant`（pid 4102、`sys_exo_waitset_wait`、CODE 4、DETAIL 0x200000006）が 2 回。
     - gtk4-demo（pid 4103）の `brk #1000` による UserException が 1 回。
5. 原因と修正（b4e761d 相当）:
   - candidate05 の停止時、core0（pid 4108）と core3（pid 4103）は、core1 が保持する `USER_CONTEXTS` を 2 ms 以上待っていた。例外入口の stamp を進めていたのは core2（pid 4）だけである。
   - root 解除は、どの root のものでも Preparing 状態の claim slot を妨げとして数える。registry guard は 1 回の CAS である。どちらも有限で lock を取らない一時保持だが、失敗できない teardown はこれを拒否として扱い、停止していた。
   - 修正では、失敗できない root 解除の 4 箇所（selector 閉鎖後 teardown、exec 置換 teardown、作成途中 root の巻き戻し 2 箇所）で、Closing を保持したまま Preparing の slot を待ち、registry guard は取れるまで待つ。
   - 同じ root の claim・writer・quarantine は、従来どおり停止する。拒否時は control 語・writer nonce・妨げる slot も held 値に加える。
6. 修正後の live（candidate04、5 capture）:
   - `SelectorClosedTeardown` / `GroupExitPreclaimed` の停止は 0 回だった（修正前は 7 capture 中 1 回）。低頻度のため、出なかったことは証明ではない。
   - 別経路の停止は次のとおり。停止なしの run は 1 回だった。
     - `ReturnIdentityChanged`（code 2）が 1 回。gtk4-demo の SIGTERM 終了中、member thread 4116 の EL0 復帰が、自分の解放処理の writer を待ち終えた後に identity の変化を検出した。別作業で調査・修正中。
     - waitset の `RegisteredWaitInvariant` が 2 回。
     - UserException（`brk #1000`）が 1 回。
   - waitset の停止は、全 12 capture 中 4 回で、現在もっとも多い失敗である。

## 11. 進捗（2026-10-25 時点）

2026-10-25 時点の開発ブランチの git log と code で確認できた事実だけを書く。commit ID は公開前の履歴のもので、このリポジトリには無い。状態は `完了`、`進行中`、`未着手`、`待ち`（依存が解けるまで着手しない）の 4 値とする。本機構の commit は parallel workspace の merge commit ではなく、開発ブランチの first-parent に直接 commit されている。証跡は各 commit の本文にある。本節は受入や release proof を主張しない。

§6 の phase:

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| Phase 0 kernel target の frame pointer 強制 | 完了 | `5d3f7b0e9` | xtask の `build.rs` が rustflags で付け、`kernel/build.rs` が検出して cfg を立てる | なし |
| Phase 1 wire、primitive、host decoder と `StopVerdictV1`、reason 辞書 | 完了 | `21f2e8a14` | `abi/src/stop_record.rs`、`kernel/src/stop/mod.rs`、`xtask/src/cmd/stop_record.rs`、`gen/kernel_stop_reasons.json`。設計からの差分は §10 | なし |
| Phase 2 終端停止の付け替えと、停止用途 site・診断専用 atomic・`KAGIROI_EL1_FATAL_V1` の削除 | 完了 | `21f2e8a14` | `KAGIROI_EL1_FATAL_V1`、`UserExceptionStop`、`FreshProcAbortInvariant`、`ProcInvariantStop`、`PROC_TABLE_GROUP_EXIT_QUARANTINE_*` は code に無い。`MAPPING_LEASE_TERMINAL_QUARANTINE_*` は negative guard（`kernel/src/memory/mapping_lease/tests.rs`、`xtask/src/cmd/boundary_policy.rs`）にだけ現れる。x86_64 の終端も `kernel_stop` を呼ぶ | なし |
| Phase 3 progress slot、`crate::sync::Mutex`（WitnessMutex）、wait-for graph | 完了 | `2c24430fc` | x86_64 は progress stamp を行わない（§10） | なし |
| Phase 4 source guard、sealed ELF guard、`UNEXPLAINED_STOP` | 完了 | `21f2e8a14` | source guard は `check boundary-policy` の terminal park inventory（`xtask/src/cmd/kernel_terminal_park_inventory.rs`）。allowlist の内訳は §10 | なし |
| Phase 5 診断 build 限定の LockWaitBound | 完了 | `5969f0bbb` | feature `lock-wait-bound-diagnostic` と `build-kernel --lock-wait-bound-ticks <N>` の組でだけ有効 | なし |
| 固定 GTK の live 確認 | 完了 | 記録は `064524fd3`、`06ea46be8`、`90352ad20` | §10 の 1.〜6.。独立 workspace で行い、artifact は diagnostic である | なし |

live 確認で見つけた不具合と、その後に本機構の記録から見つかった停止:

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| boot 直後の停止（MMU 有効化前の排他 atomic） | 完了 | `e0599af89` | §10 の 2. | なし |
| cold-search / GIO 診断 build が keymap relay を build しない | 完了 | `c8daa8000` | §10 | なし |
| verdict の lock id 表示と、数字で終わる module 後の path 解析 | 完了 | `df837a295` | §10 | なし |
| teardown 拒否理由の計装と、停止の無い run の進捗 deadline | 完了 | `625728e35`、`f89bd48e9` | §10 の 4. | なし |
| 失敗できない root 解除の誤停止（`SelectorClosedTeardown` / `GroupExitPreclaimed`） | 完了 | `b4e761dfd` | §10 の 5. と 6.。修正後の 5 capture で 0 回。低頻度のため証明ではない | なし |
| `ReturnIdentityChanged`（§10 の 6.） | 完了 | `c5ab43935` | 他 core で実行中の member を退役させないようにした。修正 build での固定 GTK live は未実施で、commit 本文の Future work に残る | なし |
| image 置換の ABBA（wait_for_cycle [0, 3]。§10 には無い） | 完了 | `d29d30e90` | live は未実施（commit 本文） | なし |
| gtk4-demo の `brk #1000` による UserException（§10 の 4. と 6.） | 進行中 | `738c618b7`、`ee618e5e2` | commit 本文は原因を exit_group の EBUSY による glibc `_exit` の abort としている。`738c618b7` の fence は S4 で接続するまで公開されない。修正後の固定 GTK live の記録は本書に無い | A5（`docs/plans/execution-set-retirement-v1-2026-07-12.md` の A5） |
| waitset の `RegisteredWaitInvariant`（§10 の 6.、全 12 capture 中 4 回） | 未着手 | ― | 共有ブランチに修正 commit を確認できない。別 session の作業状況は確認していない | ― |

## 12. 改訂履歴

- 2026-10-24 初版（`e8c1b548f`）。
- 2026-10-24 §10 に実装状況と設計からの差分を記録した（`064524fd3`）。
- 2026-10-24 §10 に固定 GTK の live 結果と見つかった不具合を記録した（`06ea46be8`）。
- 2026-10-24 §10 に group exit 停止の原因と修正後の固定 GTK live 結果を記録した（`90352ad20`）。
- 2026-10-25 §11 に進捗節を、§12 に本改訂履歴を追加した。§11 は phase と live で見つかった停止ごとに状態、共有ブランチの commit、残作業、依存を記す。本文の契約は変えていない。

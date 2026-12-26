---
doc_id: PLAN-UNIFIED-PRIMITIVES-INVENTORY-V1-20261024
type: design
status: draft
title: 散在した機構を8つのprimitiveへ収束させ、inventory ruleで再発を禁止する理想像
version: 2026-10-25
owner:
  - kernel
  - proof
  - xtask
  - displayos
source_of_truth: docs
applies_to:
  - kernel/src/memory/mapping_lease/first_failure_observation.rs
  - kernel/src/sched/execution_retirement.rs
  - kernel/src/proc/arch/aarch64.rs
  - kernel/src/proc/arch/x86_64.rs
  - kernel/src/namespace/mod.rs
  - kernel/src/drivers/log/mod.rs
  - abi/src/image_replacement_timing.rs
  - crates/kagiroi_artifact_stream_host/src/initial_export_authority.rs
  - crates/autogenesis_core/src/schema.rs
  - xtask/src/qemu/run_parts/mac_graphics_capture.rs
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/autogenesis/host_gate.rs
  - xtask/src/paths/out_paths.rs
  - libraryOS/kagiroi_rt/src/wait.rs
  - libraryOS/linux_compat/src/storage/wait.rs
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/common/src/log_ring.rs
  - libraryOS/common/src/artifact_stream.rs
  - libraryOS/displayos/src/trace/klog2.rs
  - libraryOS/networkos/src/trace.rs
  - tools/kagiroi_broker/**
  - docs/goal.md
related_tests:
  - kernel/src/memory/mapping_lease/tests.rs
  - xtask/src/cmd/doc_governance.rs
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
# 統一 primitive と inventory rule による散在収束 V1 設計案

## 0. 要約

2026-10-24 時点の調査で、同じ型の機構が Kernel、ABI と host、libOS、xtask と docs の 4 層に合計 23 系統散在していることを確認した。根本原因は共通で、候補ごとに `V1` 型と JSON literal を足す開発ループに、共通 primitive と「コピーが増えたら落ちる gate」がない。本書は、全体を 8 つの primitive へ収束させ、allowlist 外の新しいコピーを inventory rule で fail-closed に禁止する理想像を設計案として固定する。Kernel 停止の統一は `docs/plans/unified-stop-record-v1-20261024.md` で先行して設計済みであり、本書はその上位にあたる。

本書は設計案であり、実装・受入・release proof を主張しない。`acceptance_eligible=false`、`release_proof=false`、`direct_merge=false` を固定する。

## 1. 調査方法と確度

- 対象は `kernel/src`、`abi/src`、`crates`、`libraryOS`、`xtask/src`、`scripts`、`docs` の tracked file。読み取りのみで変更していない。
- 数値は grep と小さな走査による概算で、`#[cfg(test)]` module と test 名の一致を含む。構造の判断材料であり、削減量や性能の証跡ではない。
- 次の値は一次情報で再確認した: `scripts/kagiroi_build_broker.sh` 47,362 行、`xtask/src/cmd/boundary_policy.rs` 111,065 行、`xtask/src/cmd/run_parts/run_command_impl.rs` 60,956 行と verdict literal 4,209 回、`docs/goal.md` 26,124 行、`xtask/src` の `json!(` 10,477 回、libraryOS の `serial_println!` macro 定義 17、runbook が参照する `networkos_blocking_wait_handoff` の code 内不在、`libraryOS/linux_compat/src/storage_client.rs` 5,122 行に module 宣言がないこと。
- 2026-02 再設計提案（方針は `docs/plans/roadmap.md` の設計の原則）は ABI 重複、legacy と vNext の同居、巨大 file、観測性の統一不足をすでに負債として挙げていた。本書はそれを機構単位の具体表に落とし、再発防止の gate を加える。

## 2. 散在の全体像

### 2.1 Kernel

| 系統 | 現状 | 統一後の形 |
| --- | --- | --- |
| 停止入口 | `*_fail_stop` 約 20、生 `wfi` loop 16。記録の有無が入口ごとに違う | 設計済み（統一停止記録 V1） |
| 観測 record の wire | `KAGIROI_*` record 24 種（abi 12、abi 外の Kernel symbol 6、libraryOS/common の userspace record 6）。magic 位置 3 方式、version 4 方式、state machine 3 方式、presence 4 方式、decode 戻り値 5 種。共通 trait ゼロ | `WitnessWire` trait と共通 header 1 つ |
| publication cell | first-only、seqlock、capacity claim の 3 protocol を 10 file 14 実装。saturating counter が 4 通り。共有されているのは `first_failure_observation.rs` の `Mirror<N>` だけで利用 2 record | `FirstRecord<N>`、`SeqlockMirror`、`SaturatingCounter` の 3 型 |
| quarantine | `*quarantine*` 関数 167、reason enum 10 と `Quarantined` variant 11。mapping_lease は CAS first-wins、proc table は last-writer-wins で意味が違い、proc は pid を持たない。常に false を返す `fn acceptance_eligible` 34 と `fn release_proof` 30 | stop record の held 値と publication cell 1 つへ。reason 語彙は domain ごとに残す |
| exact identity | 同じ (pid, root, incarnation, revision) を 40 struct が 23 通りの field 名で保持。`fn *_exact` 1,162 定義、`matches_exact` 34 定義、`is_bound_exact` が 2 箇所で別意味。共有は `abi::proc::exact_pid_identity_is_valid_v1` だけ | `ExactAddressIdentityV1` 値型 1 つと比較 1 つ |
| terminal typestate | Seal→Armed→Committed→Witness を 11 domain が各自実装。`arm_*group_terminal_seal` 12、`fn abort(self)` 47、`commit_infallible` 51、`*ReplacementExecutorWitnessV1` 11。Drop 方針が fail-stop、quarantine、restore の 3 通りに drift。log/arch は両 arch で約 22 行差 | generic `TerminalTransaction<D: TerminalDomain>`。Drop 方針は domain が 1 つ明示 |
| arch 二重化 | arch 配下 171k 行で Kernel の約 38%。proc/arch の同名関数 82、同名 static 46、`cfg(target_arch)` 1,398。pid encode は `pid_generation_core.rs` があるのに両 arch に重複。`*_core.rs` 46 file のうち 16 が arch 配下にあり「host-testable」の意味になっている | arch dir は MMU、trap、割込 controller だけ。`*_core.rs` は arch-neutral の意味に戻す |
| ad-hoc 診断 static | 診断名の atomic 267（TRACE 116、LAST 32、`*_LOGGED` 10、perf の counter と `LAST_*` 対 28）。`TRACE_COUNT.fetch_add` 予算 162 箇所、`option_env!` knob 38 | progress slot と structured region。予算は既存 `SerialOutputBudget` 1 つ |
| text log | macro 約 22 名 29 定義、sink 約 7、`[TAG]` 79 種 396 chain。`[WARN]` と `[WARNING]`、`[DEBUG]` 系 5 種などの同義語 | sink 1 つと tag registry |
| source-text guard test | `include_str!` 557 箇所 69 file、guard test 約 289、`between` 系 helper 13 コピー、独自 tokenizer 2 | inventory manifest へ吸収 |

### 2.2 ABI と host

| 系統 | 現状 | 統一後の形 |
| --- | --- | --- |
| host reader | 同形の `read_*` 16 本、VA→PA walker 3 本、bounded reader 3 本。ELF symbol resolver が Rust 2、Python 1、DWARF 1。RAM base が literal 8 箇所と定数 6 定義 | `read_witness(&dyn WitnessWire, Locator)` 1 本 |
| run identity binding | run_sha256、source_generation、kernel_sha256 を JSON literal で手打ち。sched_config の envelope に run_sha256 がなく、decode error の語彙も他と違う | `WitnessEnvelopeV1` 1 つ。authority flag は 1 箇所で false 固定 |
| observe prologue | pause→read→decode→raw_sha256 の前段が 9 コピー、per-record の status 変数 30、status 語彙 10 種 | `observe_after_pause<W>` 1 つ |
| Python preflight | ELF parser、symbol 一覧 `ROSTER`、初期 header を Rust と別に手書き。`SOURCE_PINS` を Rust test が `include_str!` で照合 | Rust trait から生成した manifest を読む |

### 2.3 libOS

| 系統 | 現状 | 統一後の形 |
| --- | --- | --- |
| blocking wait | per-service の loop 12 コピー、escalation 規則 5 通り。wait primitive が `kagiroi_rt::wait` と `linux_compat::storage::wait` の 2 系統で BootInfo feature 判定の有無が違う。`sched_ready_hint` の代わりに dual-core hint 手書き約 25。runbook が参照する `networkos_blocking_wait_handoff` は存在しない | `kagiroi_rt::wait::bounded_wait` 1 つ。verifier は関数 1 つを検査 |
| KLog2 producer と ring | DisplayOS と NetworkOS で同名 34 関数がほぼ同一、DiagnosticsOS に 3 つ目。ring と mailbox 約 15 実装で共通 byte-ring core なし。`log_ring` と `artifact_stream` の prod/cons 論理が重複 | byte-ring core 1 つと producer 1 つ |
| serial 出力 | `serial_println!` 定義 17、呼出約 2,550、raw `write(1, …)` 約 67。log 用 atomic 約 295、`is_power_of_two` 間引き約 225。共有 sampler の利用 4 | sink 1 つと throttled emitter |
| typed blocked | 6 形態。`blocking_reason: &str` を 78 struct が各自保持、text 行、ABI 数値、domain enum、free text、Result enum | `BlockedOutcomeV1` 1 つ |
| service bootstrap | `entry_main` 7、panic と alloc_error handler の対 6 コピー、heap 手書き 4、BootInfo 取得と halt 4、mounts 5 | scaffold 1 つ |
| 未 compile の重複 file | 6 file 約 5.8k 行。`storage_client.rs` は xtask の sched-progress verifier だけが読む | Pre-Maturity policy により削除 |

### 2.4 xtask と docs

| 系統 | 現状 | 統一後の形 |
| --- | --- | --- |
| gate verdict | leaf command 約 260、`json!` 10,477、module 別 `write_json` 61、verdict 語彙が `verdict`、`status`、`pass`、`blockers`、`blocking_reasons` と混在。`acceptance_eligible` 等の literal 23,495 回 314 file。typed envelope `EvidenceVerdictV1` は autogenesis の約 9 file だけが使い、artifact digest 一覧を持たない。`check` 10 のうち 7 と `verify` は text と exit code のみ | `GateVerdictV1` と gate registry。CI の 214 scope は registry から生成 |
| evidence root | `out/` 配下の慣習約 10、`out/review` subpath 141、`out/reactor` 47、`out/run` 22。`out_paths.rs` の resolver は bypass。存在しない `app reliability` を案内する文言 | `out/evidence/<gate_id>/<source_generation>/` を resolver 経由だけで使う |
| inventory の二重化 | boundary_policy（path 定数 196、`read_to_string` 242、支援 manifest 39）、source guard test 約 900、architecture_bloat の 3 系統が同じ仕事 | manifest 1 つ |
| Python と Rust の二重実装 | runbook command scan が Python 4,079 行と Rust 4,673 行、cpio parser 4、ABI 定数の regex 抽出、KCSCAP01 decoder 2 | 共有 fixture か xtask 呼出 |
| build config | x86 crypto cfg 3 箇所、test profile 3 箇所、feature 文字列 9 箇所、`KAGIROI_KERNEL_FEATURES` と `KAGIROI_FEATURES` の二重 env。frame pointer 未設定、dev-fast の debug level が broker と衝突 | 単一 source |
| docs | plans 382 md、候補別診断 plan 60、`status:` 値 37 種、goal.md 26,124 行の ledger、`supersedes` 先消失 38 | plans と evidence ledger の分離 |

## 3. 原則

1. 機械が知っていることを一度だけ記録し、人が推測した field を足さない。
2. primitive は 1 つ。allowlist 外のコピーが現れたら gate が落ちる。
3. evidence は docs ではなく ledger に置く。docs は契約と設計だけを持つ。
4. Exokernel 境界は変えない。primitive は mechanism であり、policy、retry、fallback、権限を持たない。
5. Pre-Maturity Legacy Policy に従い、互換 shim、dual-read、暗黙 fallback を作らず置換する。

## 4. 理想像: 8 つの primitive

各 primitive について、契約、置換対象、残す分離、再発防止 rule を示す。

### 4.1 停止: `kernel_stop` と `KAGIROI_STOP_V1`

- 契約と wire は統一停止記録 V1 に従う。
- 本書での位置づけは、4.2 の観測経路の上に乗る最初の record である。

### 4.2 観測経路: `WitnessWire`、publication cell、`read_witness`、`WitnessEnvelopeV1`

- 契約: `abi` に `WitnessWire` trait（SYMBOL、BYTES、ALIGN、`initial_words()`、`decode() -> Observation<Empty|Writing|Complete|Invalid>`）と共通 header `{magic u64, version u32, bytes u32, publication/revision u64, loss, invalid, overflow, claimed}`、presence bitmask helper 1 つを置く。
- Kernel 側は `first_failure_observation.rs` の `Mirror<N>` を `FirstRecord<N>`、`SeqlockMirror<N>`、`SaturatingCounter` に拡張し、全 producer をこの 3 型で書く。
- host 側は table-driven resolver `&[&dyn WitnessWire]`、`PhysRead` と walker 各 1 つ、`read_witness(&dyn WitnessWire, Locator::{KernelPa, UserVa{root}})`、`observe_after_pause<W>` を 1 本ずつ持つ。RAM base 定義は 1 つ。
- `WitnessEnvelopeV1 { schema, symbol, object_bytes, source_generation, action_id, manifest_sha256, run_sha256, kernel_sha256, ram_generation, status, raw_sha256, detail }` を 1 つの writer で出し、authority flag を 1 箇所で false 固定する。
- Python preflight は Rust trait から生成した manifest（symbol、size、align、initial_words）を読む。
- 置換対象: 12 の手書き header 検査、4 方式の presence、7 の bespoke Mirror、16 の reader、3 の walker、9 の prologue、約 17 の envelope literal、`ROSTER` と `SOURCE_PINS`。
- 残す分離: record ごとの body schema と `valid()`、cross-record join、EL1 asm claim の pre-MMU 書込、QMP pause と RAM custody。
- 再発防止 rule: allowlist 外の `MAGIC` 定数、`WitnessWire` を実装しない `KAGIROI_*` symbol、`read_witness` を経由しない `read_exact_at`、envelope writer 外の `"acceptance_eligible"` literal を禁止。

### 4.3 資源寿命の語彙: `ExactAddressIdentityV1` と `TerminalTransaction<D>`

- 契約: `ExactAddressIdentityV1 { pid, root, incarnation, revision }` と optional な generation 拡張を 1 型にし、比較は `matches_exact` 1 つ。authority を持つ pin や guard は wrapper として残し、値 tuple だけを統一する。
- `TerminalTransaction<D: TerminalDomain>` は Seal→Armed→Committed→Witness を generic に持ち、`D` が payload と Drop 方針（FailStop、Quarantine、Restore）を 1 つ選ぶ。Witness 型は 1 つにする。
- 置換対象: 40 struct の tuple、約 1,100 の `_exact` helper の大半、11 domain の typestate、11 の witness 型、log/arch の両 arch コピー。
- 残す分離: domain ごとの commit payload と reason 語彙。
- 再発防止 rule: `pid` と `root` を同時に持つ新 struct は `ExactAddressIdentityV1` を埋め込む。`fn abort(self)` と `commit_infallible` を持つ新 型は `TerminalTransaction` を使う。

### 4.4 待ち: `kagiroi_rt::wait::bounded_wait`

- 契約: `bounded_wait(target, waitset_mask, budget: WaitBudget, escalation: EscalationPolicy) -> WaitOutcome` を `kagiroi_rt::wait` に置く。`linux_compat::storage::wait` を統合し、BootInfo feature 判定を 1 箇所にする。scheduler hint は `sched_ready_hint` だけを使う。
- 置換対象: 12 の loop、2 系統の wait primitive、約 25 の dual-core hint、5 通りの escalation。
- 残す分離: service 固有の完了判定 closure。
- 再発防止 rule: sched-progress verifier は allowlist の関数名ではなく `bounded_wait` 1 つの呼出だけを許可する。直接 handoff の call site は 0 にする。runbook の存在しない関数名を削除する。

### 4.5 出力: byte-ring core、producer、serial sink、`BlockedOutcomeV1`

- 契約: `libos_common` に byte-ring core 1 つ（`log_ring` と `artifact_stream` が共用）、KLog2 と ArtifactStream の producer 1 つ（static ring、`with_ring`、record と ack ring、doorbell pair、control page、tick publish）、serial sink macro 1 つ、`diagnostic_text::ordinary_sample` 上の throttled emitter、`BlockedOutcomeV1 { schema, reason, role, acceptance_eligible: false, release_proof: false }` の formatter 1 つを置く。
- 置換対象: 34 の同名関数、3 つ目の producer、約 15 の ring のうち core 共有可能なもの、17 の macro 定義、約 295 の log counter、78 struct の `blocking_reason` 文字列、3 つの trace_event writer、2 つの SLOG emitter、2 つの `StorageLogBuilder`。
- 残す分離: Storage queue と NetSock RPC の header 契約、各 mailbox の layout（core の上に載せる）。
- 再発防止 rule: `macro_rules! serial_println` の新定義、`write(1, …)` の直接呼出、`blocking_reason: &str` field の新規追加を禁止。

### 4.6 判定: `GateVerdictV1`、gate registry、evidence root

- 契約: `EvidenceVerdictV1` を `GateVerdictV1 { schema, gate_id, source_generation, verdict, blocked, blocking_reasons[], acceptance_eligible, release_proof, role, artifacts[{path, schema, sha256}] }` へ一般化し、writer を 1 つにする。`host_gate.rs` と `gate_plan.rs` の表を全 check、verify、audit、closeout、release-verify の単一 registry にし、CI の scope は registry から生成する。broker は `printf` ではなく同じ envelope を出す。
- evidence root は `out/evidence/<gate_id>/<source_generation>/` とし、`out_paths.rs` の resolver 経由だけで解決する。
- 置換対象: 61 の `write_json`、13 の `artifact_hashes.v1` 定義、約 1,800 の手書き verdict key、5 通りの語彙、text のみの 8 command、約 35 の `out/` root literal。
- 残す分離: domain payload schema 約 1,000、KLog2 と KLOG3、ABI binary format。envelope は包むだけで置換しない。
- 再発防止 rule: registry にない gate_id の artifact、`GateVerdictV1` writer 外の `"acceptance_eligible"` literal、resolver を経由しない `out/` path を禁止。

### 4.7 inventory manifest

- 契約: path ごとの must contain、must not contain、public surface、count baseline、line budget を宣言する manifest 1 つを置き、boundary_policy の comment と string を剥がす lexer で評価する。baseline の変更には owner、理由、source、削除条件を要求する。
- 置換対象: boundary_policy の path 定数 196 と支援 file 39、architecture_bloat の予算、kernel と libraryOS と abi と xtask `main.rs` の source guard test 約 900、Python の ABI 定数 regex 抽出、test 内の 13 の `between` helper と 2 つの tokenizer。
- 残す分離: 挙動を検証する kernel test。source text への assertion だけを移す。
- 再発防止 rule: 本書 4.2 から 4.6 の各 rule はこの manifest の行として実装する。`include_str!` で `.rs` を読む新 test を禁止する。

### 4.8 境界規則と build config

- 契約: arch dir には MMU、trap、割込 controller、cache、timer だけを置く。proc table、pid encode、pair-resident state machine、log sink、stats static は arch-neutral module へ移す。`*_core.rs` は arch-neutral の意味に限定する。
- rustflags、profile、feature 文字列、kernel target の frame pointer は 1 箇所で定義し、broker と xtask と `.cargo` はそこから読む。
- 置換対象: 同名 static 46、同名関数 82 の大半、x86 crypto cfg 3 箇所、test profile 3 箇所、feature 文字列 9 箇所、二重 env alias。
- 残す分離: arch 固有の命令列と register layout。
- 再発防止 rule: arch dir への非 arch logic の追加、同名 static の両 arch 定義、設定値の 2 箇所目の定義を禁止。

## 5. 再発防止 rule の一覧

| rule | 検査対象 | 判定 |
| --- | --- | --- |
| stop-site | `asm!("wfi"` と `hlt()` の無限 loop | `kernel_stop` と idle 以外は fail |
| witness-magic | `MAGIC` 定数と `KAGIROI_*` symbol | `WitnessWire` 実装がなければ fail |
| witness-read | `read_exact_at` と page walker | `read_witness` 外は fail |
| envelope-literal | `"acceptance_eligible"` 等の literal | envelope writer 外は fail |
| identity-tuple | `pid` と `root` を同時に持つ struct | `ExactAddressIdentityV1` 非埋込は fail |
| terminal-typestate | `fn abort(self)` と `commit_infallible` の対 | `TerminalTransaction` 外は fail |
| bounded-wait | waitset wait の call site | `bounded_wait` 外は fail |
| serial-sink | `macro_rules! serial_println` と `write(1, …)` | 2 つ目以降は fail |
| blocked-shape | `blocking_reason: &str` field | 新規は fail |
| gate-registry | artifact の gate_id | registry 外は fail |
| evidence-root | `out/` path literal | resolver 外は fail |
| source-guard | `include_str!` の `.rs` 読込 | 新規 test は fail |
| arch-boundary | arch dir の非 arch logic と同名 static | 新規は fail |
| config-single | rustflags、profile、feature 文字列 | 2 箇所目は fail |

全 rule は 4.7 の manifest に行として置き、既存の違反は count baseline として owner、理由、削除条件付きで記録する。baseline は増やせない。

## 6. 順序と phase

各 phase は native（broker `authority-free-local-diagnostic`）、format-check、両 production bin、inventory と docs を通過する。guest を要する phase は新 source 1 run、retry 0 の既存 fixed 導線で確認する。

- Phase 0: inventory manifest を薄く入れ、第 5 節の rule を baseline 付きで有効化する。新コピーの禁止だけを先に効かせる。
- Phase 1: 観測経路（4.2）と判定（4.6）。停止記録の host 側がこれに乗る。
- Phase 2: 停止記録 V1 の Phase 0 から 5。
- Phase 3: identity と typestate（4.3）。
- Phase 4: libOS の wait、ring、sink、blocked、bootstrap（4.4、4.5）。未 compile file の削除。
- Phase 5: arch 境界と build config（4.8）。
- Phase 6: docs と evidence ledger の分離。候補別診断 plan 60 と goal.md の milestone を ledger へ移し、`status:` 語彙を固定する。

## 7. 残すべき分離

- domain ごとの reason 語彙と commit payload。
- MMU、trap、割込 controller の arch code。
- cargo 前に走る broker と process custody の shell 層。envelope を出す側に揃えるが、Rust に置き換えない。
- pre-compile の Python input contract と CI の prior-artifact verifier。Rust と共有 fixture で対にする。
- record ごとの body schema と JSON projection、cross-record join。
- 人が書く spec、runbook、恒久 plan と docgen の出力。

## 8. 範囲・境界・停止条件

- effect_class=`unified_primitive_convergence_design`、authorization_mode=`design_proposal_pending_user_approval`、rollback anchor=`e8c1b548f`。
- Exokernel 境界: 本書の primitive は mechanism のみで、Kernel に policy、retry、fallback、権限判断を足さない。libOS 側の統一は libOS 内で閉じる。
- Proof Boundary: 本書の artifact は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`、`direct_merge=false` を固定する。統一は acceptance の代替ではない。
- 停止条件: typed block、新 crash や hang、両 production bin の compile 失敗、manifest baseline の増加が出た場合は当該 phase を止め、一次 artifact と理由を共有する。無変更再実行はしない。

## 9. リスクと未決

- 数値は概算であり、削減行数や性能効果は測っていない。arch 二重化 171k 行、guard test、重複 typestate が主な削減余地だが、実測は各 phase の sealed ELF と行数 budget で行う。
- frame pointer は `.cargo/config.toml` の両 target で未設定であり、停止記録と GDB unwind の前提である。
- `TerminalTransaction<D>` の generic 化は Drop 方針の違いを型で表す必要があり、pgfault の restore-on-drop と mapping_lease の quarantine-on-drop を 1 つの enum で表せるかは実装で確認する。
- `bounded_wait` の escalation 規則は現行 5 通りの意味差を policy 引数へ落とす必要があり、service ごとの運用値は source に埋めず argv か BootInfo で渡す。
- inventory manifest の評価は boundary_policy の lexer に依存するため、lexer 自体の差分 test（既存 `boundary_lexical_tests.rs`）を維持する。
- docs の evidence ledger 化は doc-index と traceability matrix の生成規則に影響する。移動前に docgen の対象 glob を確認する。

## 10. 完了条件と rollback

- 完了: 第 5 節の全 rule が manifest に存在し baseline が 0 になった時点。各 primitive の置換対象が caller 0 で削除され、Pre-Maturity policy の削除条件（現行 caller 0、replacement 実装済み、negative guard、rollback anchor）を満たすこと。通常 GTK の機能閉鎖や release acceptance は別物として扱う。
- rollback: 一次情報で回帰を確認した場合だけ、`docs/ops/runbooks/rollback-runbook.md` に従い phase 単位で `git revert` する。baseline の緩和や rule の無効化で代替しない。

## 11. 進捗（2026-10-25 時点）

2026-10-25 時点の開発ブランチの git log と code で確認できた事実だけを書く。commit ID は公開前の履歴のもので、このリポジトリには無い。状態は `完了`、`進行中`、`未着手`、`待ち`（依存が解けるまで着手しない）の 4 値とする。「code に無い」は、2026-10-25 時点の tracked file を名前で `git grep` して見つからなかったことを指す（`docs/` を除く）。本節は受入や release proof を主張しない。

8 つの primitive（§4）:

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| 4.1 停止 `kernel_stop` と `KAGIROI_STOP_V1` | 完了 | `5d3f7b0e9`、`21f2e8a14`、`2c24430fc`、`5969f0bbb`（共有ブランチへの直接 commit） | `docs/plans/unified-stop-record-v1-20261024.md` §10 と §11 | なし |
| 4.2 観測経路のうち `WitnessWire`、publication cell の 3 型、`read_witness`、`WitnessEnvelopeV1`、generic な `observe_after_pause<W>` | 未着手 | ― | いずれも code に無い | §6 の Phase 0（manifest） |
| 4.2 に合流する観測 timeline（`kagiroi.obs.v1`、`xtask observe`） | 進行中 | merge `68098b6b1`（Phase 0 viewer）、merge `f883fe06e`（Phase 1 段 0） | `docs/plans/observation-timeline-v1-20261024.md` §11 | 同 §11 |
| 4.3 `ExactAddressIdentityV1` と `TerminalTransaction<D>` | 未着手 | ― | どちらも code に無い | ― |
| 4.4 `kagiroi_rt::wait::bounded_wait` | 未着手 | ― | `libraryOS/kagiroi_rt/src/wait.rs` に `bounded_wait` は無い。名前は `xtask/src/cmd/boundary_policy.rs` の test fixture の文字列にだけ現れる | ― |
| 4.5 byte-ring core、producer、serial sink、`BlockedOutcomeV1` | 未着手 | ― | `BlockedOutcomeV1` と共通の byte-ring core は code に無い | ― |
| 4.6 判定 `GateVerdictV1`、gate registry、evidence root | 進行中 | merge `3be8da564`（本体 `84d1c55ee`） | `GateVerdictV1` の型、validator、fixture 3 件が `crates/autogenesis_core/src/gate_verdict.rs` にある。writer は未接続で、同 file の外に caller が無い。gate registry と `out/evidence/<gate_id>/<source_generation>/` は code に無い | writer の置き場所は build broker 再設計 §4.5（broker 1 箇所） |
| 4.7 inventory manifest | 未着手 | ― | path ごとの manifest は code に無い。inventory は `xtask/src/cmd/boundary_policy.rs`、source guard test、`architecture_bloat` に分かれたままである | ― |
| 4.8 境界規則と build config | 未着手 | ― | kernel target の frame pointer は `5d3f7b0e9` で強制された（xtask の `build.rs` が rustflags で付ける）。設定値を 1 箇所で定義して broker・xtask・`.cargo` が読む形と、arch 境界の移動は行われていない | ― |

再発防止 rule（§5、14 件）:

| rule | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| stop-site | 完了 | `21f2e8a14` | `check boundary-policy` の terminal park inventory（`xtask/src/cmd/kernel_terminal_park_inventory.rs`）と sealed ELF guard で検査する。allowlist は `kernel_stop` と idle 入口のほかに、stack と slot の前の asm park と x86_64 の AP と診断 shell の idle を含む（統一停止記録 V1 §10）。4.7 の manifest の行ではなく専用の inventory である | 4.7 への移設は未着手 |
| witness-magic | 未着手 | ― | `WitnessWire` が code に無い | 4.2 |
| witness-read | 未着手 | ― | `read_witness` が code に無い | 4.2 |
| envelope-literal | 未着手 | ― | envelope writer が無い | 4.2、4.6 |
| identity-tuple | 未着手 | ― | `ExactAddressIdentityV1` が code に無い | 4.3 |
| terminal-typestate | 未着手 | ― | `TerminalTransaction` が code に無い | 4.3 |
| bounded-wait | 未着手 | ― | `bounded_wait` が code に無い | 4.4 |
| serial-sink | 未着手 | ― | rule の実装が無い | 4.5 |
| blocked-shape | 未着手 | ― | `BlockedOutcomeV1` が code に無い | 4.5 |
| gate-registry | 未着手 | ― | gate registry が code に無い | 4.6 |
| evidence-root | 未着手 | ― | `out/evidence/` の resolver が無い | 4.6 |
| source-guard | 未着手 | ― | rule の実装が無い | 4.7 |
| arch-boundary | 未着手 | ― | rule の実装が無い | 4.8 |
| config-single | 未着手 | ― | rule の実装が無い | 4.8 |

§6 の phase:

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| Phase 0 inventory manifest と rule の baseline | 未着手 | ― | 4.7 | ― |
| Phase 1 観測経路と判定 | 進行中 | merge `3be8da564` | `GateVerdictV1` の型だけがある。4.2 の型は未着手 | Phase 0 |
| Phase 2 停止記録 V1 の Phase 0〜5 | 完了 | 4.1 の行 | §6 の順序より先に行った | なし |
| Phase 3 identity と typestate | 未着手 | ― | 4.3 | ― |
| Phase 4 libOS の wait、ring、sink、blocked、bootstrap | 未着手 | ― | 4.4、4.5。未 compile の重複 file の削除を含む | ― |
| Phase 5 arch 境界と build config | 未着手 | ― | 4.8 | ― |
| Phase 6 docs と evidence ledger の分離 | 未着手 | ― | 候補別診断 plan と goal.md の milestone の ledger への移動、`status:` 語彙の固定 | ― |

## 12. 改訂履歴

- 2026-10-24 初版（`162c713a8`）。
- 2026-10-25 §11 に進捗節を、§12 に本改訂履歴を追加した。§11 は primitive、再発防止 rule、phase ごとに状態、共有ブランチの commit、残作業、依存を記す。本文の設計は変えていない。

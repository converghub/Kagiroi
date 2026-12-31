---
doc_id: OPS-RUNBOOK-WORKFLOW-GATES
type: runbook
status: active
owner:
  - xtask
  - docs
version: 2026-07-development-cycle-broker-v1
source_of_truth: docs
applies_to:
  - AGENTS.md
  - docs/ops/runbooks/**
  - xtask/support/boundary-policy/**
  - scripts/kagiroi_parallel_workspace.py
  - scripts/kagiroi_storage_budget.py
  - scripts/kagiroi_rustfmt_in_place.py
  - scripts/kagiroi_storage_lifecycle.py
  - scripts/kagiroi_task_lane_release.py
  - scripts/kagiroi_host_python_bytecode_check.py
related_tests:
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/boundary_policy.rs
  - scripts/tests/kagiroi_parallel_workspace_test.py
  - scripts/tests/kagiroi_storage_lifecycle_test.py
supersedes: []
validated_at:
  commit: pending-development-cycle-broker-v1
  ci_job: local-only-build-flight-broker
replaced_by: null
generated_from: null
---
# Workflow Gates

## Trigger
- 変更後にどの検証を必須にするか判断するとき
- build/test green と live closure を混同しないための gate を確認するとき

## QEMU GDB diagnostic capture

For a nonsecret macOS/aarch64 boot investigation, `run --qemu-gdb-capture`
keeps QEMU/HVF and the LLDB child inside one authority-free broker flight.
It opens a private run-scoped Unix GDB socket, starts the guest paused, installs
one hardware breakpoint and captures its registers/backtrace. Explicitly select
the guest budget with `--timeout` (30–7200 seconds); there is no GDB default.
The debugger deadline is the runner's guest epoch plus that budget minus a
10-second observer margin. Capture preparation after that epoch consumes the
same budget; entering capture later cannot extend it. The margin is not a
guarantee of OS cleanup duration. The outer broker budget must also cover the
canonical build and cleanup. A 180-second guest / 170-second debugger /
600-second broker plan is the current Display bootstrap investigation workload.
Choose the budget before running, using the actual workload and previous
observations; expiry remains a failed diagnostic, not a reason for automatic retry.
Failure terminates and reaps the owned debugger and stops QEMU; it never grants
runtime acceptance. QEMU exit or observer failure aborts a still-running debugger
promptly. A completed debugger remains subject to stop, input and deadline checks.
Before creating capture files or starting QEMU, the session also requires the
actual runner timeout to equal the original budget exactly. Generic automatic
poweroff preparation (for example, `--summary`) must not extend this diagnostic's
budget; a mismatch fails with `GDB_CAPTURE_RUN_BUDGET_MISMATCH`.
The socket directory is removed after this owned run finishes.
Capture artifacts use a distinct retained `gdb-capture-*` directory under the
logs root for each attempt. Earlier successful or failed captures are preserved
and do not require deletion before a subsequent capture can start.
The deadline includes post-debugger input revalidation. Large ELF hashing uses
the existing host `HostSha256`; the portable debug-profile SHA backend must not
delay the QEMU timeout observer. Expiry is checked even after the debugger exits
and while hashing, so a completed debugger cannot turn an expired capture green.

Create a small JSON configuration in a fresh local review directory:

```json
{
  "elf": "linux_compat_guest",
  "source_file": "libraryOS/linux_compat/src/process_lifecycle/descriptor_handoff.rs",
  "line": 2951,
  "variables": []
}
```

The supported ELF names are `kagiroi_kernel`, `linux_compat_guest`,
`orchestratoros`, and `displayos`; the runner uses the current canonical build
profile/output. A Display entry capture diagnoses service execution after image
loading; it does not establish rendering, artifact transport or live acceptance.
Choose a current repository-relative source path and exact line. Basename-only
paths and nearest-code relocation are rejected; the stopped frame's actual
file and line must match, and the source file digest is revalidated. An unresolved
breakpoint cannot resume the guest. For an inline location without a resolvable
line, add `instruction_address` (a JSON integer) and `expected_elf_sha256`
(the exact ELF's lowercase SHA-256). Resolve that address from this ELF's
instructions; a changed ELF is rejected before QEMU starts.

Prepare the ELF with the same effective build inputs as the intended `run`.
Ordinary aarch64 `build-all` and `run` share the image build profile resolver:
when automatic Orchestrator and Display startup are enabled, preparation includes
`embed-display-kex` and selects `aarch64-run-orchestrator`. GIC 2 adds
`aarch64-gicv2`; HVF (the macOS default without an explicit accelerator) adds
`aarch64-use-virtual-timer` unless its existing environment switch disables it.
The skip-timer switch remains HVF-only. Explicit feature lists are preserved and
merged using the existing run precedence; disabling automatic selection does
not remove explicit features. Auto-start flags retain their existing exact `0`
disable value. Existing virtual/skip timer truth tables are unchanged.

Both aarch64 entrypoints resolve a missing framebuffer pair to `1280` / `720`;
if either `KAGIROI_FB_MIN_W` or `KAGIROI_FB_MIN_H` is absent, both defaults apply.
Set both values for an explicit preparation size; a valid `run --res` overrides
the pair. `build-all` restores its temporary profile environment on success and
failure, and an empty impact plan does not apply it. x86_64 preparation is unchanged.
Kernel no-build state and the local Orchestrator's user state include the effective
aarch64 framebuffer pair, so an existing stamp detects a changed resolution and
requests the user rebuild before kernel/boot through the existing dependency checks.
The aarch64 user-program cache binds the actual framebuffer compile environment,
including presence: a direct user build with unset values is distinct from explicit
defaults. x86 framebuffer changes do not affect these user cache/state fields.
When Orchestrator itself is an external hotload input, its user-state framebuffer
binding remains outside the local artifact state, like its existing feature/artifact fields.
The initial missing-stamp freshness/synchronization contract remains unchanged.

Preparation has no arbitrary QEMU argv: use `KAGIROI_QEMU_ACCEL=tcg` (or the
appropriate explicit environment/features) when preparing for such a run.
The run caller alone interprets its existing QEMU acceleration hints and passes
them to the resolver. Run-only scenarios/hotload settings still need matching
preparation inputs and freshness checks. The strict direct-QEMU Codex profile,
authorization checks and no-build rejection rules are retained.
Embedded service bytes can change the enclosing ELF even when source files are unchanged.
After a digest mismatch, preserve the failed attempt and resolve the PC again
from the completed canonical run build; keep the exact-digest check enabled.

For the native bootstrap service boundary, `bootstrap_service_state: true`
selects a separate fixed diagnostic mode. Its current source is
`libraryOS/orchestratoros/src/spawn_server/native_bootstrap.rs:142`, in
`NativeBootstrapDriverV1::service_with`. Supply the reviewed instruction address,
the current Orchestrator ELF digest and `expected_kernel_elf_sha256`. Variables,
extra registers, timed sampling, delayed breakpoints and the other special
capture modes are rejected when this mode is selected.

```json
{
  "elf": "orchestratoros",
  "source_file": "libraryOS/orchestratoros/src/spawn_server/native_bootstrap.rs",
  "line": 142,
  "variables": [],
  "bootstrap_service_state": true,
  "instruction_address": 22226500,
  "expected_elf_sha256": "1111111111111111111111111111111111111111111111111111111111111111",
  "expected_kernel_elf_sha256": "2222222222222222222222222222222222222222222222222222222222222222"
}
```

The example digests are placeholders. The address must still resolve to the
reviewed current ELF site. This lane pins the current QEMU 11.0.1 executable
and relevant Kernel/Orchestrator source files; a changed binary, source,
instruction operand or DWARF layout is unavailable until reviewed. Kernel and
Orchestrator modules are loaded for host-side symbol/type metadata. Mandatory
global/member offsets are resolved before the first guest Continue; no inferior
function or expression is evaluated. QEMU is already paused by the existing
`-S` launch at that point.

While the breakpoint remains stopped, two bounded request/reply exchanges in
the private capture directory ask the existing runner-owned QMP connection for
CPU identity before and after the state reads. Each census requires the same
debug-stopped VM, QEMU version and four unique CPU objects. The GDB remote TID
selects the QEMU CPU index; `query-cpus-fast` supplies that CPU's QOM path and
fixed `qom-get` reads supply `mp-affinity` and `has_el2=false`. QMP host thread
IDs are not guest CPU/PID identifiers. MPIDR_EL1 itself is not exposed by this
QEMU's GDB register XML. The affinity must match exactly one registered Kernel
`CORE_MPIDR` entry; no core-index fallback is used.

The producer requires an explicit valid `g` packet response, fixed system
register reads and an AArch64 EL0 stop. It then checks current full PID 1,
TTBR0 against both address identity mirrors, ProcTable scalar identity,
matching loaded instruction bytes, and the reviewed self/stack location before
reading the phase discriminant. `next` and Vec length are emitted together only
when both DWARF scalar locations resolve; otherwise both are null with
`counts_status=unavailable_dwarf`. No Vec elements, driver aggregate, capability
or raw register/packet dump is emitted. Guest memory reads are restricted to
the fixed fields and instruction spans, with a total 4 KiB budget.
The Kernel code comparison uses 64 bytes at its actual ELF entry, within one
validated file-backed executable LOAD. This anchor remains available when
`current_pid_for_core` is inlined and has no independent function symbol.
Current PID and address-space identity still come from the stopped guest's
separately checked state; the entry bytes are an image comparison only.

`stop.json` uses `kagiroi.gdb.bootstrap_service_state.v1`. A successful complete
family is `status=observed`; any missing, ambiguous or changed required input is
`status=unavailable` without partial CPU/process/state fields. An unavailable
observation remains a failed capture and uses the existing debugger/QEMU
cleanup path. If the final detach or publication fails, a separate `failure.json`
uses `kagiroi.gdb.bootstrap_service_failure.v1`: fixed reason categories, the
observation's unavailable category, and numeric SBError type/code only. It
contains no earlier CPU/process/state snapshot or raw debugger error text.
The host rejects this artifact even if LLDB exits successfully. A finish
exception also terminates the owned debugger with exit 78, including when the
failure artifact cannot be written. Canonical `stop.json` is linked only after
its private pending file has been fully written and closed. An unsupported
keep-stopped detach never falls back to resuming the guest; QEMU stop remains
owned by the runner. Expiry, foreign PID or an unexpected stop does not cause automatic
Continue, retry or a larger budget. The ordinary capture modes retain their
existing behavior. This snapshot remains diagnostic-only: `runtime_admission_validated`,
`guest_loaded_code_attested`, `acceptance_eligible`, `release_proof` and
`direct_merge` are false. It is not whole-image loaded-code authority or strict
guest acceptance.

Before selecting a conditional branch, trace its preconditions back to the
current producer's input bounds and relevant functional tests. For example,
the KEX loader splits payload and zero-fill at destination page boundaries, so
its copy requests cannot reach a branch requiring two or more pages. Choose a
reachable transition before running the diagnostic; increasing the deadline
does not repair a mismatch between the producer and the selected branch.

The default `dev-fast` profile has `debug=1`: local variables may be unavailable. Optional
`variables` requests add diagnostic `frame variable` commands; the structured
stop verifier does not establish their successful evaluation. Do not claim
variable inspection from a register-only capture or request capability/secret fields.
When the bound ELF's instructions use other argument/saved registers, optional
`extra_registers` accepts up to eight distinct names from `x2` through `x29`.
Missing, unexpected or malformed registers invalidate the stop observation.

For a caller investigation where values must not be retained, set
`stack_pcs_only: true` together with the exact `instruction_address` and
`expected_elf_sha256`. This mode supports the same four canonical ELF names,
requires empty `variables` and no `extra_registers`, and accepts only AArch64
`ET_EXEC` with fixed virtual addresses. PIE/ASLR relocation is not supported.
Before QEMU starts, bounded ELF64 program headers establish file-backed,
non-writable executable ranges. Any other `PT_LOAD` memory extent overlapping
those bytes, including writable or zero-fill-only aliases, is rejected. At the matched
breakpoint, at most 32 selected-thread frame PCs are read; out-of-range values
are discarded before serialization. No register values, variables, raw backtrace,
LLDB stdout or LLDB stderr are retained; `lldb.log` remains empty.
The typed observation contains `stack_pcs` and `stack_end` (`end_of_stack`,
`outside_bound_code`, or `depth_limit`). A full vector must report `depth_limit`;
LLDB unwind termination does not prove stack completeness. The host checks the
exact fields, first PC, every code range and non-acceptance flags. The stop file
is opened without following symlinks or waiting on FIFO writers, must be regular,
and is limited to 4096 bytes. Its digest binds exactly the parsed bytes.
To sample a later invocation, optional `breakpoint_delay_ms` accepts an integer
from 0 (the default) through 10000, only nonzero in this bound code-address mode
or the fixed image-copy target mode below.
The runner first resolves the breakpoint, disables it, resumes asynchronously,
waits for the requested host interval, confirms the guest is still running,
stops it synchronously, and enables the breakpoint before resuming to the match.
Every transition is checked in one Python statement. A failed transition prevents
observation publication; detach keeps the guest stopped if continuation or
observation preparation failed. The producer publishes `stop.json` only after
successful detach, so a Python exception at that last step cannot become success
merely because LLDB continued its batch file.
`stop.json` binds the requested `breakpoint_delay_ms` and measured
`breakpoint_delay_elapsed_ms`. The latter must cover the requested interval and
remain below the debugger budget derived from the invocation. These are host
timings, not guest progress or liveness evidence; the common deadline is also
enforced independently by the runner.
This is one breakpoint sample; it does not establish a dominant caller.
The source hash and exact PC are bound independently: for an explicit PC,
review the current ELF's instructions, branches and DWARF against the intended
source transition before running. A service code-PC match does not by itself
identify its PID or attest the bytes loaded by the guest. For example, a
Display-only branch in OrchestratorOS can diagnose post-commit progress without
proving Display entry, QoS publication or surface-capture acceptance.

For a stalled Kernel whose PC is not yet known, optional `sample_after_ms`
selects a separate `timed_kernel_code_sample` diagnostic. It must be an integer
from 1 through 60000, below the debugger budget. It requires `kagiroi_kernel`,
a `kernel/src/` source location, `stack_pcs_only: true`, a reviewed instruction
address and exact ELF digest, empty variables/register requests, no image-copy
target and zero breakpoint delay. The instruction/source location is an input
anchor; this mode installs no breakpoint and does not claim a match there.

The owned debugger resumes asynchronously, waits that bounded host interval,
requires the guest still running, then synchronously stops it. It reads the
complete census of at most four valid CPU threads and at most sixteen frame PCs
per thread. Additional threads fail closed. Only aligned PCs in the bound ELF's
file-backed, non-writable executable ranges are retained. A thread outside those
ranges records an empty vector with `outside_bound_code`, without its raw PC.
Invalid/duplicate threads, missing initial frames and a changed census fail.
No register, variable, memory dump or raw debugger output is retained.

The exact-field verifier checks thread/depth bounds, code ranges, interval and
the existing 4096-byte stop-file limit. Publication still follows successful
detach and the original guest epoch deadline plus source/ELF/debugger revalidation.
Timed sampling configures and checks LLDB's `use-g-packet-for-reading` before
connection. In [QEMU 11.0.1](https://github.com/qemu/qemu/blob/v11.0.1/gdbstub/gdbstub.c),
the `g` handler synchronizes accelerator state while the individual `p` handler
does not. [LLDB 22.1.6](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.6/lldb/source/Plugins/Process/gdb-remote/ProcessGDBRemoteProperties.td)
defaults that setting to false. LLDB transfers registers internally for frame
unwinding; only bounded PCs are retained. LLDB can fall back to individual reads
if its bulk read fails, so the report records `register_read_policy: "prefer_g"`
and `register_freshness_verified: false`. The verifier also requires a fresh,
unchanged LLDB stop ID, which does not attest accelerator-state freshness.
Unavailable/sentinel, noninteger or unaligned PCs fail rather than becoming
an outside-code observation. Use samples to select a subsequent observation;
do not treat their code positions alone as a confirmed failure location.
Use, for example, `sample_after_ms: 30000` with guest 60/debugger 50 seconds.
The interval is host timing; sampled stacks do not prove completeness, a dominant
caller, PID identity, loaded-code custody or runtime/acceptance/release success.

To distinguish the target of an initial-image copy without retaining register
values, use the separate `image_copy_target_pid` mode: a nonzero `u32`,
`elf: "kagiroi_kernel"`, `source_file:
"kernel/src/arch/aarch64/syscall/wait_memcpy_reclaim.rs"`, `line: 44`, empty
`variables`, no `extra_registers`, and `stack_pcs_only: false` (or omitted).
Explicit `null` is invalid. The expected PID comes from the investigated caller;
native Display bootstrap reserves PID 2 in `spawn_policy`, and a current CPU's
PID does not identify the copy target.

This mode requires the exact ELF digest and the address of the unique call from
`sys_exo_memcpy` to `InitialImageMutationCustodyV1::capture`. Its source digest,
exact symbols and three preceding argument instructions are checked before QEMU
starts. Bounded ELF metadata reads use the unique executable, non-writable
`PT_LOAD` mapping, reject overlapping mappings and read actual loaded-file bytes
rather than section offsets. Changed symbols, source or instructions require a
new source/ELF review. Do not reuse an address from another build.

At that pre-call breakpoint, the fixed LLDB producer reads valid 32-bit `w0`
with explicit error checks. It retains only `expected_target_pid` and the boolean
`target_pid_matches_expected`, alongside the bounded code-PC observation; raw
values and debugger output are discarded. Both true and false are valid
diagnostic observations. The host verifies the exact payload and context but
trusts this producer for the boolean because the actual PID is not retained.
A match establishes neither the callee's success nor completed copying, service
entry, incarnation, loaded-code custody or surface-capture/hello-hotload acceptance. This is one sample
with the existing deadlines and detach-before-publication rule, not an
until-match retry. The original `stack_pcs_only` mode still reads no registers.

Changes to the debugger module also require review and rebinding of the existing
whole-source pin for its ambient-authority rejection. Preserve the exact guard,
its name-resolution checks and the credential boundary's negative corpus.

```bash
KAGIROI_LOG_DIR=out/review/qemu-debug-current/logs out/broker/bin/kagiroi-broker --scope qemu-gdb-capture --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- --arch aarch64 run --headless --timeout 180 --qemu-gdb-capture out/review/qemu-debug-current/capture-config.json
```

Use a fresh `KAGIROI_LOG_DIR` each time; keep the existing Cargo cache. A GDB
capture requires a normal canonical build, no custom QEMU arguments, no network,
no Codex auth/collaboration and no strict conversion. `qemu-guest-contained`
and `descendant-contained` retain their existing contracts. This diagnostic
does not satisfy surface-capture/hello-hotload.

The log directory contains `run-meta.json` plus `gdb-capture-*/capture.json`,
`stop.json`, `commands.lldb` and `lldb.log`. The default typed stop observation
records the matched breakpoint's selected CPU, five base registers plus requested
extra registers, and actual source file/line. Code-address mode records the
bounded PC vector; image-copy target mode adds its expected PID and match boolean.
Its companion
report binds the current broker action/source generation, QEMU process-start
identity, configuration, ELF, debugger, run metadata, command script and
observation hashes. It records the budget actually used, its runner guest epoch
origin, capture elapsed time and elapsed time from that epoch. Budget fields in
the JSON input are rejected. An invalid observation is not reopened for report hashing.
`debugger_commands_completed` means that capture succeeded; the separate
`qemu-run-outcome.json` can still report timeout and the OS can still be faulty.
All debugger artifacts are `diagnostic_fallback`, `acceptance_eligible=false`,
`release_proof=false`, `direct_merge=false`; loaded-code custody is not attested.

QMP stop/register/read/resume observation remains available through the existing
`--qmp-exec` entry. For QMP-only boot diagnostics, explicitly pass
`--autoscript ''`: the generic headless default otherwise inserts shell actions
whose readiness barrier can prevent later timed QMP observations while boot is
stalled. Keep shell readiness mandatory for actual shell/collaboration actions.
For a minimal CPU observation, request only `p /x $pc` through
`human-monitor-command` with the explicit `cpu-index`; use stop/query-status/
read/cont in order. QMP responses in stdout are diagnostic observations, not
structured guest evidence or loaded-code custody. A timed-out guest remains
incomplete even when all QMP commands return successfully.
`--qemu-debug` is the existing detailed-log option, not the
GDB capture option. Upstream references: [QEMU GDB usage](https://www.qemu.org/docs/master/system/gdb.html)
and [LLDB remote protocol](https://lldb.llvm.org/resources/lldbgdbremote.html).

## Common Baseline
コードを変更した場合の標準 gate は次を基本にする。

gate の集合は canonical changed-impact plan と source / input identity で決める。
新変更では plan が失効させた範囲を再検査し、手動の全検査集合を毎回足さない。
再利用は既存 verifier が現在入力へ有効と認める結果だけである。canonical DevelopmentCycleV1 は、
source generation が同一の pass に限り、同じ lane で前の cycle が記録した receipt を照合して
再利用できる（[Same-lane gate pass reuse](#same-lane-gate-pass-reuse)）。同じ不変入力を読む独立診断は
正規 bundle にまとめ、各結果と失敗を個別に残す。必要な gate が通れば、既に許可された
live / 回収へ依存順に進み、段階ごとの再承認や大きな packet の作成を待たない。
失敗・typed block・未知の effect / outcome・scope / window 変更では停止する。
source drift、必須 gate、期限、class、authorization、KEEP、失敗証跡は緩和しない。
別 generation・別 lane の receipt の流用、fail / timeout / blocked の再利用、unknown outcome の
再試行は認めない。

時間比較では同じ lane / input / class の fresh flight を対照にする。
broker `result.execution.request_elapsed_ms` と singleflight `timing_v1.wall_duration_ms`
を分け、差は broker 管理処理等を含む差分（内訳未分解）として示す。両者に含まれない時間は broker 外時間とし、
編集や準備の内訳を観測せず全て無駄な待ちと断定しない。text log から acceptance を判定しない。

DevelopmentCycleV1 の親終了観測は、child の `development-cycle.json` にある
`broker_context` が今回の broker action / owner episode / semantic environment /
開始時 source generation と一致する場合だけ、既存の cycle artifact root を更新する。
docgen 後の cycle / SLO source は、この開始時 source とは別に検証する。
archive/reset 前の拒否、報告欠落、古い owner、不正な報告は、今回の owner evidence
directory の `development-cycle-parent-rejection.json` に非受入診断として記録する。
その保存が失敗しても、旧 root の親観測を今回の証跡として採用しない。
この境界は中断した cycle の identity 復元や archive/reset の crash-reentry を保証しない。
identity 不明の残存 artifact を手製の成功・失敗 cycle JSON で補完しない。

host の再起動の後は同じ APFS volume でも `st_dev` が変わる。前回の cycle の pointer / history
sample が指す記録済み bundle だけは、署名済み identity の device を今の workspace root の device と照合し、
path・inode・uid・mode・birth time は完全一致のまま求める。今回の flight と recovery が仕上げる停止 owner は
device も含めて照合し、拒否した bundle と field ごとの署名値・観測値は rejection の `binding_rejection` に残す。

途中で止まった cycle の作業用ファイルが残っていると、次の cycle は
`PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING_WITH_OWNED_ARTIFACTS` で止まる。どの cycle の記録か
分からないものを上書きしないためである。残っているのは合格の記録ではなく、作り直せる途中の
ファイルなので、次のように別の場所へ移してからやり直す。

1. 前の cycle の broker と子プロセスが終わっていることを確かめる。
2. `out/reactor/development-cycle-v1/` にある次の8つだけを、新しく作った
   `out/run/interrupted-cycle-<日時>/` へ移す: `gate-plan`、`impact`、`preflight`、
   `artifact-lifecycle-baseline.json`、`current-cycle-reset.json`、`generation-preparation.json`、
   `goal-current.json`、`goal-frontier.json`。
3. `history`、`cycles`、`failed-cycles`、`current.json`、見覚えのないファイルは動かさない。

```bash
out/broker/bin/kagiroi-broker --scope fmt --execution-class authority-free-local-diagnostic -- cargo fmt --check
out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- cargo run --package xtask -- build-all
out/broker/bin/kagiroi-broker --scope test --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- cargo run --package xtask -- test
```

`boundary-policy` の前には、現在の source generation と一致する Kernel の
Cargo metadata capture が必要である。
編集、必要な docgen、commit を終えてから、次の command を実行する。
capture 後の commit も source generation を変えるため、古い capture の成功を
そのまま使わない。旧 artifact を保全し、変更後に再取得する。通常の
`cargo metadata` の stdout や手製JSONは broker terminal-bound capture の代替にならない。

```bash
out/broker/bin/kagiroi-broker --scope boundary-policy-v2-cargo-metadata --execution-class authority-free-local-diagnostic --timeout-secs 600 --capture-stdout out/review/boundary-policy-v2/cargo-metadata.json -- cargo metadata --locked --offline --format-version 1 > out/review/boundary-policy-v2/cargo-metadata-broker.log 2>&1
```

Cargo は package の `build.rs`、`src/lib.rs`、`src/main.rs`、`src/bin/*.rs`、
`src/bin/<name>/main.rs`、`tests/`・`examples/`・`benches/` 直下の `*.rs` と
その一段下の `<name>/main.rs` を自分で target にするため、これらの追加・削除・改名は
Cargo.toml を変えなくても Cargo metadata と上記の pin を変える。impact manifest は
path ごとに最初に一致した rule しか使わないので、この obligation は manifest の rule ではなく
`autogenesis_core::gate_plan::path_supplemental_obligations` が、どの path の rule の
obligation にも足す。changed path には追加・削除・変更の区別が無いため、中身だけの変更と
同じ形の module（例: `xtask/src/cmd/build.rs`）でも boundary-policy が選ばれ、その cycle には
上記の capture が要る。任意の場所の `Cargo.toml` / `Cargo.lock` も同じく選ぶ。

同じ関数は、ある package の試験が自分の package の外の file を読む組のうち manifest の rule が
選ばない組（`CROSS_PACKAGE_INPUT_OBLIGATIONS`。今は `xtask/support/broker-policy.v1.json` と
その schema を読む task runtime・broker・dev controller・install script の試験）でも、読む側の
gate を足す。表の試験（`cargo test --package autogenesis_core cross_package_inputs`）は、表の各行の
読む側の file が今も入力を読んでいることと、入力の変更で読む側の gate が選ばれることを確かめる。
表に無い新しい `include_str!` / `include_bytes!` を自動では見つけないので、package の外の file を
読む試験を足すときは、表に行を足す。

DevelopmentCycle の外側の broker timeout と各 gate の deadline は別である。
gate の既定 deadline は固定 bucket 見積から計算して60〜900秒に収める。
例えば `build-orchestration` の見積5,400,000msは実測時間でも90分の実行許可でもなく、
既定の child deadline は900秒である。必要な実行時間は current plan と
`gate-timing-report.json` の実測・終了理由から判断する。
既存の `KAGIROI_GATE_TIMEOUT_SECS` は1〜3600秒を指定できるが、
一つの gate だけでなく全対象 gate に適用される。外側の予算には他の逐次 gate と
cleanup の時間も確保し、内外を同じ秒数にしただけで全 gate の最大枠を保証しない。
予算を明示し直す場合も検査集合・判定・freshness を維持する。
中断した cycle の個別 pass receipt は保全する。別 cycle の pass を使えるのは
[Same-lane gate pass reuse](#same-lane-gate-pass-reuse) の条件で照合した場合だけであり、
それ以外の receipt を別 cycle の成功へコピーしない。

DevelopmentCycle の速度判定は二つの区間に分ける。preparation は broker の request 受理から
gate executor が最初の gate を開始するまで（controller / xtask の build と cycle 内の準備）、
first feedback after gate start は最初の gate 開始から最初の impacted semantic gate が
terminal になるまで（gate 自身の compile と、それより前に実行される gate を含む）である。
判定は preparation 60,000ms 以内（暫定の運用予算）かつ first feedback after gate start
30,000ms 以内とする。以前の条件（両者の合計 30,000ms 以内）より緩く、broker 受理から
最初の feedback まで最大 90,000ms を許す。60,000ms は2026-11-13の user review で決めた
暫定値で、[preparation reference corpus](../../plans/evidence/issue195/runs/cycle-timing/preparation-reference-corpus-20261113.json)
（91 cycle、p95 55,790ms、最大 70,369ms、88件が予算内）は参考データであり、予算をそこから
導出していない。controller の cold build 目標（D4b、15,000ms）は preparation の内訳として
別に管理する。`timing_split` には request 受理から最初の feedback まで、および request 受理から
SLO 評価までの時間も残す。後者は broker が request を受理した時点から数えるため
host slot など broker 開始前の待ちを含まず、broker の process 終了までも含まない。
開始点を動かして待ち時間を隠さない。未達の必須 SLO は typed blocked のままで、
cycle を `done` にしない。速度だけが未達だったときは、同じ cycle をもう一度実行する。
ソースが同じなら、合格した gate は [Same-lane gate pass reuse](#same-lane-gate-pass-reuse) で再利用される。
短い検査を含む gate に試験をまとめるとき、まとめた gate の見積もりが30秒を超えるなら、残っている短い検査の後に置く。

xtask の試験 gate の重複除去: filter なしの xtask 全件試験の gate が plan にあるときは、既定 target の filter 付き xtask 試験の gate をすべてそれに統合する。無いときは、filter 付きの xtask 試験（既定 target、`--` の後の引数なし）のうち、自分の filter が別の選ばれた filter を部分文字列として含むものを、含まれる filter のうち最短のもの（同じ長さなら gate id の小さいもの）の gate に統合する。libtest は（`--exact` なしで）名前が filter を含む試験を package の各 test binary で流すので、統合しても実行される試験の集合は変わらず、各試験が 1 回だけ流れる。統合先の gate の `invalidation_reasons` に `semantically_subsumed_gate=<id>;command_digest=…;subsuming_filter=<filter>;coverage=libtest_substring_filter_same_package_default_targets` を残す。重なるだけで包含しない filter（例: `development_cycle` と `autogenesis`）は両方残す。狭い変更でその filter だけが選ばれる場合は、その gate のまま流れる。

impact manifest の `profiles` は、同じ検査設定を複数のパスに割り当てるための定義である。各ルールは従来の順序で判定し、ID とパスを個別に記録する。未定義の参照と同一項目の上書きは拒否する。

通常の `check` では、Git が既存の通常ファイルの編集と確認し、`build-orchestration` の利用先を特定できる変更だけなら、対応する試験を選ぶ。共有する入力は利用先の両方を実行する。broker の引数処理を調べる共通試験が計画に含まれる場合、計画内の全変更パスで専用の試験がすべて実行対象になったときだけ、その共通試験を統合時まで見送る。共通試験の入力一覧や broker 本体を一緒に変更した場合は見送らない。辞書生成などの IME スクリプトで専用の Python 試験を実行する場合は、DisplayOS の代表として `ime_mozc_contract_tests` を選ぶ。追加は `kagiroi_dev_cycle.py`、`kagiroi_guest_slot.py`、`kagiroi_lane_status.py` の3本に限って専用試験を使う。その他の追加、削除、変更種別や利用先が不明な入力では、個別分割をせず、統合時に一式を実行する。

invalidated gate の実行方針は呼出し元が明示する（`execution_policy`）。

- 汎用 `autogenesis gate-plan` は
  `stop_after_first_failure`。最初の非受入verdictを保存した時点で停止し、残る必須gateは
  `gate-timing-report.json` の `deferred_gate_ids` に残す。
- canonical DevelopmentCycle（`dev --changed` の closeout と Task の cycle）は
  `collect_independent_failures`。既存の順次実行順のまま、通常の失敗を集めて
  独立した後続 gate を続ける。並列化や gate DAG ではない。
  - 続行するのは、終了・回収・source・出力・supervisor outcome・残予算がすべて
    確認でき、検証済み receipt に記録された通常の失敗だけ。具体的には、cargo test の
    非 0 終了（host test receipt の内側の理由も同じ）、許可済み cargo check・fmt の非 0
    終了、回収済みの gate 固有 timeout。
  - 次の場合は停止する: source・tree の変更、隔離不能、command・完了契約・証跡の結び付きの
    異常、子の終了不明・survivor・cleanup 未完、cancel、memory・出力予算の超過、
    未知の outcome・reason、artifact の不備、全体予算の不足。単一の blocking_reason
    ではなく、実行事実を先に見て判定する。
  - 失敗の後に続けてよい gate は、直接の cargo test・check・fmt だけ。それ以外（host gate
    など）に来たら停止する。
  - 失敗後の追加 gate は、計画した gate の期限総和にもとづく残予算で開始してよいかを判断する。
    gate 段の wall time の厳密な上限ではない。Task 全体の deadline・cancel・累積出力上限は、
    既存の外側 supervisor が引き続き管理する。
  - timing には `not_run`（未実行の gate、理由、原因 gate）、`stopped`（停止の記録）、
    `failed_gate_ids` が加わる。未実行の gate に receipt は作らない。
  - 全体の理由: 停止があれば `GATE_EXECUTION_STOPPED`、通常の失敗か依存による未実行が
    残れば `INVALIDATED_GATE_FAILED`。必要 gate と結果・未実行の対応が崩れていれば、
    `GATE_RESULT_MISSING_ID` などの理由をそのまま残す。reuse の検査はこの理由を上書き
    しない。

どちらの方針でも、未実行をpassにしない。失敗がある部分集合・成功だけの不足集合はいずれも
completion non-successである。成功時は全必須gateを実行する（正当な reuse を含む）。

`build-orchestration` は `crates/autogenesis_core/src/orchestration_suites.rs` の
`SUITES` を順に実行し、全件の成功を要求する。個別の試験も同じ `Runner` に従い、
開発環境の `python3` または `/usr/bin/python3` に `-I -S` を指定する。
旧 bash broker / singleflight の shell suite と phase runner は標準入口の切替で削除済みで、
この gate の構成要素ではない。canonical host gate は `CARGO_ALIAS_*`、`BROKER_TEST_*`、
`KAGIROI_BUILD_BROKER_TEST_*`、`KAGIROI_SINGLEFLIGHT_TEST_*` などの test control 環境と
外側の toolchain 環境を除去してから起動する。focused receipt を full gate へ昇格せず、
検査や durability を省略しない。

format gate は `cargo fmt --check` または `rustfmt --edition 2024 --check <paths...>` を使い、bare `rustfmt` は使わない。標準入口は `out/broker/bin/kagiroi-broker` とする。formatter の mutation mode（`--check` なしの `cargo fmt` / `rustfmt`）は formatter 自身が source generation を変え、flight が必ず `source_generation_changed_before_publish` で終わるため、broker は最初の child より前に `blocking_reason="formatter_mutation_changes_source_generation"`、exit 64 で拒否する。formatter を暗黙 allowlist に入れたり、変更後 generation を同じ action の成功として採用したりしない。in-place 整形は source 編集として broker 外の正規入口 `python3 -I -B scripts/kagiroi_rustfmt_in_place.py <paths...>`（または `--changed`）で行い、同 helper は1 file ずつ（`mod` の子を辿らず）整形し、`--changed` では HEAD で未整形だった `include!` 断片等を変更しない。同 helper が表示する `cargo fmt --check` の fresh broker flight の TerminalV2 だけを format verification に使う。helper の出力は証跡ではない。

同一action/source generationはjoinし、異なるactionはqueueし、ownerだけがrepo-global lock（broker の `repository.lock` の singleflight guard）を持つ。長時間 gate は用途ごとの具体的な正整数を付け、標準 build/test は 3600 秒で上限を固定する。owner は wrapped command を専用の session と process group で起動し、timeout cleanup は wrapped command の process group を TERM/KILL して orphan を防ぎ、timeout は pass ではなく `blocking_reason="wrapped_command_timeout"` の blocked attempt として扱う。guard は active lock と repo 内の未guard cargo / xtask / rustc を広く遮断し、既存の未guardプロセスを検出した場合は `blocking_reason="active_unguarded_process"` で fail-closed にする。QEMU は unguarded な xtask live run または `--artifact-dir` / `--remote-ops-port` / `--hostfwd-udp` / `--display` / `--web-port` の明示 target 競合だけを遮断し、非競合の persistent target は通常の clean build/test blocker にしない。cargo test を手動で並列分割しない。broker/guard evidence が `blocked=true` の場合はその flight を停止し、`blocking_reason` と evidence path を報告する。joinerはowner結果採用直前にもsource generationを再計測し、staleならfail-closedにする。

temporary worktree で broker gate を実行した場合、その worktree の削除前に全 broker process を wait し、git common directory の `build-broker/active.json` が retire 済みであることを確認する。ActiveV2 は共有 scheduler authority だが owner artifact path は実行元 worktree に bind されるため、live/stale ActiveV2 が指す temporary worktree を先に削除すると、後続 request は predecessor terminal を再構築できず `active_v2_invalid` で fail-closed する。この状態を broker が自動削除・自動 quarantine してはならない。owner root または owner artifact が欠けた場合は、ActiveV2 と diagnostic を保存し、operator が exact path・digest・dead process identity・欠落 artifact を確認した場合だけ recoverable move で quarantine する。

broker、singleflight、custodian の helper は、root 所有の OS Python を `-I -S` で
gate ごとに数千回起動する。macOS の CommandLineTools Python は bytecode を書かない
（`dont_write_bytecode`）。版によっては stdlib の `__pycache__` を同梱しないため、毎回
`re` / `json` / `subprocess` などを source から compile し直す。その結果、
build-orchestration が実測で約 2 倍遅くなり、900 秒の上限に近づく。broker test や gate が
急に遅くなった場合、または CommandLineTools を更新した後は、読み取り専用の診断
[host Python bytecode check](../../../scripts/kagiroi_host_python_bytecode_check.py)
（`python3 -I -S scripts/kagiroi_host_python_bytecode_check.py`）を実行する。
`status` が `degraded` の場合は、出力された `remediation` の command
（OS 所有 interpreter による `sudo ... -I -m compileall -q -j 0 <stdlib>`）を operator が
実行し、root 所有の bytecode を root 所有 stdlib の隣に置く。repo の code を root で
実行しない。`-X pycache_prefix`、`PYTHONPYCACHEPREFIX`、同一 user が書ける cache
directory は、same-user code が protection domain 内に bytecode を供給できるため使わない。
この check は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`
とし、gate の pass 条件にも authority にもしない。

agent 間の並列 build/test には [parallel workspace helper](../../../scripts/kagiroi_parallel_workspace.py)
を使う。`create` は指定名の独立した Git repository を、既定で source checkout の
sibling directory `parallel-kagiroi/<name>` に作る。基点は確定済み `HEAD`、別の
commit は `--ref` で明示する。dirty source、untracked files、credentials、
`out/cargo`、既存 broker state はコピーしない。既知の ignored compile input
`dist/compat/rootfs.cpio` だけは、存在する場合に FD identity と SHA-256 を確認して
独立ファイルへコピーする。APFS では copy-on-write clone（新しい inode、nlink=1、mode 0600）とし、
clone できない filesystem では byte copy にする。どちらも複製後の bytes を再 hash して照合し、
manifest の `compat_rootfs.copy_mechanism` に記録する。同時に、`kernel/build.rs` が読む `rootfs.cpio.sha256` を
コピー済み bytes の digest から作り（source 側の manifest と不一致なら拒否）、
xtask が rootfs の鮮度判定に使う `rootfs.packages.txt` もコピーする。これがないと
最初の build が rootfs を再生成し、broker が外部 compile input の変更として拒否する。不存在または `--skip-compat-rootfs` は bootstrap manifest
へ記録し、必要な consumer の実行可否は各 broker が新しい source/input fence で判定する。
`create` は `--owner <session-id>` と有限の `--ttl-hours <1-720>` を必須とし、
`.git/kagiroi/parallel-workspace-lease.json` に owner・期限・世代を書く。owner は
`renew --owner ... --ttl-hours ...` で延長し、作業を統合し終えたら
`release --owner ...` で lease を解放する。release / 期限切れは回収の権限ではなく、
後述の [Storage Lifecycle](#storage-lifecycle) の plan 候補になる条件だけを与える。
lease を持たない旧 lane は `legacy_unleased` として報告し、最終活動が idle 期間内なら保持する。
source が Storage Lifecycle の自動回収を有効にしている場合、新しい lane は同じ schema を
実装しているときだけ、その machine-local policy を引き継ぐ。`kinds` は source の設定をそのまま
引き継ぎ、広げない。lease、cache、過去の回収記録はコピーしない。旧 ref が schema 非対応なら
`destination_storage_schema_unsupported` を記録し、設定は作らない。設定の `workspace_root` と作成先の
ボリュームが異なる場合も、`storage_root_on_another_volume` を記録して設定の継承を見送る。
別の SSD の空きが減ったときに元の SSD のキャッシュを消すことを防ぐためである。lane の helper（静的に読む
`REVERSIBLE_KINDS` と `AUTO_KINDS_RULE`）がその `kinds` を受理できない場合、たとえば部分集合の規則を
持たない helper へ 4 kind 以外を渡す場合も、`destination_storage_kinds_unsupported` を記録して
設定を作らない。lease owner が `kagiroi-task:<id>` の Task lane は設定を引き継がず、manifest の
`storage_maintenance` に `{"inherited": false, "reason": "task_lane_lifecycle_owned_by_task"}` を記録する。
Task lane は候補をデータとして適用する場所であり、その回収は Task 自身の retire / sweep
（`task_lane_retire`）が持つ。作成元が opt-in していれば、Task lane の flight-end も作成元の回収を起動する。
候補コードを host で実行させない境界は、broker が helper を実行する前の closure 照合
（[Storage Lifecycle](#storage-lifecycle)）であり、この非継承ではない。既存の稼働中 lane の設定は変更しない。

host admission の checkout config（`.git/kagiroi/host-admission.json`）は、broker の cycle が committed source と
rootfs のほかに必要とする machine-local な入力である。作成元の checkout に config があり、移植できる
（`mode=shared`、`ledger_dir` が `$HOME/.kagiroi/host-ram`、`storage_parent` が無いか null）場合だけ、その bytes を
そのまま新しい lane に置く（mode 0600）。移植できない config（`isolated_fixture`、Task の `storage_parent`）や読めない
config は置かず、manifest の `host_admission` に理由を記録する。作成元に無い場合は置かない。
作成元の config は、先に `python3 dev.py setup --dev-cycle` で作っておく（次の段落）。
config は予算を与える設定なので、別の lane から探して補うことはしない。別の checkout の config を使うときは、
`--host-admission-from <path>` で明示する。読取りは adapter の上限付き
reader（no-follow、non-blocking、private な regular file、1 MiB）で 1 回だけ行い、検査した bytes を書く。policy の値は
変えない。Task lane（owner が `kagiroi-task:`）には置かない。

config を作るのは `python3 dev.py setup --dev-cycle` で、メモリが 16 GB 以上の macOS で使える。`git clone` で作った
checkout と lane に置き、git worktree には置かない。policy は、同じ Mac の ledger（`$HOME/.kagiroi/host-ram`）に記録が
あればその値、なければメモリの半分か 12 GiB の大きい方を予算にした値とする。1 件の検査は 12 GiB と見込む。
既にある config は書き換えず、使えない config があれば理由を出して止まる。

既存の lane には `prepare <name> --owner <lease owner> --host-admission-from <path>` で後から置く。lease の owner だけが、
active な lease の間に実行でき、Task lane は拒否する。順序は、入力の検査 → lane の lock の下で lease・manifest・置き先の
検査 → config の配置 → manifest の記録で、拒否は配置の前に起きる（例外: 前回の配置が link と unlink の間で止まった場合の
helper 自身の一時名は、置き先を読む前に消す）。lane の lock は lane の `.git/kagiroi` directory 自体への flock で
（新しい file は作らない）、`renew` / `release` も同じ lock を取り、lock の下で読み直した lease から更新する。`prepare` は
lock の下で lease を読み直し、最初に見た lease と同じで active でなければ止める。config・manifest・lease の書込みは、
`/` から no-follow で開いた `.git/kagiroi` の directory FD に対して行い（`openat` / `linkat` / `renameat`）、途中で
`.git/kagiroi` が symlink に替わっても lane の外へは書かない。同じ内容が既にあれば置き直さず、file と directory を同期し
直して検証だけ行う（manifest の記録が同じなら書き換えない。manifest の更新が失敗した場合は次の実行が記録する）。
違う config は上書きせず `host_admission_destination_conflict` で止める。lane に不正な config がある場合、readiness は
手で退避してから `prepare` する案内を返す。他の lane の lease、entry-lock、broker state、実行証跡は
複製しない。作成時には Cargo のビルド出力（`out/cargo`）を複製する。VM の境界検査を始めるときには、起動用ディスク、検査用ディスク、Swift のリポジトリとコンパイラキャッシュを必要に応じて複製する。実行ファイルの準備と入力の照合は各レーンの broker が行う。`create` と `prepare` の出力には、`dev-cycle` の readiness の要約（`execution_readiness_summary`）を含める。
この helper には、既存の lane に rootfs を足す・置き換える入口は無い（rootfs は `create` の複製だけ）。lane の中で
rootfs を作る手順は [CONTRIBUTING.md](../../../CONTRIBUTING.md#変更に応じた検査) にある。

`create` は作成元の `out/cargo` を APFS の clone として lane に渡す（manifest の `cargo_seed`）。clone は書き換えるまで
block を使わないため、lane が保存するのは自分が作り直した成果物だけになる。Cargo は source file の更新時刻と成果物の
fingerprint の時刻を比べて再 build を決める。作成元の file の clone は作成元と同じ時刻と内容を持ち、git が lane に
書いた file（別の commit、または checkout 全体）は clone したどの成果物よりも新しいので、その crate と利用側だけが
再 build される。作成元で flight が動いている間（`.git/kagiroi/build-broker/active.json` がある間）は、書きかけの
成果物を避けるため渡さない。作成元に出力が無い、別 volume、macOS 以外の場合も渡さず、理由を `cargo_seed.state` に残す。
複製した出力のうち作成元の checkout を指す path は lane に向け直す（rustc の dep-info と、Cargo が `.fingerprint` に
持つ package の外の入力）。作成元の path を成果物や fingerprint に持つ unit（`env!("CARGO_MANIFEST_DIR")`、build script が
渡した source の path など）は向け直せないので fingerprint を外し、Cargo に作り直させる。結果は `cargo_seed.relocation` に
残る。向け直す前の方式で seed された lane は作成元にしない（`source_seed_not_relocated`）。
Git の worktree にある変更を検査する場合は、`create` に `--from-worktree <作業ツリー>` を渡す。コミット済みの内容を独立したレーンに取り込み、そのレーンの broker で検査できる。未コミットの変更があれば作成前に知らせる。解放時に `--archive-if-integrated` を指定すると、履歴が作成元に保管され、編集・実行・保持対象の証跡がないレーンを同じディスクの `.released` に移す。移動先と復元先は結果の `archive` に記録する。

作成元の出力は、作成元 checkout で開発サイクルの CLI の `warm` を実行して用意する。`warm` は xtask の実行ファイルと
workspace 全体のコンパイル結果を broker 経由で作る。master を更新した後に実行する。

VM を使うマージ前検査では、継続して使う独立レーンを検査先に指定できる。
開発サイクルの CLI の `merge-check` または `merge` に
`--verifier-checkout <専用レーンのパス> --verifier-owner <その所有者>` を加える。
検査元と検査先にはコミット済みのクリーンな checkout を指定する。
専用レーンのソースを候補コミットに切り替え、その場所で通常のマージ前検査を行う。
SwiftPM は同じパスに前回のビルド出力を持つため、入力が変わったターゲットだけを再ビルドする。
使用中の専用レーンには別の候補を入れられない。独立レーンでの通常の検査も引き続き使える。

helper の `status` は `.git/kagiroi/parallel-workspace.json`、独立した git-common、
object alternates 不在、output symlink 不在、各 checkout の ActiveV2 / guard の存在を
確認する。source と全 linked worktree に重なる path、cloud/network/symlink path、
既存の同名 directory は拒否し、失敗した bootstrap は削除せず保持する。
作成後は出力された workspace へ移り、その checkout の標準 broker command を使う。
別 repository 同士は同時実行でき、同じ repository の action は従来どおり join/queue する。
`CARGO_TARGET_DIR` / `KAGIROI_OUT_DIR` / broker state の外部指定や symlink で mutable
outputs を共有しない。CPU/RAM は共通なので、必要時は agent ごとに
`CARGO_BUILD_JOBS` を明示する。rootfs copy と bootstrap manifest は診断であり、
containment、acceptance、release proof、direct merge を付与しない。

`status --readiness <profile>` は、予定する実行に必要な準備を、外側の slot や
RAM admission を待つ前に読み取りだけで確かめ、`status` とは別の欄
`execution_readiness` に返す。`status` の意味と終了コードは変えない。
readiness の不足があれば終了コード 75 を返す。項目は次の 4 つに限る。

- `broker`: entry と entry-lock の存在を見たうえで、pure `--print-source-generation`
  に答えるかを確かめる。entry は entry-lock・binary・checkout・source 入力を照合してから
  答えるため、拒否された場合は broker 自身の `blocking_reason` をそのまま返す。
  呼出し元の環境で問い合わせるので、broker が拒む ambient secret もここで分かる。
- `host_admission`: `.git/kagiroi/host-admission.json` を
  `scripts/kagiroi_hostslot_adapter.py` の既存の読取り検査（鍵の集合、schema、private な
  regular file、ledger の範囲、policy contract、ledger の schema）で確かめる。加えて、
  Rust の読取り側と同じ上限で `admission_wait_ms` と `delegating_resident_bytes` を確かめる。
  policy の正規化などは `not_checked` に列挙する。
- `compat_rootfs`: `dist/compat/rootfs.cpio` の digest と `rootfs.cpio.sha256` の一致、
  `rootfs.packages.txt` の存在、inputs stamp（ある場合）と builder の一致を確かめる。
  stamp がある場合は、正規の読み手（xtask の `resolve_compat_rootfs_remote_url`）と同じく、
  lane の bootstrap manifest、または環境・origin から remote 入力を決め、stamp の
  remote digest と照合する。入力契約を持たないまま後から置いた stamp 付き rootfs は、
  正規 cycle で stale になるため not_ready とする。
- `boundary_metadata`: Kernel の capture について、broker log の
  `evidence=` が指す terminal の `source_generation` が、現在の source generation と
  一致するかを確かめる。capture transaction と payload digest は boundary-policy の
  validator が実行時に検査する。

capture については、log・capture・scope・timeout・broker 引数を常に示し（validator が見る場所）、
broker log が指す terminal の隣の `result.json` の cargo argv と scope digest が正規のものかも確かめる
（`capture_command_not_canonical`、`capture_scope_not_canonical`）。broker は scope を action identity に
含めないので、同じ tree・argv・環境の完了済み flight を別の scope で取っていると、正規の command で取り直しても
採用されて scope は正規にならない。

profile は次の 3 つである。

- `dev-cycle`: broker、host admission、rootfs を必須とする。broker は xtask `dev` を
  rootfs の consumer として扱う。boundary capture は changed-impact plan 次第なので、
  `plan_dependent` として報告するだけで止めない。rootfs の inputs stamp が無い場合は、rootfs の項目の
  `live` に `compat_rootfs_inputs_stamp_missing` として示す（plan が live を含むときだけ必要なので止めない）。
- `dev-cycle-live`: `dev-cycle` に加え、rootfs の inputs stamp を必須とする（xtask は stamp の無い rootfs を
  `inputs_stamp_missing` で stale とする）。
- `broker-command`: broker だけを必須とする。source だけを読む作業は rootfs も host admission も求めない。

必要な項目は `--require <item>` で必須に加える。不要な項目は `not_required`、確かめられなかった
項目は `not_checked` と書き、存在だけで準備済みとはしない。各項目と全体の所要時間
（`elapsed_ms`）を記録し、測定の時計の外へ隠さない。
stamp、manifest、log、terminal は、`scripts/kagiroi_hostslot_adapter.py` の上限付き
regular-file reader で読む。FIFO、directory、上限超過は、待たずにその項目の
`not_ready` として記録する。ある項目の予期しない失敗は、その項目の `not_checked`
（`readiness_check_failed`）とし、残りの項目の診断を続ける。

診断は修復しない。修復は、`repair` に示す既存の入口を使う。不足は 1 回の診断で全部を
`next_steps` に依存順（broker が先。capture の照合は broker の source generation を使う）で並べ、
項目ごとに `repair` を付ける。1 つ直して再実行すると次の不足が出る、を避けるためである。

- broker: installer
- host admission: `prepare <name> --owner <owner> --host-admission-from <切替済み checkout の config>`
- rootfs: 手動の案内だけを示す（`manual:`）。rootfs の組を持つ checkout から `--skip-compat-rootfs` を付けずに
  lane を作り直すか、この項目が ready の既存 lane を使う。helper は rootfs を足さず、置き換えず、download しない。
- capture: `mkdir -p out/review/boundary-policy-v2` と、上記の 2 つの capture command を `&&` で
  つないだ 1 行（lane の root で実行する。hostslot adapter 経由なら各 capture の `broker_arguments` を
  adapter の `--` の後に渡す）。broker の source generation が無く照合できない capture（`not_checked`）には、
  broker を先に直してから診断し直す案内を返す。scope 不一致の注意（`notes`）は `next_steps` と要約にも残す。

待ち時間の間に lane が変わりうるので、broker、host admission、validator の実行時の正規検査は
そのまま残す。readiness は `role=diagnostic_fallback` とし、acceptance、release proof、
実行の許可を与えない。

新しい helper/test の impact は exact path の `parallel-workspace` host gate に
登録する。通常の check と開発サイクル は同じ隔離 Git/filesystem regression corpus を
source-bound typed receipt で実行し、unknown path の拒否を緩和しない。

この分離は共有 TCP/UDP port、display、QMP socket、persistent target の予約ではない。
VM/live 並列実行は別途 exact target を分離し、通常の競合検査・execution class・
auth handoff を通す。source 更新は各 agent の所掌差分を review してから通常の
Git 手順で統合し、他 checkout の receipt を現在の source の成功へ流用しない。

通常の guest run は checkout ごとに port / target を明示して既存 entry を使う。

substantial な未コミット multi-agent worktree は OS cleanup 対象の
`/private/tmp` に置かず、ignored workspace-local
`.agents/worktrees/<task>` を使う。temporary worktree が不可避な場合は、長時間
gate より前に patch または commit の復旧 anchor を作る。

capture-required の stale `ActiveV2` に JournalV2 がまだない場合は、exact Active fence を保持したまま、ActiveV2 内の predecessor-bound `result_seed` から `CapturedStdoutTransactionV2.state=not_started` の canonical `BuildFlightBrokerV1` result を構築する。ProcessCustody terminal と wrapper custody を検証し、同じ owner context の strict `BuildFlightBrokerTerminalV2` が durable になった後だけ exact Active を削除する。同一 action/source generation の successor はその terminal を adopt し、異なる action は predecessor closure 後に新規 ownership を取得する。旧 capture-not-started 専用 terminal schema、互換 parser、dual-read は acceptance/diagnostic のいずれにも使わず、入力された場合は fail-closed とする。

実行 mode の `--execution-class` は既定値なしの必須 exactly-once option であり、`authority-free-local-diagnostic`、`descendant-contained`、`qemu-guest-contained`、または `containerization-guest-contained` だけを受け入れる。missing / unknown / duplicate は child、custodian、singleflight、authority projection を起動する前に、それぞれ `execution_class_missing` / `execution_class_invalid` / `execution_class_duplicate` で拒否する。class は semantic identity と action identity の両方へ bind されるため、class をまたぐ join/adoption は成立しない。例外は command、scope、timeout、class、追加 option を一切持たない pure `--check-instructions` または pure `--print-source-generation` だけであり、これらは classless query とする。query と class/command/追加 option を混在させた場合は `query_mode_requires_exact_classless_invocation` で拒否する。

現行 native backend は `authority-free-local-diagnostic` だけを実行できる。成功時も shell exit 0 は execution result に限られ、owner sibling `native-same-posix-session-diagnostic.json` (`NativeSamePosixSessionDiagnosticV1`, mode `0600`) と TerminalV2 diagnostic singleton を残す。native diagnostic の `acceptance_eligible` / `local_acceptance_eligible` / `governed_conversion_input_eligible` / `release_proof` はすべて false とし、TerminalV2 / broker-produced process-exit observation / snapshot manifest / history / sample / pointer の acceptance / release posture も false のまま昇格させない。broker process-exit observation は main process exit の観測であり descendant lifetime proof ではないため、complete success でも `role=diagnostic_fallback`、`blocking_reason=NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF` とする。authority-free execution は `secret-identity.key` を作成・読取・hashせず、RemoteOps authority observation も呼ばず、result の `secret_authority` は canonical absent / `authority_free_build=true` / `identity_in_semantic_flight=false` とする。macOS の replacement contract は `MacVzExecutionDomainV1`、Linux は `LinuxCgroupExecutionDomainV1` とする。`descendant-contained` は generic native command の実行経路ではない。macOS の `check boundary-policy` は [固定 VM 入口](#contained-boundary-policy) へ接続する。Cargo command を直接 `descendant-contained` へ渡す旧形は exact grammar に合致せず、引き続き `containerization_lifecycle_command_shape_invalid`、exit 78 で child 起動前に拒否する。その他の拒否理由は platform と入力に依存するため、当該 attempt の typed receipt を確認する。diagnostic class に secret / token / internal RemoteOps authority がある場合は `native_execution_domain_required_for_secret_bearing_execution`、command 内の exact `--strict` / `--governed`、または Cargo executable の `run ... -- release ...` route（toolchain / package selector alias を含む）は `native_execution_domain_required_for_governed_execution` で pre-exec blocked にする。

`containerization-guest-contained` で実行できる workload は、今はない。指定した command は、子を起動する前に
`containerization_guest_contained_command_shape_invalid` で拒否する。

### Same-lane gate pass reuse

canonical DevelopmentCycleV1（host native で gate を実行する `dev --changed`）は、gate が pass すると
その記録を checkout 内の `out/reactor/gate-pass-ledger-v1/` に残す。後の cycle が同じ key の
gate を計画したとき、gate を起動せず、記録と元の receipt を照合して `reused` とする。
汎用 `autogenesis gate-plan`、isolated candidate execution（Task の cycle）は対象外で、
従来どおり全 gate を実行する。

- key: source generation（cycle が gate の実行に結び付けた tree 全体の同一性）、gate id・command・
  完了契約・expected artifact・execution contract、execution class、toolchain の同一性
  （checkout の root で解決した `rustc -vV` と `cargo -V` の digest）、broker の semantic environment
  digest（環境変数の許可リスト、external compile input を含む）、gate の deadline、execution policy、
  checkout の正規 path、gate ごとに監査した host 入力の digest。どれかが違えば別の key で、gate を
  実行する。
- 照合: 記録、元の receipt、typed artifact が在って digest が一致し、receipt が同じ source generation の
  `verdict=pass`、`blocked=false`、exit 0 で、記録から 24 時間以内であること。照合できなければ gate を
  普通に実行する。再利用の失敗は実行に落ちるだけで pass にはならない。
- 記録するのは完全に観測した pass だけである。fail、timeout、blocked、deferred、not_run は記録も
  再利用もしない。
- 失効: 再利用できる状態は `entries/<key>.json` だけである。同じ key の gate を起動する前
  （`--no-gate-reuse`、記録なし、照合できない記録、復元の失敗、context や host 入力を観測できないときの
  すべて）に、その実行が否定しうる記録を `revoked/` へ rename し、`entries/` と `revoked/` の fsync を
  完了してから gate を起動する。この同期は、今 rename した記録が無いとき（記録が既に無い、候補が 0 件）も
  毎回行う。前の cycle の rename が同期されないまま残っているかもしれないからである。同期できなければ
  gate を起動しない。key が分かればその key の記録だけ、分からなければ同じ gate command の記録をすべて
  失効させる。新しい記録は完全な pass の後にだけ書くので、fail、timeout、blocked、実行中の process の
  死のどれの後でも古い pass は戻らない。`revoked/` の記録と元の receipt は診断用に残るが、照合には
  使わない。失効を書けなければ gate を起動せず、gate plan を `GATE_REUSE_REVOCATION_FAILED` で止める
  （古い記録は残るが、それを否定する実行は起きていない）。
- 対象: tree の外の入力を 1 つずつ監査して key に入れた gate だけで、source の明示の一覧
  （`autogenesis_core::gate_pass_reuse::AUDITED_REUSE_ALLOWLIST`）が決める。後の変更で、監査と一緒に
  1 件ずつ足す。現在は `cargo test --package kagiroi_task_runtime --lib --tests` の 1 件で、key に
  host 入力の集合 `task_runtime.v3` を入れる。試験と、試験が呼ぶ production code と同じ規則で tool を
  解決し、実際に使う実体と、受入条件に効く属性（存在、種別、所有者、mode、実行可能性、内容）を観測する
  （下の表）。gate が実際に使う compiler は gate と同じ規則（gate の子の環境と broker の Cargo discovery）
  で解決し、既存の prebuilt producer の入力契約（`kagiroi_broker::prebuilt::inputs::observe`）で観測する。
  再利用は閉じた既知の環境でだけ行う（allowlist）。gate の子の環境変数の名前と、Cargo が読む設定 file の
  key は、下の「再利用を許す環境と Cargo 設定」の表にあるものだけを許す。表に無い名前や key が 1 つでも
  あれば、値を解釈せずに再利用しない（RUSTFLAGS、`CARGO_ENCODED_RUSTFLAGS`、`CARGO_BUILD_*`、
  `CARGO_TARGET_*`、`RUSTC*`、`SDKROOT`、`DEVELOPER_DIR`、`CC` 類、`DYLD_*`、`LD_*`、`PKG_CONFIG*`、
  `CFLAGS` 類、`build.rustflags`、`target.<host>`、`[env]`、`include` などは「無いこと」が条件）。gate が
  解決した SDK・developer directory・linker の toolchain は、library を一覧化する対象と同じ path でなければ
  再利用しない。不在は観測値として key に入る。観測できなければ（検査の失敗）再利用せず gate を実行する。
- 観測の時点: 対象 gate の照合の直前に入力を観測し（I0）、その key で照合・失効・記録をする。cycle の
  開始時には観測しない。新しい pass は、記録の直前にもう一度観測した入力（I1）が観測でき I0 と同じとき
  だけ記録する（変われば `GATE_REUSE_INPUTS_CHANGED_DURING_RUN`、観測できなければ
  `GATE_REUSE_INPUTS_UNOBSERVED_AFTER_RUN`）。対象 gate が計画に無い cycle は観測しない。契約の整理は
- それ以外の gate はすべて「未監査のため対象外」（`GATE_REUSE_EXCLUDED_NOT_AUDITED`）で、常に実行する。
  既知の外部依存は `known_external_input` に残す: `boundary-policy`（tree の外の Cargo metadata capture）、
  `doc-index`（tree を書く）、
  `doc-lint`（Git index）、
  `runtime-env-no-rebuild`（build cache の状態）、script や子 process で host の状態を見る host gate、
  preflight / dev-loop（live と target）、broker `--check-instructions`（broker binary）。
  xtask の試験は、実 checkout の `out/broker/bin/kagiroi-broker`、host の cargo、Git を使う試験を含むため、
  監査を終えるまで対象外とする。
- 再利用した gate は、元の run の receipt を今の cycle の `gate-executions/<gate>.original-receipt.json`
  に同じ bytes で置き（今の cycle が書く `<gate>.json` とは別の名前）、元の receipt が束ねる typed artifact
  を expected path に同じ bytes で戻す。どちらも元の run の producer run id と nonce のままで、今回実行した
  receipt に見せかけない。measurement には `execution_receipt_origin=original_run_receipt` と、
  `gate_pass_reuse` に元の cycle id、元の producer run id、receipt の digest、元の所要時間を残す。
  `development-cycle.json` の `gate_reuse` と `gate-plan/gate-pass-reuse.json` に gate ごとの
  executed / reused、本数、省いた時間を出す。reused の gate は first feedback の計測に入れない。
- verdict と acceptance の扱いは変えない。cycle は従来どおり diagnostic のままであり、reused を含む
  cycle は goal の local acceptance snapshot の gate 検査（`process_executed=true` を要求する）を
  通らない。lane をまたぐ再利用と、tree が違う PR 間の再利用は行わない。
- 全 gate を流し直すときは、明示の argv `--no-gate-reuse` を付ける（環境変数では切り替えない）。
  この場合も各 gate の起動前に旧 pass を失効させ、pass は記録する。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle-full-rerun --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed --base <BASE> --no-gate-reuse
```

#### 監査した host 入力（`task_runtime.v3`）

`cargo test --package kagiroi_task_runtime --lib --tests` の試験が依存する host の入力と扱い。観測器は
`xtask/src/cmd/autogenesis/gate_pass_host_inputs.rs`。64 MiB を超える file（Xcode の clang）は、内容の
digest の代わりに inode・size・mtime・ctime・birth time を使う。device 番号は再起動で変わりうるので
使わない。allowlist は 1 gate のまま広げない。

| 入力 | 実行側の規則 | 扱い |
| --- | --- | --- |
| macOS の build（`/usr/bin`・`/bin`・`/usr/sbin` の sealed tool: git と python3 の shim、sandbox-exec、sh、kill、sleep、mkfifo、chflags、true、false、env、xcrun、xcode-select） | 試験が絶対 path で起動する | 観測済み（`sw_vers -buildVersion`）。個々の binary は Signed System Volume により build に束縛される |
| `xcode-select -p`、git・python3・cc の version | shim が developer directory を解決する | 観測済み。developer directory は `trusted_path` と同じ clean environment で解決するよう改めた |
| Apple toolchain（SDK、clang、ar）の正規 path・種別・所有者・mode、`SDKSettings.json`、clang の version | `cargo_domain::apple_toolchain`（OS 所有、developer directory の中） | 今回追加 |
| git と python3 の shim の解決先 | `xcrun --find` | 今回追加 |
| `~/.rustup/toolchains/*-aarch64-apple-darwin` の正規 path、directory の種別・所有者・mode、`bin/cargo` と `bin/rustc` の種別・所有者・mode・内容、受入の判定 | `cargo_domain::rust_toolchain_for`、`installed_channels` | 今回追加（stable の `rustc -vV` は従来どおり観測する） |
| `~/.cargo/bin/cargo`（Rustup proxy）の link と解決先 | agent pipeline 試験の `is_file` | 内容の digest から、link と解決先の観測に改めた |
| CLT と Xcode の python3（launcher、framework の executable と library、OS 所有の判定、選ばれる方）と framework root（`Versions/3.9`）の全 entry の一覧 | `domain::interpreter`、`cargo_domain::supervisor_interpreter`、host_repair の CLT 直指定、verifier が import する標準 library | 観測する（`/usr/bin/python3 -V` も従来どおり観測する）。一覧の root の外へ出るリンクは再利用不適格 |
| sidecar 試験の node（pins の path を先頭に、最初に在るもの）と pins の libnode、node が load する全 library | `claude_tests::the_sidecar_tools_stay_in_the_copy_and_the_scope` | 観測する。library は `otool -L` / `-l` で推移的にたどり、/usr/lib と /System 以外を内容で観測する。@loader_path・@executable_path・@rpath は dyld と同じ規則で解決する（@rpath は候補がちょうど 1 つのとき）。解決できない名前は再利用不適格 |
| repository の外での git の実効設定（digest だけ） | 環境を継ぐ試験の git 呼び出し | 今回追加 |
| 試験が継ぐ PATH と、その上で bare の `git`・`cc`・`cargo`・`rustc` が解決する実体（`path_program`: exec と同じ探索で、選んだ file を実効 uid の `faccessat(X_OK, AT_EACCESS)` で確かめる） | `lane_sweep_tests` の `Command::new("git")`、rustc が起動する `cc`、Cargo が起動する cargo と rustc | 観測する。選択より前に、実行権限が無い・regular でない・リンク先が確認できない・調べられない候補があるか、空や相対の entry、PATH の未設定があれば再利用不適格。`cc` は prebuilt 契約が選んだ linker と、`cargo`・`rustc` は `~/.cargo/bin` の Rustup proxy と一致しなければ再利用不適格。観測する PATH は gate の子の環境の値で、compiler の観測と同じ環境から取る。Rustup proxy は `<cargo home>/bin` が PATH に無いときだけ先頭に足すので、その entry が PATH に byte 単位で無ければ再利用不適格（観測した PATH と試験が継ぐ PATH を一致させる） |
| `/usr/sbin/lsof`、`/bin/cp` | storage の試験（lsof が無ければ型付きの skip）、`cargo_domain_tests` | macOS の build で観測済み（sealed） |
| `KAGIROI_FAULT_*` の環境変数 | fault matrix の試験だけが読む | 対象外（`fault-matrix` feature でだけ compile され、この gate は有効にしない） |
| `CARGO` | `deps_tests` | gate の cargo。下の gate の compiler で観測済み |
| gate の compiler（cargo、rustc、pin の toolchain の sysroot の `lib/` と `lib/rustlib/<host>/lib` の内容、`SDKSettings.json`、cc、ld） | gate の子の環境（`native_cargo_gate_child_env`）と broker の `CargoTool::discover`。prebuilt の入力契約を呼ぶ | 入力契約に加えた |
| gate の子の環境変数（全部の名前） | 子に継承される（`native_cargo_gate_child_env`） | 下の表の名前だけを許し、keyed は値で観測する。それ以外の名前が在れば再利用不適格 |
| `CPATH`・`LIBRARY_PATH` が名指す directory | clang の探索 path（LIBRARY_PATH は linker の `-L` にもなる） | 値に加えて、各 directory の一覧を観測する（この host では不在）。directory 自体か中にリンクが 1 つでもあれば、リンク先の内外を問わず再利用不適格 |
| `DYLD_FALLBACK_LIBRARY_PATH` の各 entry | dyld の fallback の探索 | checkout の中・観測済みの sysroot の中・`/usr/lib`・不在のどれかでなければ再利用不適格 |
| Cargo 設定 file（cwd から `/` までの祖先の `.cargo/config{,.toml}`、CARGO_HOME の `config{,.toml}`） | Cargo の設定探索 | TOML として解釈し、下の表の key だけを許す。内容は digest で観測する。表に無い key、解釈できない file、symlink や FIFO の file は再利用不適格 |
| gate が解決した SDK・developer directory・linker の bin と、一覧を取る SDK・toolchain | prebuilt 契約（gate の環境）と Cargo domain（clean environment） | 同じ path であることを照合し、違えば再利用不適格 |
| stable toolchain の sysroot（`lib/` と `lib/rustlib/<host>/lib` の内容） | 試験が `rust_toolchain_for("stable")` で fixture を compile する | 今回追加。prebuilt と同じ規則と関数（`sysroot_digest`）（R2-3） |
| SDK と Xcode toolchain の `usr/lib` の全 entry | `cargo_domain::apple_toolchain`、linker | 一覧（種別・所有者・mode・inode・size・mtime・ctime・birth）で観測（R2-3）。リンクは文字列で記録し、root の中に閉じるリンクだけを許す。root の外へ出るリンクがあれば再利用不適格 |
| OpenSSL の設定（`/private/etc/ssl/openssl.cnf`） | `CargoSandbox` の profile が読取りを許す | 今回追加 |
| HOME の正規 path、USER・LOGNAME・TMPDIR・LANG・LC_ALL | 試験が読む | 観測済み（HOME の正規 path は今回追加） |
| 環境変数の許可リスト | broker | semantic environment digest で観測済み |
| 一時 directory と空き容量 | 各試験が自分の directory を作り、どの filesystem でも足りる storage budget で動く | 対象外 |
| 時刻、pid、負荷、memory | pass は 1 回の標本で、flaky な試験は試験の欠陥として扱い key の入力にしない | 対象外 |
| account の codex / claude の install、`~/.codex`、認証情報 | 試験は一時 HOME に stand-in を置く | 対象外 |
| network | 試験は offline で、依存は vendor 済み | 対象外 |
| SDK と Xcode toolchain の library の bytes | 一覧の metadata で変更を検知する | 内容は対象外（inode・size・3 つの時刻を保ったまま中身だけ変わる媒体の劣化は検出しない。root 所有の Xcode bundle の中） |

#### 再利用を許す環境と Cargo 設定（allowlist）

表の正本は `xtask/src/cmd/autogenesis/gate_pass_host_inputs.rs` の `ENV_KEYED`、`ENV_HARMLESS`、`ENV_HARMLESS_PREFIXES`、
`CONFIG_ALLOWED`（各行に根拠がある）。正規の cycle の子の環境は実機で採取した（Claude の session から
hostslot adapter と broker を経て起動したもの）。

| 区分 | 名前 / key | 根拠の要点 |
| --- | --- | --- |
| 値を key に入れる環境変数 | PATH、HOME、USER、LOGNAME、SHELL、TMPDIR、LANG、LC_ALL、LC_CTYPE、TERM、CARGO、CARGO_HOME、CARGO_INCREMENTAL、CARGO_PROFILE_{TEST,DEV}_{DEBUG,SPLIT_DEBUGINFO}、DYLD_FALLBACK_LIBRARY_PATH、RUST_RECURSION_COUNT、RUSTUP_TOOLCHAIN_SOURCE、CARGO_BIN_DIR_KAGIROI_BROKER、CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker、CPATH、LIBRARY_PATH、GIT_EDITOR、PYTHONDONTWRITEBYTECODE、NODE_USE_SYSTEM_CA、MallocNanoZone、SSH_AUTH_SOCK、COREPACK_ENABLE_AUTO_PIN | 試験や試験が起動する tool が読むもの。同じ値なら同じ効果。Cargo と Rustup が設定するもの（DYLD_FALLBACK_LIBRARY_PATH、CARGO_BIN_*、RUSTUP_TOOLCHAIN_SOURCE）と、`/usr/bin/python3` の xcrun shim が設定するもの（CPATH、LIBRARY_PATH。各 directory も一覧化する）を含む |
| 値に関係なく無害な環境変数 | gate loop の evidence binding（KAGIROI_SOURCE_GENERATION、KAGIROI_EVIDENCE_NONCE）、broker の flight の識別子 10 個（KAGIROI_BUILD_BROKER_ACTION_ID など。名前を 1 つずつ列挙）、shell と macOS の記帳（PWD、OLDPWD、SHLVL、_、COMMAND_MODE、SECURITYSESSIONID、LaunchInstanceID、OSLogRateLimit、XPC_*、__CF*、NoDefaultCurrentDirectoryInExePath、MANPATH）、起動した agent の設定（CLAUDECODE、CLAUDE_PID など。prefix は CLAUDE_CODE_、CLAUDE_AGENT_SDK_） | gate の試験も、試験が起動する tool も読まない（Claude を起動する試験は stand-in を使う）。key に入れない |
| 許す Cargo 設定の key | `unstable.bindeps`、`build.target-dir`、`alias.*`、`target.x86_64-unknown-none.rustflags`、`target.aarch64-unknown-linux-musl.linker`、`target.aarch64-unknown-linux-musl.rustflags` | この checkout の `.cargo/config.toml` に今ある key。target の 2 つは host でなく、gate は host だけを build する（build.target も --target も無い）。alias は built-in の `cargo test` を置き換えられない。値は file の内容 digest で束ねる |
| 無いことが条件（例） | RUSTFLAGS 類、CARGO_BUILD_*、CARGO_TARGET_*、RUSTC*、RUSTDOC*、SDKROOT、DEVELOPER_DIR、MACOSX_DEPLOYMENT_TARGET、CC／CXX／AR／LD と各 flags、DYLD_*（上の 1 つを除く）、LD_*、PKG_CONFIG*、C_INCLUDE_PATH、`build.rustflags`、`build.rustc*`、`build.target`、`target.<host>`、`target.<cfg>`、`[env]`、`include`、`[profile]`、`[source]`、`[registries]`、`[patch]`、`[host]`、`[net]` | 表に無いので、在れば再利用しない（値は解釈しない） |

cargo test の gate は、gate が自分で起動した子の stdout を行単位で読み、`test <name> ... <outcome>`
の試験名と結果（ok / FAILED / ignored）を gate artifact の隣の `<artifact>.tests.json` に残す
（上限 20,000 件、1 件 512 bytes、名前の合計 4 MiB。超えた分は数だけ数え `truncated=true`）。
これは「どの試験が走ったか」を後から確かめるための付帯記録で、`verdict_authority=false` である。
gate の判定は従来どおり exit status と構造化された summary で行い、読めない行があっても変えない。

### Execution classes

current wrapper contract:

- `current_wrapper: build_flight_broker_v1`
- `direct_singleflight: retired_no_direct_entry`
- `historical_related_tests: lineage_only_not_current_command`

`docs/goal.md` の `related_tests` と本文の command 例は、当時の evidence lineage を
現在の標準入口の broker 形式で記したものであり、そのまま実行する current command
list ではない。current command はこの runbook から選ぶ。
singleflight wrapper（旧 bash broker の直接入口）は標準入口の切替で削除済みであり、
repository guard は `out/broker/bin/kagiroi-broker` が process 内で取得する。直接
singleflight の command 行は診断・試験を含めて current instruction に置かない。

現行の実行手順として cargo / xtask / QEMU / rustfmt を起動する場合は、authority-free local diagnostic なら `out/broker/bin/kagiroi-broker --scope fmt --execution-class authority-free-local-diagnostic -- cargo fmt --check`、governed descendant execution なら `out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy` のように concrete class を明示する。`descendant-contained` は replacement execution domain が実装されるまで pre-exec blocked であり、`qemu-guest-contained` は guest workload以外のcontainmentやgoverned acceptanceへ再解釈しない。singleflight直呼びはbroker自体の診断・テストに限る。過去ログ、devlog、archive、引用、または互換診断の raw command はそのまま実行しない。迷った場合は pure query `out/broker/bin/kagiroi-broker --check-instructions` を先に実行し、`blocked=true` / `blocking_reason="raw_gate_instruction"` が出たら当該手順を wrapper 化するまで停止する。

### Fixed Mac graphics guest workload

`dawn-virgl-shared` は、アプリの共有ページを Mac の GPU がコピーなしで読む経路を確かめる試験です。
手順と確かめる内容は [Dawn の固定 GPU 起動](qemu-virgl-metal-cli.md#2-dawn-の固定-gpu-起動)にあります。起動の条件は次のとおりです。

- 環境は macOS arm64 と HVF、4 vCPU、メモリ 2 GiB、画面 1280×720 に固定する。ネットワークも認証情報も渡さない。
- QEMU は v19 の1つだけを使い、本体と4つのライブラリを SHA-256 で照合する。QEMU の引数を外から足すことはできない。
- ゲストは180秒、全体は900秒で終える。
- seal では、build の結果と Kernel、ローダー、rootfs、開発用コマンドの実行ファイルを1つの manifest に結び付ける。
  capture の前にもう一度照合し、違いがあれば QEMU を起動しない。
- QEMU を止めた状態で起動し、メモリに読み込まれた Kernel を封をした ELF と照合してから動かす。
- 入力の途中で結果が分からなくなっても、同じ入力を送り直さない。
- 記録はディスクに書き終えてから ACK を返す。最後に子プロセス、読み取り、共有メモリを片付ける。
- 失敗した実行の記録は残す。別の版の QEMU、TCG、以前の結果へは切り替えない。
- `acceptance_eligible`、`release_proof`、`direct_merge` はいつも false にする。

## Fixed Shell Keyboard Capture

The standard build's keyboard path (an IOMMU-bound PCI virtio keyboard driven
by DisplayOS, delivered by the normal decoder and ring) has one fixed
operation of the existing token-free initial-export diagnostic:
`--initial-export-keyboard-probe`. It uses only
`authority-free-local-diagnostic`, the paused exact-load verifier, the shared
retained-RAM artifact-stream reader with host ACK, `-nic none` and owned
cleanup. It adds no broker grammar, execution class, Kernel input path, cargo
feature or caller-supplied key/QMP. Contract, program table and open items:
[input path unification plan](../../plans/input-path-unification-v1-20261110.md).

The guest is the standard embedded Display/virtual-timer profile with no input
feature: `ORCHESTRATOROS_FEATURES=embed-display-kex` and an empty or absent
`DIAGNOSTICSOS_FEATURES`.

For a changed-impact development cycle that runs this probe in-process, use the
controller profile for the local producer and its clean-checkout owner. Cargo integration tests publish their executable under `out/cargo/debug`, while the cycle runs from `out/cargo/controller`. The optional `--base` takes the
full lowercase id of a commit available in this checkout. Omit the option to use
the usual changed-impact default. Give `--artifact-dir` a fresh cycle directory.

```bash
out/broker/bin/kagiroi-broker --scope dev-xtask-producer --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo build --package xtask --bin xtask --profile controller
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 7200 -- out/cargo/controller/xtask dev --changed --base <BASE_COMMIT> --ensure-target --artifact-dir <CYCLE_DIR>
```

The broker binds the producer terminal, current binary and clean HEAD generation
to the cycle, rechecks the binding before exec, and gives this process the
existing source descriptor and cycle writer. A dirty or changed checkout, a
foreign placement and a stale producer require a new admissible attempt. Use
the host slot adapter for these same broker arguments when the shared host
requires it. The broker terminal remains host diagnostic evidence.

The capture runs from the prebuilt `xtask` of the same source (a `cargo run`
child carries `DYLD_*`) into a fresh absolute evidence root. The guest budget
is fixed at 180 seconds. `llvm-objcopy` is taken from `PATH` (the pinned
toolchain's `lib/rustlib/aarch64-apple-darwin/bin`), as is the QEMU binary.

```bash
env KAGIROI_QEMU_ACCEL=hvf ORCHESTRATOROS_FEATURES=embed-display-kex KAGIROI_KERNEL_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_AARCH64_RUN_ORCHESTRATOR=1 KAGIROI_AARCH64_RUN_DISPLAYOS=1 KAGIROI_AARCH64_USE_VIRTUAL_TIMER=1 KAGIROI_FAST_BUILD=1 out/broker/bin/kagiroi-broker --scope keyboard-build-all --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- cargo run --package xtask -- --arch aarch64 build-all
env KAGIROI_QEMU_ACCEL=hvf ORCHESTRATOROS_FEATURES=embed-display-kex KAGIROI_KERNEL_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_AARCH64_RUN_ORCHESTRATOR=1 KAGIROI_AARCH64_RUN_DISPLAYOS=1 KAGIROI_AARCH64_USE_VIRTUAL_TIMER=1 KAGIROI_FAST_BUILD=1 out/broker/bin/kagiroi-broker --scope keyboard-capture --execution-class authority-free-local-diagnostic --timeout-secs 600 -- out/cargo/debug/xtask --arch aarch64 run --no-build --headless --timeout 180 --initial-export-capture-dir <FRESH_ABS_EVIDENCE_ROOT> --initial-export-keyboard-probe
```

The probe adds exactly the standard PCI input set (`virtio-iommu-pci` 02.0,
`virtio-keyboard-pci` 03.0, `virtio-mouse-pci` 04.0 and the two IOMMU fw_cfg
entries) and no other input. A caller's `--pci-iommu-input` stays refused in
exact-load profiles. The run loop that owns the exact-load QMP connection sends
the source-fixed key batches with no device/head argument, serial bridge or
sanitizer; serial input is refused. A plain key is one `input-send-event`; a
chord (Shift, Ctrl-U, Ctrl-R) is one batch that holds its modifier around its
keys. Program v3 has 19 steps: four editing lines (text, Ctrl-U, Shift press
and release, Backspace and Left), two Ctrl-R reverse history searches (start,
query and preview, Enter selection that must not execute, the selected line
edited and executed as the next dispatch, Escape restoring the draft line and
its cursor, a key typed at the restored cursor), a pointer drag on the edit
line and `poweroff`. The drag uses the standard set's relative
`virtio-mouse-pci`: the pointer is sent past the top-left corner, the shell
reports the edit row's pixel geometry in `ShellPointerObserved`
(`0x000b0025`), and the window derives each later move from that geometry
(centre of line cell 5, press, drag to cell 9, release); the program fixes the
cells, never the pixels. The selection `drag` must be copied and a key typed
afterwards must land at the cursor the pointer left. The verifier
releases the first step after a durable, ACKed and guest-consumed chunk carries
`ShellReady` and the post-interactive `InputDeviceReady(pointer, 2)`, and each
later step only after the previous step's completing event (`ShellCommandParsed`,
the shell's own `ShellLineEditorObserved`, `0x000b0024`, or
`ShellPointerObserved`) is durable, ACKed and consumed. Each completing record requests its own snapshot freeze: while
the Display export defers completion, the publish tick freezes only on request,
so a record that waited for an unrelated freeze could stay unpublished (the
`kbd-04` stall). A request that meets a tick with every frozen slot occupied
stays latched until the first tick that can freeze. The last step types `poweroff`: the driver stops both devices
without an observer session and reports what it observed in one
`AppEffectObserved` (DisplayOS `BoundInputRetirementReportV1`). Replay,
out-of-order requests, timeout or a QMP reply other than exactly
`{"return":{}}` poison the port as an unknown effect.

Artifacts: `initial-export-expected-context.json`, `initial-export-capture.json`
(`capture_mode=fixed_shell_keyboard_input`, the verdict under `capture`, the
key-port receipt under `fixed_key_input`) and
`klog2/initial-export/<export>/shell_keyboard_input-window-diagnostic.json`
(`kagiroi.displayos.shell_keyboard_input_live.v3`). The driver's input-path
observations (`AppEffectObserved` "IN" 3 device disabled, 4 used-ring work
pending without progress for one second, 5 that episode ended) are listed
under `milestones.input_path_observations` as diagnostics.

- Completeness: all nineteen program steps, each closed by exactly its
  expected event from DisplayOS on the Display export: a `ShellCommandParsed`
  (line hash, length, token count, consecutive dispatch number) or a
  `ShellLineEditorObserved` (consecutive editor sequence; activation line and
  cursor; query prefix and the independently computed newest-matching preview;
  selection with unchanged submit/dispatch counters; cancellation restoring the
  activation line, length and cursor) or a `ShellPointerObserved` (consecutive
  pointer sequence; geometry reported at (0, 0) and unchanged afterwards; the
  aimed cell centre on the edit row; press, drag and release with the expected
  line, cursor, selection and copied text), with complete ACK/cursor progress and
  cleanup. The `poweroff` step additionally needs the driver's
  stop report with effect `0x494e0001`, status `0x3ff` (both devices reset,
  queues stopped and bus mastering off; interrupt lines returned; both DMA
  registrations removed; the parent's completion observed), parent pid 1 and
  one or two interrupt lines.
- Invalidation: a line that kept or lost a key, a dispatch without a released
  step or during a search, a dispatch-number gap, a hidden dispatch or submit
  behind a line-editor observation, the selected line executed, a wrong
  preview, a query before its keys were released, Escape not restoring the
  line or cursor, an editor or pointer sequence gap or unknown
  transition/mode/flag, a pointer event outside a pointer step, a missing or
  changed geometry, a press, drag or release state that does not match, a
  release that copied nothing or other text, a
  synthetic-input or redacted observation, a device the driver disabled before
  `poweroff`, a stop report that is blocked, incomplete, repeated or earlier
  than `poweroff`, another producer, loss, wrong ACK progress, or an unknown
  key-port effect.
- Excluded: serial.log text, screenshots, QMP replies as guest proof, the
  non-capture `run --pci-iommu-input` entry (its QMP keys cross the host's
  keyboard serial bridge and the Kernel serial path), other command effects,
  a host-side observation of the stop (the report is the guest driver's own),
  pointer input outside the edit row, and the input-path
  observations as anything but diagnostics.

All artifacts keep `acceptance_eligible=false`, `release_proof=false` and
`direct_merge=false`.

## Local Bulk Input Storage

`dawn-virgl-shared build`、QEMU の実行ファイルの固定、境界検査の入力作りは、大きなファイルを
`out/cache/fixed-vm-bulk-v1/<sha256>` を通して置く。ここにあるのは中身だけで、作り手の証明にはならない。
使うたびに中身、所有者、権限、同一性を確かめ直す。

- macOS では APFS の clone で作るので、同じ中身は容量をほとんど増やさない。置いた先のファイルは、
  元とは別の inode で、リンク数は 1 になる。clone に対応しない保存先では、同じ検査をしながら複写する。
- 消してよい cache である。[Storage Lifecycle](#storage-lifecycle) の `workspace_output_drop` が、使い終わった
  レーンの分を片付ける。
- 容量を報告するときは、ファイルの長さ、割り当てられた block の合計（clone の共有分を二重に数える）、
  空き容量の変化を区別する。

## Storage Lifecycle

### レーンの作成と片付け

通常の `create` は一つの保存先に12本までとする。4人分の作業、検査、統合をそれぞれ確保できる本数を選んだ。
親ディレクトリのロック中に作成中の枠、管理記録または作成失敗の記録がある直下のレーン、
`.released` に移したレーンを数える。解放や期限切れで枠は戻らない。上限に達すると
`workspace_lane_limit` で複製前に止まる。既存レーンの利用、解放、回収は引き続き可能。

物理容量の確認と Cargo 出力の回収については、後述の自動回収の設定と併せて確認する。

### 回収計画と実行

`out/review`、`out/run`、`out/cargo` と parallel lane は、作る経路はあっても消す契機を
持たなかった。[storage lifecycle](../../../scripts/kagiroi_storage_lifecycle.py) は
保持判定を参照元から機械的に導き、上限値を変えずに回収 plan を作る。
`plan` は read-only で、`apply` は plan の SHA-256 と明示した `--kind` に束縛される。
plan は 24 時間で失効し、apply は各 effect の直前に identity・参照・lease を再検査する。
policy（hot 期間、hot session 数、Cargo stale 期間、旧 lane の idle 期間）は必須 argv とする。
lane の再生成可能な出力を落とすまでの休止時間は、任意の `--cache-idle-hours`（既定 24）で指定する。
`plan --kind cargo_stale_variant --kind workspace_cargo_drop --kind workspace_output_drop` は
再生成可能な cache だけを調べる。証跡の参照走査・圧縮候補の棚卸しを行わず、同じ plan digest / apply 検証を使う。

```bash
out/broker/bin/kagiroi-broker --scope storage-lifecycle-plan --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- /Library/Developer/CommandLineTools/usr/bin/python3 -I -S scripts/kagiroi_storage_lifecycle.py plan --source <checkout> --hot-days 3 --hot-sessions 3 --cargo-stale-days 7 --workspace-idle-days 3 --exclude <in-use path> --artifact-dir out/review/<fresh>/plan
out/broker/bin/kagiroi-broker --scope storage-lifecycle-apply --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- /Library/Developer/CommandLineTools/usr/bin/python3 -I -S scripts/kagiroi_storage_lifecycle.py apply --source <checkout> --plan <plan.json> --plan-sha256 <hex> --kind review_bulk_compress --max-actions 40 --artifact-dir out/review/<fresh>/apply01
```

| kind | 対象と条件 | effect |
| --- | --- | --- |
| `review_bulk_compress` | 参照される review session の 64MiB 以上の単独 link file。HEAD の tracked file・source checkout の `docs/`・commit message が file path を直接参照するものは raw のまま保持 | lossless |
| `run_bulk_compress` | `out/run/<family>-<sha256>` の hot でない family member。`build-broker`、`bounded-storage-v1`、hello-hotload/surface-capture は保持 | lossless |
| `cargo_stale_variant` | 同じ unit 名に新しい variant があり、cutoff より古い `.fingerprint` / `deps` / `build` / `incremental`。別の broker flight が active な checkout は除外（plan / apply / budget-unmet maintenance を走らせている自 flight は数えない） | 再生成可能 cache |
| `workspace_cargo_drop` | release 済みの lane、lease が切れて休止時間（既定 24 時間、policy の `cache_idle_hours`）を過ぎた lane、lease が有効でも HEAD が source の ref に含まれて同じ休止時間を過ぎた lane。休止は commit・branch 切り替え・flight のいずれも無い時間で、`git status` が書き換える index は数えない。出力を意図して温存するレーン（検査専用レーンなど）は `.git/kagiroi/storage-lifecycle/keep-outputs` を置くと、lease が有効な間は対象にならない（`merge` / `merge-check` の `--verifier-checkout` は自動で置く）。owner 変更・未統合 commit・review 証跡が残っていてもよく、source・`.git`・lease は残す | 再生成可能 cache |
| `workspace_output_drop` | `workspace_cargo_drop` と同じ条件の lane の `out/cargo-recovery-orchestrator`、`out/images`、`out/swiftpm`、`out/wasm`、`out/cache/fixed-vm-bulk-v1`、`out/uefi*.img`、`target/uefi*.img`。source、`.git`、証跡、compat rootfs input は残す | 再生成可能 cache |
| `workspace_bulk_compress` | 同じ条件の lane の `out/review`・`out/run`・`dist/compat` にある 64MiB 以上の単独 link file。source の cold store へ圧縮し、全 lane の同一 bytes は一つの object を共有する | lossless |
| `workspace_retire` | release / 期限切れ / idle 旧 lane で、tracked/untracked/ignored（`out/`、`dist/`、`__pycache__` 除く）の変更がなく、全 branch / stash tip が source の ref に含まれ、review 証跡・空でない `out/cold`（他 checkout の stub の復元先になり得る。読めない場合も保持）・broker active・process cwd がないもの。plan と apply 直前の両方で判定する | 不可逆削除 |
| `review_session_retire` | HEAD・docs・commit message・他 session の artifact のどれからも参照されない cold session | 不可逆削除 |
| `evidence_bulk_expire` | `out/review/<session>` と `out/run/<family>-<sha256>` のうち、保持日数の間どの file も書かれていない単位の、1MiB 以上の単独 link file。HEAD の tracked file・`docs/` が file path を直接参照するもの、`.cold.json` stub、`build-broker`・`bounded-storage-v1` など hash 名でない run layout、`--exclude` は残す | 不可逆削除 |
| `task_lane_retire` | Task runtime が `--task-lane`・`--task-owner`・`--task-evidence` で指定した 1 つの Task lane だけを調べ、他の kind とは一緒に plan しない。条件は、workspace root の直下にあること、manifest の source がこの checkout であること、lease の owner が `kagiroi-task:<id>` で active でないこと、broker active と process cwd がないこと、空でない（または読めない）`out/cold` がないこと（他 checkout の stub の唯一の復元先になり得る）、gate-reuse の retention index・lock（`.git/kagiroi/gate-reuse-pins.v1.json` / `.lock`）がないこと。Task が保存した cycle 記録・timing report・gate verdict（lane の外にある通常の JSON file）を digest 付きで記録し、それらが lane 内を指す path（lane の絶対 path、または `out/` / `target/` で始まる相対 path）ごとに、今ある中身（file の SHA-256、directory は走査せず `(dev, ino, mtime_ns)` と `size_measurement: unmeasured`、不在）を plan に残す。plan は予算の一定割合（entry・時間・記録の bytes）の範囲で lane を列挙し、上限に達したら部分 inventory（`complete=false`、件数は下限表示）として記録する。apply はその回の plan が列挙した対象だけを消す。plan の後に中身が変わった directory（mtime が動いたもの。apply 自身の guard が作った名前だけの変化は除く）の直下の file は消さず、`deferred_directories` として次の plan に回す。lane の識別情報（`.git`、`.git/kagiroi`、manifest、lease、guard の scheduler lock）は通常の回では消さず、それ以外がすべて消えた回で各 entry の identity を `tail_intent` として journal に fsync してから葉から順に消し、`tail_done` を書く。tail が途中で止まった lane は、その journal（`--task-tail-journal`・`--task-tail-journal-sha256`）から、残りが記録した骨組みの部分集合である場合だけ継続する。apply の直前に、lease の generation、証跡の digest、参照先の中身がどれも plan と同じであることを確かめる。cold store の `release` は lane を消し切ったときだけ記録する。自動 maintenance では実行しない | 不可逆削除 |

Task lane の退役は Task runtime の保守 pass が 1 回に 1 attempt ずつ進める。

- 配備の順序: plan と result は helper の契約版 `task_lane_retire_contract: partial_inventory.v2` を持つ（whole-lane の完了は、tail の記録が lane の root を tombstone 経由で削除したと確かめたことを示す場合だけ。v1 以前の契約で記録された retired は採用せず、operator が解ける保持にする）。runtime は契約版の無い plan を apply せず、`task_lane_helper_contract_unsupported` で保持する。そのため、Task の source checkout（lane を作る admitted commit）の helper を先に更新し、その後で server を配備する。source の helper が変われば、保持した lane は次の pass で再試行される。
- attempt を作らない pass: plan 子と apply 子の両方を起動できる枠と時間が無い pass は `deferred_no_allowance` で何も記録せず、前の記録をそのまま残す。plan 子の intent が無い attempt は未着手として破棄する。
- 前進 0 の扱い: 終端の原因（`EACCES`・`EPERM` などの errno、終端の keep 理由、全体 listing で消せる物が無い、縮まない全体 listing）で前進 0 の apply が 3 回続くと保持する。期限、予算、scheduler・broker の busy、`EAGAIN`、取り分で空になった部分 listing、plan の異常終了（read-only なので `plan_unbound_retry`）などは数えない。終端の原因で前進しなかった attempt が続けて 64 回になると `task_lane_retire_attempts_exhausted` で保持する（前進した attempt で数え直し、一時的な原因の attempt は数えない）。一時的な原因で前進しなかった attempt は、同じ原因が続くたびに次の attempt までの間隔を倍にして空け（`next_attempt_after_unix_ms`。attempt の開始から 1 分、最大 6 時間）、同じ原因が 16 回続くと、その原因の観測値（`hold_watch`）があれば `retry: none`、無ければ `retry: operator` で保持する（`transient_exhausted`）。tail の継続の journal が 32 個に達した場合も `retry: operator`（`tail_resumes_exhausted`）とする。各 attempt の記録には、その時の定数（`policy`）と archive chain の状態（`archive_chain`）が書かれ、検証はその値で行う。
- 保持には必ず再評価の鍵がある。`retry: none` は、Task の記録、lane の identity（dev, ino）、retention index・lock の有無、Task の source checkout の helper の digest、記録した観測値（`hold_watch`: errno で止まった entry とその directory、mount の directory、lane root と記録した directory の dev・ino・mode・uid・ctime・mtime）のどれかが変われば、次の pass が新しい attempt を作る。権限を直す（chmod・chown・chflags は ctime を変える）、mount を外す、retention を解除する、helper を更新する、のいずれかがその契機になる。
- `retry: operator` は自動では再試行しない。停止要求・期限・一時的な I/O の失敗・spawn の失敗は、これにならず、退役か鍵付きの保持に至る（網羅試験で固定している）。`retry: operator` になるのは次の場合だけで、それぞれ自動で続けられない理由がある。
  - apply の supervisor の記録（全体が読める物）が、子の process group の終了を示さない（`task_lane_apply_interrupted_unconfirmed`）: supervisor 自身が子の終了を確かめられなかったと記録している。
  - lane が retirement の外で消され（`rm -rf` など）、tail の記録がその消失を示さない（`task_lane_absent_unconfirmed`）: 何が消したかを記録が示さない。解除の後、lane の path が空で、lanes root が記録した directory（dev, ino）と同じなら、退役として記録する（`retired_by: operator_release`）。
  - lane の path に別の directory が置かれた（attempt の途中でも解除の後でも、記録した identity と違う）: 別の directory には触れないので、operator が退かすまで続けられない（解除しても同じ判定に戻る）。
  - runtime が採らない完了（`maintenance_completion_invalidated:<原因>`）: 契約 v1 以前で記録された retired（`contract_superseded`、検証に通らなくなった v1 の attempt を含む）と、whole-lane の retired のうち、退役したはずの directory（記録した dev, ino）が lane の path に在るもの（`lane_present`）。runtime は元の完了を `lane-sweep-<attempt>-invalidated-completion.json` に byte のまま保存し、その digest・intent・lane の identity に束縛した保持（`by: invalidation`、`retry: operator`）へ置き換える。operator は保存された元の完了と lane の中身を確かめてから解除する。解除の後の attempt は lane を新しい plan で数え直し、seed の claim・cwd・broker などの保護を確かめてから退役に進む（lane の path が空なら、解除による `released_absent` で閉じる）。
  - owner・source の不一致、骨組みの不一致、終端の keep 理由で観測値が無いもの、tail の継続の上限、一時的な原因の上限で観測値が無いもの、停滞の上限、chain が検証に通らないもの。operator は Task directory の `lane-sweep*.json`・archive chain（`lane-sweep-archive-chain.jsonl`）・lane の状態・子の process（`apply.supervisor.json` が無い場合は、その attempt の子の process group が残っていないこと）を確かめて保存し、原因を直してから、利用者の判断で `out/broker/bin/kagiroi-broker --scope task-lane-release --execution-class authority-free-local-diagnostic --timeout-secs 120 -- /usr/bin/python3 -I -S scripts/kagiroi_task_lane_release.py release --task-dir <Task directory> --reason <理由>` を実行する。解除できるのは保持された attempt（`retry: operator`・`retry: none`、停滞の上限に達したもの）と、runtime が完了を記録できなかった開いた attempt だけで、理由は 1〜512 文字とする。道具は Task の run lock の下で、`operator_release` の行（`phase: intent`。解除する attempt、その保持の理由、解除の理由、実行した user、`authorization_mode: operator_release`、`effect_class`、`evidence_root`）を chain に追記するだけで、他には何も書かず消さない。次の pass が同じ lock の下で runtime 自身の検証を使って解除を実行する。完了の記録が検証できる attempt はそのまま archive して封じ、検証できない attempt は検証できない理由と、tail・baseline の引き継ぎを書いた結果（`released_unverified`、元の完了の記録は `released-completion.json`）とともに archive して封じる。子の終了を確かめられない attempt の work directory は消さずに残す（`work_retained`）。最後に `phase: done` の行を書く。どの段で止まっても次の pass がやり直す。次の attempt は、解除した attempt の tail と baseline を引き継ぎ、前進 0・停滞・一時的な原因の数を 0 から数える。解除が未実行の間（`release_pending`）と、解除済みの attempt は、道具が拒否する。完了の記録が無い attempt を受け付けたときは、行に `completion_missing` と書く。その attempt を次の pass が退役として完了した場合は、解除は不要として `done` の行に書き（`not_needed: retired`）、退役の記録を残す。理由は表示できる文字だけ（制御文字・bidi の制御・改行・DEL は拒否）で、道具は記録を 8 MiB まで読み、run lock は runtime と同じ identity（通常の file、link 1、所有者、group・other の権限なし）を確かめる。archive chain が記録より短い・無い・検証に通らない場合や、この形式より前の archive が検証に通らない場合（`maintenance_archive_chain_truncated` など）は、chain を退避前の状態のまま保存してから、保持された開いた attempt に対して同じ手順に `--restart-chain` を付けて解除する。道具は、chain が実際に検証に通らない（行の繋がりが切れている、開いた attempt が記録した head がその位置に無い、chain が無い）ことと、attempt が保持されていることを確かめ、確認をすべて済ませてから最後に chain を退避する（検証に通る chain は `chain_verifies` で拒否する）。前の chain は `lane-sweep-archive-chain.<sha256>.jsonl` として残り、新しい chain の最初の行（解除の行）に前の chain の digest と長さが書かれる。途中で止まっても、もう一度実行すれば、退避済みの chain を見つけて同じ解除を書く。runtime は、その行が指す前の chain の file が在り、digest と長さが一致することを毎回確かめ（違えば保持）、新しい chain の後で記録した chain の状態は、ほかと同じく長さと head を確かめる。新しい chain の前の archive は封じられないまま残る。
- 子の終了の確認（推定は使わない。記録を主とし、確かめられなければ閉じる側に倒す）: runtime は子の supervisor を起動した直後に、その pid、開始時刻、process group を `<phase>-spawned.json` に書く（その時点で supervisor が既に終わっていれば、終了として記録する: `ended: true`。後で同じ pid の別の process をそれとは見なさない）。lifecycle の子は、fork の後、exec の前に（supervisor の `preexec_fn` で）自分の pid・process group・uid・開始時刻を work directory の `<phase>.child.json` に書く（書きかけを残さないよう別名に書いて link し、fsync する）。書けなければ exec せず、起動が失敗する。つまり lifecycle は記録が durable になるまで動かない。子が終わったとは、記録した supervisor と lifecycle の子のどちらも無い（その pid の process が無いか、開始時刻が違う）こと、かつ、この user の process で attempt の work directory を引数（argv）に持つものが無いことである。引数の走査は記録の補助で、環境変数は読まない。work directory と各 process の引数の path（絶対 path、または最初の `=` の後の path）は、書いたままの綴りと実体の path（canonicalize。無い部分は在る祖先まで遡る）の両方で比べる。開始時刻が 0 の記録は、その pid の process が在る限り終わったとは見なさない。uid・開始時刻・状態は sysctl（`KERN_PROC_PID`）で、引数は `KERN_PROCARGS2` で読む。走査の前に、自分自身の process（pid・uid・process group・引数）と、生きていると分かっている他の process（親 process と pid 1）が見えること、一覧に自分が載っていることを確かめる（canary）。canary と process の一覧が読めない場合だけ `maintenance_process_table_unavailable` で止まる（記録しない。`EPERM`・`EINVAL`・errno 0・想定外の失敗も同じ）。個々の process の引数、またはその中の path が読めない場合（権限・I/O の失敗）は、その process を子の候補として扱い（鍵は pid と開始時刻）、終わったとは見なさない。path として開けない引数（長すぎる、link の循環など。shell が長い script を 1 つの引数に持つ場合）は、別の綴りが無いものとして扱う。終了した直後の process の `EIO` などは、その process が同じ開始時刻で残っている間だけ読み直し、終わっていれば数えない。process 表は 1 pass に 1 回だけ読み、読んだ process 数と bytes をその pass の予算（entry・hash bytes）に数え、期限を見る。supervisor の記録（全体が読める物）が無いまま子が残っている間は、その attempt を完了せずに待つ（`maintenance_child_running:<pid>@<開始時刻>:<数えた規則>`。規則は記録による `recorded`、引数が work を名指す `named`、引数を読めない `unreadable`）。supervisor の記録が在っても全体が読めない（空、JSON でない、schema・`argv`・`outcome`・`child_reaped` が無い。runner の待ちの満了で supervisor が書きかけで殺された場合）ときは、記録が無いときと同じく process 表で決め、proof の raw としては取らない（その pass の理由は `maintenance_supervisor_record_unreadable:<bytes>_bytes`、記録は `<phase>-interrupted-raw.json` に残し、`supervisor_record_unreadable: true` を付ける）。残っていなければ、子は終わったとして記録し（`terminated_by: process_table`）、artifact directory も無ければ起動していない扱いにする。終了を確かめられなかった attempt（`work_retained`）は、解除の後も、その子の process が残っている間は新しい attempt を始めない（`task_lane_child_running`、`retry: none`、鍵は残っている process の pid と開始時刻）。残っていなくなったら、子が書いた journal と result を `<attempt>-<phase>-orphan-*` として保存し、それを `orphan_records` に含む次の attempt の intent を durable にしてから、その work directory を消す（子が何も残していなくても、`orphan_records` にその attempt を書く）。記録から読んだ attempt id は、`<ms>-<pid>-<n>`（数字だけ）の形を確かめてから path に使う（違えば `maintenance_attempt_id_invalid`）。途中で止まっても、次の pass が保存済みの `<attempt>-<phase>-orphan-*` を見つけ直して同じ記録を取り込み（やり直せる）、開いた attempt の `orphan_records` が指す work directory を消してから進む。journal が示す tail はその attempt が引き継ぐ。それまでの間、Task の scratch も消さない（`lane_maintenance_child_unconfirmed`）。Task の scratch の回収（run 自身の closeout と、後から残り物を回収する closeout の両方。19 回目 §29.5）は、`out` の下の `lane-sweep-*` を 1 つずつ見て、開いた intent・archive した intent・payload chain を閉じた行のどれかが子の残した物を名指した work だけを消してよいとする（18 回目 §28.1）。lane の消失・差し替えの記録（`phase: lane_absent`）も、前の attempt の子が残る間は書かず（`task_lane_child_running`）、子が終わってから残した物を `orphan_records` に名指して書く。どの記録にも名指されない work（attempt id の形でない名前、Task が記録していない attempt id）は、子の残存とは別の理由 `lane_maintenance_work_unnamed` で、Task の scratch ごと保持する（19 回目 §29.3）。runtime はこれを自動では消さない。operator の手順: (1) その directory の中身を確かめて、必要な物を保存する。(2) この user の process に、その path を引数に持つものが無いことを確かめる（`ps -axww -o pid,lstart,command` などで path を探す）。(3) Task directory の `lane-sweep*.json` と archive chain に、その attempt id を名指す記録が無いことを確かめる（在れば記録の側を調べる）。(4) 利用者の判断で、その directory を Task の scratch の外（Task directory の外の退避先）へ移す。次の closeout が scratch を回収する。release tool はこの保持を解かない（attempt に結び付かないため）。tail の継続も、lane の scheduler lock（`.git/kagiroi/build-broker/scheduler-v2.lock`）が在る間はそれを取って消し、lock の file は manifest と lease の後に消す。
- `task_lane_child_running` が続く場合: 保持の `hold_processes` にある pid と開始時刻の process を `ps -o pid,lstart,user,command -p <pid>` で確かめる。その attempt の lifecycle（`kagiroi_storage_lifecycle.py` の apply・plan）なら、それが終わるのを待つ（終われば次の pass が取り込んで進む）。止まっている・終わらないと判断した場合は、利用者の判断でその process group を止める（`kill -TERM -<pgid>`、終わらなければ `kill -KILL -<pgid>`）。lifecycle 以外の process が work directory を引数に持っている場合（その directory を開いた shell や editor など）は、それを閉じる。引数が読めない process も候補として `hold_processes` に出る。その場合は `ps` で何の process かを確かめ、その process が終われば鍵が変わって次の pass が進む。解除の道具ではこの保持は外れない（解除しても、子の process が残っている間は同じ保持に戻る）。仮に終わったと誤って判断されて新しい attempt が始まっても、残った lifecycle が lane の scheduler lock を持っている間は、新しい apply は何も消さない（`scheduler_busy_keep`、試験で確認している）。残った lifecycle がその後 lane を消し切った場合は、その消失を runtime の記録が示さないので `task_lane_absent_unconfirmed`（`retry: operator`）になり、上の解除の手順で退役として閉じる。
- process 表が恒久的に読めない場合（`maintenance_process_table_unavailable` が続く）: これは canary（自分自身・親 process・pid 1 が見えない、一覧に自分が載っていない: `canary_*`）か process の一覧の失敗である（個々の process が読めないだけなら、その process が候補になるだけで、この理由にはならない）。sandbox・権限の制限・OS の変更などで、自分自身や他の process が見えない環境では、子の終了を確かめられないので、Task lane の退役は何も記録せずに止まり続ける（終わったとは見なさない）。runtime の保守 pass を、自分の user の process の `KERN_PROC_PID` と `KERN_PROCARGS2` が読める環境（sandbox の外）で実行する。理由の後ろの errno（`EPERM` など）で原因を確かめる。この保持を解除の道具や記録の手編集で外さない。process 表を読めないまま退役を進める手段は用意しない。
- 子の起動と runtime の中断: 子を起動する直前に `<phase>-launch.json` を書く。spawn の失敗（`command_spawn_failed`）だけは `<phase>-not-started.json` を、起動直前の停止は receipt の `child_started: false` を根拠に、子は起動していないとして閉じる。起動の呼出しの他の失敗は子が起動した後の可能性があるので、中断として扱う。plan の intent を書いた後で子を起動する前に失敗した attempt は、起動していない plan として完了し（`plan_unbound_retry:<原因>`）、一時的な原因として数えて間隔を空ける。plan の intent が残ったまま次の pass に回ることはない。server の停止・期限・出力の上限で runtime が止めた子は、receipt が `cancelled` などで、supervisor の記録が `parent_disconnected`（または先に起きた子の終了・supervisor 自身の期限）になる。この対応で終了が確かめられた子は、plan なら `plan_unbound_retry`、apply なら journal から結果を導く（journal が無ければ何も消していないので新しい plan、tail の途中なら継続、tail の前に何かを消していても plan に載った物しか消さないので `stopped_before_tail` として新しい plan）。exit 0 かどうかは supervisor の記録の exit で判定する。子の実行中に runtime が止まった（再起動など）attempt と、記録の保存が停止・期限・I/O エラーで途中までになった attempt は、次の pass がその子の supervisor の記録・journal・result を `<phase>-interrupted.json` として保存し、同じ規則で結果を導く。supervisor の記録が無い・書きかけの場合は、上の確認で子が残っていないと分かるまで記録しない。子の終了を確かめられない apply は、tail を引き継いで `retry: operator` とし、plan でも apply でも work directory を残す（`work_retained`）。save の temp file が link と削除の間に残った場合は、次の pass がそれを片付ける。記録の保存はやり直せる（同じ中身の file は保存済みとして扱い、違う中身は衝突として扱う。中断の記録は digest 付きの名前で残す）。
- lane が attempt の途中で消えた場合（tail が lane を消した後に止まった、pass と pass の間に消された）は、次の pass が子を起動しない attempt（`phase: lane_absent`）で記録し、tail の記録（`tail_intent` と、各継続の `tail_resume_intent`・`tail_step`）が骨組みの全 entry の削除を示せば（root（`path: ""`）の `tail_step` を含む。root の削除が記録されていなければ、外から rename された lane と区別できないので閉じない。22 回目 §32.2）`retired_by: tail_steps`、示せなければ `task_lane_absent_unconfirmed`（`retry: operator`）とする。attempt の途中や解除の後に lane の path に別の directory が置かれた場合も、記録した identity と違うので plan せず、同じ記録で判定する（別の directory には触れない）。publish 済みの記録の検証は lane の今の状態を見ない。tail が識別情報の entry を既に無いと見つけた場合も `tail_step`（`state: absent`）を書く（前進には数えない）。退役（`retired`）を記録した attempt は publish の時に検証済みとし、以後の pass では検証しない。開いた attempt が無い時の archive chain は、最新の archive が記録した head から読む。
- payload の退役（`task_lane_payload_retire`）: payload の plan は、master と同じく plan の予算の全体で listing し、apply は今の payload の全一覧と plan の一覧の一致を要求する（payload を複数 attempt で退役しない）。listing が予算内に終わらなければ apply せず、typed keep `reuse_retention_payload_exceeds_plan_budget`（`retry: none`、retention の鍵と helper の digest で再評価）にする。期限・予算・失敗で payload の一部を消したかもしれない attempt は、kept・`partial_effect_possible: true`・`payload_partial_awaiting_whole_lane`（`retry: none`、元の理由は `stop_reason`）で、完了と呼ばない。chain の最後の attempt が一部を消したかもしれない場合（部分の apply、子の終了が未確認の `work_retained`、release unverified のどれでも）、その chain では payload の attempt を作らない（release の後も同じ）。Task の closeout の whole-lane 退役は、まず lane の identity を記録と照合し（違えば lane の消失・差し替えの経路で記録し、上書きしない）、payload chain の最後の attempt の完了が確立し子の終了が確認済みのときだけ、その attempt を archive して archive chain に `superseded_by_whole_lane` の行（`effect_class`・`authorization_mode`・`evidence_root` を持つ）を足し（完了ではない）、新しい whole-lane chain を始める。完了が記録から確立しない attempt は先に解決し、解決できなければ typed hold のまま上書きしない。子の終了が未確認の attempt（`work_retained`、release unverified）は、同じ種類の継続と同じく process table で子を探し、残っていれば `maintenance_payload_chain_unresolved:child_running:<pid@開始時刻>` で保持して次の pass で再び探す。残っていなければ子の残した journal・result を保存して行の `orphan_records` に記録し（`children_confirmed_by: process_table`）、その後で work を消す（行の後で止まった場合は、次の pass が work を消し、行は 2 本にならない）。lane の消失・差し替えを記録した attempt（`phase: lane_absent`）が未 release の間は、上書きせず operator の release を待つ（release tool で release でき、release の後は lane の identity を照合し直す）。plan の段階で子の終了が未確認の attempt は何も消していない（`partial_effect_possible: false`）ので、payload attempt を作らない条件の対象外。release unverified の archive は `work_retained` を記録し、Task の scratch の回収はその work を残す。行の `evidence_root` は記録するが、読むときは絶対 path であることだけを確かめる（store の root を移しても読める）。行は上書きした attempt の lane identity（`lane_identity`）も記録し、行の後でまだ whole-lane chain が無いときに lane が差し替わっていれば、plan を作らず、lane の消失と同じ記録（行の直後の `phase: lane_absent` の attempt、`task_lane_absent_unconfirmed`、`retry: operator`）を書いて保持する（15 回目 §25.1、16 回目 §26.2）。operator の手順: lane の path にある directory がこの Task の lane でないこと（記録の `recorded_lane_identity` と違うこと）を確かめ、その directory を移してから release tool で release する。path が空なら次の pass が `operator_release` で閉じる。別の directory を残したまま release すると、次の pass がもう一度記録して保持する（その directory には触れない）。行の書き手は `lane_identity` の形（dev・ino だけ）を読み手と同じ規則で検査し、合わなければ行を書かない（`maintenance_superseded_lane_identity_invalid`）。pin が残る lane では、新しい whole-lane chain は `gate_reuse_evidence_pinned` で保持される。gate seed の claim（lane の `.git/kagiroi/gate-seed-claims.v1.json`）がある lane は、この helper が whole-lane・payload の両方の退役を `gate_seed_claim_pinned`（`:close_failed:<e>`・`:opt_in_unrecorded`・`:opt_in_receipt_unreadable` の形も同じ）で keep する。runtime はこれを retention の pin とは分けて分類し、鍵で保持する（`retry: none`。新しい attempt も子の起動もしない）。保持の鍵には claim の有無が入るので、claim が外れると次の pass が評価し直して退役を再開する（21 回目 §31）。claim を知らない古い helper を使う checkout（Task の source）は claim を見ないので、その lane は claim で保護されているとは扱わない。runtime 自身も helper に頼らずに claim を確かめる（22 回目 §32.3）。claim の file が在れば（空・壊れていても中身は読まない）、または確かめられなければ（`NotFound` 以外の誤り）保持とし、保持の鍵にも入れる。apply の子を起動する直前にも確かめ、claim があれば子を起動せず `gate_seed_claim_pinned`（鍵で保持、`retry: none`、その時の鍵を `apply-skipped.json` に記録）にする。lifecycle helper の apply の journal は、各行を macOS では `F_FULLFSYNC` で durable にし、作った artifact directory とその親も同期する（§32.1）。上書きの後に release tool を使うと `nothing_held` になる。payload_retired の lane が差し替わった・消えた場合は hold（`maintenance_retired_lane_state_mismatch`）。
- 故障注入の網羅試験（専用 gate）: lane の退役の故障注入の組合せ（`crates/kagiroi_task_runtime/src/lane_sweep_fault_tests.rs`）は、crate の feature `fault-matrix` でだけ build される。通常の Task gate（`cargo test --package kagiroi_task_runtime --lib --tests`）はこれを実行しない。専用 gate は 4 つある（11 回目 DESIGN.md §21.3、13 回目 §23.4a、14 回目 §24.8）。whole-lane の gate は時間がおおよそ等しい 2 つに分け、`cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::a::`（10 試験・110 組合せ：2 つ目の故障、故障の記録、lane の消失、実際の helper、release tool、chain）と `cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::b::`（9 試験・265 組合せ：各点の crash、各段の各止め方、orphan、release）。payload の gate は base ごとに 2 つで、最初の apply が payload を途中まで消す base（closeout の上書きの経路）は `cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::partial::`（6 試験・292 組合せ）、1 回で全部消す base（payload_retired の publish・検証の経路）は `cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::once::`（6 試験・252 組合せ）。分け方は module で決まる（4 つとも自分の submodule を filter にし、`--skip` は使わない）。4 つの実行集合は互いに素で、合わせると全件（31 試験）になる。この 4 つの submodule の外（`fault::` や `fault::payload::` の直下）に置いた試験はどの gate でも走らないので、試験を足すときは必ずどれかの submodule に置く（残るリスク：これを機械的に止める仕組みは無い）。どちらかが落ちれば cycle も落ちる。手で流す場合も broker 経由にする（`out/broker/bin/kagiroi-broker --scope e11a-fault-matrix --execution-class authority-free-local-diagnostic --timeout-secs 900 -- <command>`）。impact manifest は、Task runtime の crate・`kagiroi_host_admission`・故障試験と payload の契約が実際に動かす helper（`scripts/kagiroi_storage_lifecycle.py` とその試験、`scripts/kagiroi_task_lane_release.py`、`scripts/kagiroi_parallel_workspace.py`、`scripts/kagiroi_reuse_retention_lifecycle.py`、`scripts/kagiroi_dependency_area_lifecycle.py`）・Task 全試験を要求していた harness・専用 gate の選択（manifest 自身）と見積り・判定のコード（`crates/autogenesis_core/src/fault_matrix_gate.rs`、`gate_plan.rs`、xtask の `gate_plan.rs`）の変更で、通常の Task 試験とともに 4 つの専用 gate を同時に選ぶ（manifest は最初に一致した規則だけを採るので、各規則に全部を書く）。ただし lifecycle helper（`scripts/kagiroi_storage_lifecycle.py`）とその試験、payload の backend（`scripts/kagiroi_reuse_retention_lifecycle.py`、`scripts/kagiroi_dependency_area_lifecycle.py`）、bootstrap helper（`scripts/kagiroi_parallel_workspace.py`）の変更は whole-lane の 2 gate と Task 試験だけを選ぶ。payload の 2 gate の組合せはすべて fixture の `HELPER`（`Fixture::new`、`Case::real` は無し）から始まり、これらの script を起動しない。本物の script は whole-lane の `real_lane`・`real_fixture` の試験と、Task 試験の `*_by_the_real_helper` が実行する。release tool（`scripts/kagiroi_task_lane_release.py`）は payload の組合せでも実行される（`run_case` の operator 解除、`release_points`）ので、4 つとも選ぶ。payload の試験に本物の script を使う経路を足すときは、その script の規則に payload の gate を戻す。この前提は xtask の試験 `payload_fault_matrices_never_reach_a_real_script`（`cmd::autogenesis::impact::impact_manifest_tests`）が source の上で見張る。payload の module・そこから呼ぶ matrix の関数・payload の base が `Case::real`・本物の script の fixture・これらの script の名前を含まないこと、`Fixture` が lifecycle の位置に `HELPER` を書くことを確かめる（文字列の検査で、呼出しの先の先までは追わない）。`lane_sweep_fault_tests.rs` と `lane_sweep_tests.rs` の変更はこの試験も選ぶ。どの規則にも当たらない path は判定不能として止まる。`--full` の固定一覧には含まれないので、最終 cycle の gate plan に 4 つの専用 gate が載っていることを確かめる。専用 gate の合格は、試験の成功だけでは決めない。各組合せは試験 binary の標準エラー出力に `KAGIROI_FAULT_CASE_V1<TAB>planned|executed<TAB><試験><TAB><組合せ>` の行を出す（18 回目 §28.3。libtest の標準出力には出さない。`RUST_TEST_THREADS=1` では libtest が結果の行を開いたまま試験を走らせるので、同じ stream に書くとその行に混ざる。標準出力にこの行があれば `FAULT_MATRIX_CASE_LINE_ON_STDOUT` で blocked。receipt は stdout・stderr を digest で束ね、`fault_matrix_coverage.case_stream` は `stderr`）。同じ stream の `KAGIROI_FAULT_FIRED_V1` の行は、組合せごとの故障の発火の記録（注入点・before/after・mode・残りの回数・pass・別 process か・その pass の終わり方と、後の pass が点に達しなかった繰返しの数 `repeats_unreached`）で、executed の組合せ 1 つに 1 行ずつ結び付く（19 回目 §29.2。他の gate の組合せ・executed に無い組合せ・重複・欠落は `FAULT_MATRIX_FIRED_CASE_MISMATCH`、stdout に出れば `FAULT_MATRIX_CASE_LINE_ON_STDOUT`、形の崩れた行は `FAULT_MATRIX_FIRED_LINE_INVALID`）。判定は `fault_matrix_coverage` に `fired_records`・試験ごとの発火の数 `fired_by_test`・`repeats_unreached_cases`・`repeats_unreached_total`・`repeats_unreached_sha256` を出す。何度も続く故障の残りの回数を失敗にしないのは、結果の表で合格に収束した組合せだけで、plan は gate ごとに `repeats_unreached`（残りを残した組合せの `<試験><TAB><組合せ><TAB><残り>` の行を並べた digest と合計）を固定する。違えば `FAULT_MATRIX_REPEATS_UNREACHED_CHANGED` で blocked になり、同じ commit で plan を直して数の変化を review で確かめる（§29.1）。故障は発火するまで後続の pass に引き継ぎ、kill を含む pass はすべて別 process で流す。kill を発火した pass が `SIGKILL` で終わらない、または一度も発火しない故障が残った組合せは失敗にする（何度も続く故障は、最初の発火の後は点に達するたびに発火する。残った回数は、後の pass がその点に達しなかったことを示すだけで、記録に残す。§28.2）。gate の判定（`fault_matrix_gate::fault_matrix_coverage_value`）は、plan（`crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json`、v2。gate ごとの部分集合と digest、試験ごとの組合せの数と識別子の digest）のその gate の全試験が pass し（ignored・failed・filter で外れたもの・plan に無い試験・もう一方の gate の試験は不可）、試験ごとに予定と実行の組合せの集合が一致し（重複なし）、その数と digest が plan と一致することを確かめる。満たさなければ host test の receipt は `FAULT_MATRIX_*` で blocked になる。組合せを変える変更は、同じ commit で plan を直す（receipt の `fault_matrix_coverage.plan_mismatch` に試験ごとの `observed_cases`・`observed_sha256` が出る。数の変化を review で確かめる）。見積りと期限は gate ごとに測った値（whole-lane-a は 60 s・期限 270 s、whole-lane-b は 90 s・期限 390 s、payload-partial は 40 s・期限 190 s、payload-once は 25 s・期限 130 s。2026-12-24 の測定は 58 s・88 s・36 s・19 s、16 core、負荷平均 48〜54）で、`crates/autogenesis_core/src/fault_matrix_gate.rs` に根拠を記録している（期限は見積り × 4 + 30 s、runner の上限 900 s 以内。上限の変更と override はしない）。組合せの並列は、同時に走る組合せを CPU 数までとし、試験の thread（libtest、CPU 数まで）は slot を取らない。子の process は合わせて CPU 数の約 2 倍までになる（9 回目に、CPU 数以内から緩めた）。
  - manifest 自身の通常ファイル編集に限り、Git の元 blob と現在の設定を比較する。広域規則の順序と内容が同じで、すべての exact パスで有効な障害注入規則が一致すれば、このファイルを理由とする4組を省く。manifest 検査と、他の変更ファイルが要求する障害注入は実行する。比較不能、規則の変更、全体検査では4組を維持する。
- plan と apply の間に Task の source checkout の helper が変わった場合は apply せず（`helper_changed_since_plan`）、次の pass が新しい plan を作る。
- 参照の記録の弱い範囲: 参照 file の SHA-256 は最初の plan だけで取り、以後は (dev, ino, size, mtime, ctime) で照合する。scope の残り hash bytes の 1/4 を超える file は digest を取らず `unmeasured_size_bound` とするので、その file については「退役が何を壊したか」の記録が identity と size に限られる。
- 残るリスク（対応しない）: 書き手が止まらない lane では部分 listing の attempt が増え続ける（全体 listing の `listing_not_decreasing` と停滞の上限だけが止める）。archive chain は記録した head から 8 MiB を上限に読み、超えると検証できずに保持になる。退役を記録した後に Task directory の記録が書き換えられても、検証しないので検出しない（消す方向の判断には使わない）。子の終了を確かめられないまま解除した attempt の work directory は、その子の process が残っている間は消えない（残っていなくなれば次の attempt が記録を取り込んでから消す）。この形式より前の archive は、chain の最初の行が解除の行になった場合には封じられないまま残る。runtime の argv の誤りで helper が exit 2 になる場合も、古い helper と同じ `task_lane_helper_contract_unsupported` に見える。lane root を空のまま move した場合、移動先は退役したものとして扱われる。tail（識別情報の削除）の最中に別の writer が lane に名前を作っても排他は無い。この場合、次の tail は identity の不一致で `task_lane_tail_identity_changed`（`retry: operator`）として保持され、何も消さない（fail-closed）。operator が lane を手で消した場合や、`tail_done` の fsync が失敗した場合で、tail の各段の記録（`tail_step`）から lane の消失を示せないときは `task_lane_absent_unconfirmed`（`retry: operator`）になる。解除は上の手順による。tail が lane を消し切った後に止まった場合は `retired_by: tail_steps` で退役とし、cold store の `release` は記録されない（`cold_release_recorded: false`、その lane が指していた object は残る）。

圧縮は原本 FD から gzip object を `out/cold/lifecycle-v1/objects/<sha256>.gz` へ一度だけ作り、
全量を展開して SHA-256 と長さを照合し、`<file>.cold.json` stub を書いてから原本を unlink する。
同じ内容は一つの object を共有する。stub は原本の mtime を継ぎ、session を hot にしない。
kernel image は rootfs を `.rodata` に埋め込むため、同じ session の `.cpio`、または隣の
`build-producer.json` の `gtk_rootfs`（path と SHA）を base 候補とする。全 bytes が一致した場合に限り、
image を前後の content segment と rootfs object への参照に分ける。不一致なら単一 object として保存する。
復元は segment を連結し、全体の SHA-256 で照合する。
復元は `restore --stub <path>` で、新しい inode として bytes・mode・mtime を戻す。旧 producer の
authority や acceptance は復活しない。session の hot 判定は file の mtime だけを使い、
過去の unlink で動いた directory mtime は数えない。
lane は場所ではなく manifest で識別する。workspace root 直下の lane に加え、root と source の
親にある `parallel-<lane名>/` の中の lane（lane から作った lane）と source の親の直下の lane を、
manifest の `workspace` が自分の path で、作成元が source・`git worktree list` にある source の
linked worktree・root 直下の path・発見済み lane のいずれかである場合に対象にする。source の下に
あるだけの別 repository は linked worktree として扱わない。apply は manifest の SHA-256 と場所を
各 effect の直前に再照合する。manifest・`auto.json`・stub・参照記録にある checkout の path は、親 directory の
symlink を解決した実体で照合する（checkout を別の volume に移して旧い親を symlink にすると、同じ directory を
指す書き方が二つになるため）。checkout 自身の名前が symlink の path と、複製された lane は一致しない。
Task lane の退役（`task_lane_retire`）の source の照合は、記録どおりの文字列の一致のまま変えない。
lane の圧縮 stub は `cold_source` に source を記録し、
`restore --source <lane> --stub <stub>` で戻す。閉じた lane を再開するときは、圧縮された
`dist/compat/rootfs.cpio` を先に restore してから build する。別の checkout の cold store にある
base は参照せず、その image は全体を圧縮する。`--exclude` は各削除・圧縮対象について、除外した
path そのもの、その配下、除外した path を含む親ディレクトリを保護し、apply でも再照合する。
`enable --kind <kind>` を繰り返すと、可逆 kind の一部だけを有効にできる（省略時は全部）。

可逆な 6 kind（`review_bulk_compress`、`run_bulk_compress`、`cargo_stale_variant`、
`workspace_cargo_drop`、`workspace_output_drop`、`workspace_bulk_compress`）だけを自動回収の
対象にできる。checkout ごとに次の `enable` で machine-local の
`.git/kagiroi/storage-lifecycle/auto.json` を作ったときだけ動き、`disable` で止まる。

```bash
out/broker/bin/kagiroi-broker --scope storage-lifecycle-enable --execution-class authority-free-local-diagnostic --timeout-secs 60 -- /Library/Developer/CommandLineTools/usr/bin/python3 -I -S scripts/kagiroi_storage_lifecycle.py enable --hot-days 3 --hot-sessions 3 --cargo-stale-days 7 --workspace-idle-days 7 --min-free-bytes 68719476736 --flight-end-interval-secs 1800 --flight-end-max-seconds 15 --budget-unmet-max-seconds 120 --exclude <in-use path>
```

通常レーンを並列で作成するときは、同じ `--root` の作成処理ごとに 3,000,000,000 バイトの増加を見込み、30 GiB の空きを残す。判定中だけ親をロックし、複製は並行して行う。終了・異常終了で作成中の枠が戻る。既定の `--cargo-seed auto` は余裕が少ないときに増分キャッシュを省く。常に省く場合は `--cargo-seed no-incremental`、Cargo 出力自体を使わない場合は `--cargo-seed none` を使う。

共有 broker は親の実行を許可する直前に、同じデバイスの重い親・先行待機・今回の各 3,000,000,000 バイトと 30 GiB の空きを照合する。子の分は親に含める。残量を確認できない場合や不足時は新しい要求を断り、回収コマンドには通常の権限検査を課す。作成時と実行時の確認は独立している。物理ブロックの予約は行わず、旧版の実行や外部の書き込み、見込みを超える増加もあり得る。

作成元の `release` で使い捨ての Cargo 出力も回収するには `--reclaim-cargo` に新しい証跡ディレクトリを指定する。回収には所有者、リース世代、使用中のプロセス、保持指定と計画のダイジェストの照合がある。`cargo_reclaim` が `retained` の場合はキャッシュが残っている。空きの変化を同じファイルシステムで再計測する。APFS では複製元と共有するブロックがあるため、ディレクトリの合計より回収量が小さいことがある。

- budget gate の CLI（`kagiroi_storage_budget.py`）は、従来の checkout と
  `parallel-kagiroi` に加えて、同じボリュームの自動回収設定の `workspace_root` にある管理対象を計測する。
  共有先では manifest と所在が一致した直下、`parallel-*` 直下と `.released` 内のレーンを加算する。
  明示した計測範囲や回収権限は広げない。作業上限内かを `checkout_limit_met`、
  見込む増加分が実空きに収まるかを `filesystem_headroom_met` に記録し、両方が成立したときだけ
  `budget_met` が真になる。CLI は未達のとき一度 `maintain --trigger budget-unmet` を実行し、
  再計測した値で判定する。記録には初回の観測と maintenance の結果が残る。`--read-only` を付けると純粋な照会になる。
  `observe_budget` 関数は読み取り専用で、回収は実行しない。
  CLI は、閉じた lane（lease が released または期限切れで、broker flight が無い）について
  前回の走査結果を再利用する。再利用は、broker の flight 通番・lease・Git の HEAD と index・最上位と `out/`
  直下の entry から作る指紋が前回と同じで、走査から 24 時間以内の場合に限る。毎回、最も長く確かめていない
  閉じた lane を数本歩き直し、指紋が変わらないまま変わっていた lane は記録して以後 7 日は毎回歩く。
  「閉じている」ことと指紋は、その lane の broker の `scheduler-v2.lock` を共有で（待たずに）持った状態で、
  走査の前と後に読む。broker は同じ lock の中で flight 通番を上げ、最後に `active.json` を公開するので、
  lock を持って読んだ状態は開始前か公開後のどちらかになる。lock が取れない lane（開始処理中など）は
  `scheduler_busy` として歩き、再利用できる値として保存しない。lock file が無い lane（flight を一度も
  走らせていない）には何も作らず、無いこと自体を指紋に含める。
  ここで読む scheduler の状態は既定の場所（`.git/kagiroi/build-broker`）のものである。broker は
  `KAGIROI_BUILD_BROKER_STATE_DIR` で lock・通番・`active.json` を checkout の外へ置けるので、それとは別に、
  broker が子 command を実行する間だけ持つ singleflight guard（`.git/kagiroi/build-singleflight/repository.lock`。
  checkout の Git directory から決まり、flight からは変えられない）を見る。guard がある lane は
  `broker_command_running` として歩き、guard の directory の時刻（取得時と解放時に変わる）を指紋に含める。
  checkout 自身と、lease が有効・flight 実行中・lease の無い lane は毎回歩く。記録の `accounting` に
  再利用した本数・bytes・最も古い走査の経過秒を残す。`--full-walk` は全 lane を歩く。空き容量は常に
  `statvfs` の値で、この再利用を使わない。
- broker の owner flight は、`authority-free-local-diagnostic` に限り、lease と lock をすべて解放して
  `evidence=` を出力した後に `maintain --trigger flight-end` を実行する。空き容量が明示の
  `--min-free-bytes` 以上なら `statvfs` だけで終了し、全体走査や回収記録を増やさない。
  不足時も interval に従い、`cargo_stale_variant`、`workspace_cargo_drop`、`workspace_output_drop`
  のうち設定にある kind だけを調べる。
  圧縮と証跡走査はビルド後の処理に含めず、budget-unmet または明示 apply で行う。
  flight の terminal と exit status は変えない。
- lane（自分の manifest が自分自身と作成元を指す checkout）の flight-end は、自分の maintenance の後に
  作成元 checkout の maintenance も起動する。workspace root の lane を回収するのは root と `auto.json` を持つ
  作成元であり、作業がすべて lane に移ると作成元では flight が終わらず、回収が始まらないためである。
  実行するのは作成元自身の helper で、設定・lock・interval・時間上限も作成元のものを使う。lane の helper や
  policy を作成元へ適用しない。作成元が opt-in していなければ何も実行しない。結果は lane 側の記録の
  `origin_maintenance` に残る。broker は、lane 自身に `auto.json` が無くても作成元が opt-in していれば
  lane の helper を起動する。
- broker が起動する helper は候補の分離 lane の外で host の python が実行する。そのため broker は、
  起動の条件（自分の `auto.json`、または作成元の opt-in）にかかわらず、helper の closure
  （`scripts/kagiroi_storage_lifecycle.py` と、それが `__file__` の隣から読む
  `scripts/kagiroi_parallel_workspace.py`）の各 file が HEAD に regular file として commit されており、
  index（stage 0 の mode と object）と working tree の bytes がそれと一致する場合だけ実行する。
  実行するのは、一時 directory の下に新しく作った mode 0700 の私有 directory へ HEAD の blob を
  並べた copy である（symlink を辿らず、regular file だけを排他作成する）。argv の helper path 以外、
  環境、cwd は変えず、終了後に copy を消す。Task lane の `git apply --index` のように working tree や
  index が helper を変えた場合、HEAD が読めない場合、file の欠落・symlink・1 MiB 超の場合は
  maintenance を skip し、stderr に `storage_lifecycle_flight_end_skipped=<reason>[ member=<path>]` を残す。
  reason は `flight_end_helper_head_unreadable`、`flight_end_helper_missing_at_head`、
  `flight_end_helper_not_regular_at_head`、`flight_end_helper_size_cap_exceeded`、
  `flight_end_helper_blob_unreadable`、`flight_end_helper_index_unreadable`、
  `flight_end_helper_index_differs_from_head`、`flight_end_helper_not_regular_file`、
  `flight_end_helper_working_tree_differs_from_head`、`flight_end_helper_private_copy_failed` のいずれかで、
  skip も terminal と exit status を変えない。候補コードを host で実行させない境界はこの照合であり、
  Task lane が設定を継承しないこと（下記の parallel workspace）ではない。lane の helper が起動する作成元の
  helper は作成元の checkout から実行され、broker のこの照合の対象ではない。
- この照合が効くのは、照合を含む source から build した broker だけである。各 lane の broker はその lane の
  source から build されるため、既存の lane は旧 broker のまま更新されない。旧 lane は再利用せず、Task の
  retire / sweep で扱う。次の Task が使う source checkout（lane を作る admitted commit）が照合を含む版で
  なければならず、server binary の更新だけでは足りない。
- rollback は、照合を含む source / broker を維持したまま戻す構成を優先する。照合を含まない source / broker
  へ戻す場合は、先に新しい Task と候補を適用した checkout の flight を止め、lane と作成元の両方で自動起動の
  条件を無効化（`disable`）してから戻す。照合を持たない broker は、lane 自身に設定が無くても作成元に
  `auto.json` があれば lane の working tree の helper を host で実行するため、lane の `auto.json` を外す
  だけでは足りない。
- maintain は排他 lock・時間上限・大きい順の処理を持つ。auto run の記録は最新 20 件に保つ。
  deadline は plan の走査・Git/lsof subprocess・圧縮 chunk にも適用し、途中なら理由を残す。
  既に開始した filesystem syscall / cache tree の削除が戻る時間の上限は保証しない。
  `--workspace-root` 省略時は plan と同じ source sibling の `parallel-<source名>` を使う。
  未実施の不可逆 kind は `deferred_irreversible` として報告するだけで、実行しない。

`evidence_bulk_expire` は名前で指定した plan だけが調べ、保持日数は専用の `--evidence-expire-days <1 以上>` で
渡す（省略・0・他 kind との取り違えは plan 前に拒否する）。commit message は証跡の path を永久に名指しするため、
参照の有無では大きい file の要否を決められない。この kind は「何を確かめてどう判定したか」（1MiB 未満の JSON・log）
を残し、検証に使った image や binary の写しを期限で消す。apply は単位ごとに、plan 以後に書込みが無いことと各 file の
identity を再検査する。file ごとに、名前へ触る前に `phase=intent`（SHA-256・長さ・mtime・退避先の private 名）を
単位の `.expired-bulk.v1.jsonl` へ fsync し、同じ directory の private 名へ no-replace で移して同じ inode で
あることを確かめてから消し、消えた後に `phase=removed` を足す（`phase` の無い行はこの区別ができる前の削除記録）。
`removed` の無い `intent` は「消していない」か「private 名に残っている」のどちらかを表す。消す前に失敗した場合は
元の名前へ戻すので result の `kept` は「元のまま」を意味し、戻せなかった場合と `removed` を書けなかった場合は
journal の `phase=partial`・result の `partial_effect_possible=true` に private 名または削除数を残す。消した bytes は
戻せず、当時の bytes での再検証はできなくなる。記録は acceptance / release proof ではない。
同じ kind は cold store の object も扱う。source と全 lane の `.cold.json` stub を object ごとに集め、その object を
復元先にする stub がすべて「保持日数より古い証跡」である場合だけ対象にする。証跡とは raw file と同じ単位
（review session、`<family>-<sha256>` の run directory）の中の stub である。lane の `dist/compat`（lane を再開する
ための build 入力）や hash 名でない run layout（run が共有する入力）の stub が 1 つでも指す object、保持日数内の
原本・単位、`--exclude` 配下の stub が指す object、stub が見つからない object は残す。

誰が store に依存しているかは、store 自身の registry `out/cold/lifecycle-v1/references.v1.jsonl` に残す。
圧縮は object を作ったとき（`create`）と、stub を書く前（`add`：checkout・stub・object 名）に 1 行足し、helper が
lane を丸ごと消したとき（`workspace_retire`・`task_lane_retire`）に `release` を足す。何を消せるかは registry から
決め、後の command の引数や現在の設定からは決めない。

- 対象にできるのは、registry に `create` がある object だけである。registry より前からある object は、どの記録も
  指さない場所の stub が参照し得るので `cold_object_predates_reference_registry` として残す（この kind では
  消せない）。
- stub を読む場所は、source、registry が stub を記録した checkout すべて（どの workspace root にあっても）、
  lane が置かれうる場所（指定した workspace root、source の `auto.json` の root、source の親、その中の
  `parallel-*`）の直下すべてで、lane として名乗っているかは問わない。
- 記録された checkout が無い場合（手で消した・移した、volume が mount されていない）は、その checkout が
  指すと記録された object を `recorded_checkout_missing_keep:<checkout>` で残す。`release` だけが「stub は
  もう無い」ことを表す。
- 列挙できない directory、読めない・壊れた stub、link になった `out/review` 等、読めない記録済み checkout、
  読み切れない・解釈できない行のある registry が 1 つでもあれば `cold_reference_scan_incomplete:<場所>` として
  object を 1 つも対象にしない。
- 単位の書込み時刻は raw file と同じ走査で読み、読めない単位は `unit_unreadable_keep` で残す。

記録 file（registry、`.expired-bulk.v1.jsonl`、`expired-objects.v1.jsonl`）への追記は、その file 自身の lock を
取って 1 行を全 byte 書き、fsync する。書き切れなかった行（短い書込み、進まない書込み、途中の失敗）は取り除いて
からエラーにするので、`intent` が完全に書けるまで名前の変更へ進まない。取り除けずに残った行は次の書き手が改行で
閉じ、registry の読み手は `cold_reference_scan_incomplete:registry:line_<n>` として扱う。

object を参照する stub の追加と object の削除は、store の `out/cold/lifecycle-v1/store.lock` で同期する。圧縮は
store を見る前から stub を書き終えるまで共有 lock を持ち、stub を書く前に `references.v1.jsonl` へ 1 行足す。
`restore` も共有 lock の中で object を読む。削除は排他 lock の中で、参照 log が前回の走査から変わっていれば stub を
読み直し、stub の集合が plan と同じであることを確かめ、`expired-objects.v1.jsonl` に `intent` を書いてから消す。
lock は最長 120 秒待ち、取れなければ `cold_store_busy_keep` で何もしない。削除はさらに、source の自動 maintenance
（`maintain.lock`）が動いていないことと、source 自身の `scripts/kagiroi_storage_lifecycle.py` が実行中の helper と
同一 bytes であることを要求する（lock を取らない旧 helper が同じ store へ自動圧縮する構成では消さない）。
この同期の外に残るのは、旧版 helper を手で `--source` に向けて圧縮する操作と、helper を通さず stub を複写する操作で、
後者は走査の再利用を 60 秒に限ることで見落とす時間を限っている。helper を通さずに消した lane の `release` は
記録されないので、その lane が指していた object は残り続ける。stub は残り、`restore` は
`cold_object_expired_or_missing` で止まる。

不可逆な kind は user の承認を得た対象一覧に限って実行する。plan / journal / result は
`role=local_storage_maintenance`、`acceptance_eligible=false`、`release_proof=false`、
`direct_merge=false` であり、budget gate の pass や証跡の代替にはしない。
`out/run/build-broker`、`out/toolchains` は対象外で、別途扱う。

### Lifecycle apply re-check and boundaries

- 参照元は HEAD の tracked file、source checkout の `docs/` と `AGENTS.md`、全 branch の commit message、`out/review` / `out/run` 下の他 session の JSON / text（cold manifest、broker receipt を含む）とする。lifecycle 自身の記録（schema `kagiroi.storage_lifecycle_*`）と `.cold.json` stub は参照元に数えない。
- apply は各 action の `intent` を journal へ fsync してから実行し、直前に file identity、参照、lease、dirty 状態、process の cwd、broker の active 状態を再検査する。条件が変わった対象は理由付きの `kept` として記録し、削除しない。
- `cargo_stale_variant` が数えない自 flight は、`.git/kagiroi/build-broker/active.json` が schema `kagiroi.build_flight_broker.active.v2`、class `authority-free-local-diagnostic`、`KAGIROI_BUILD_BROKER_ACTION_ID` と一致する action id を持ち、記録された broker pid が呼出元の祖先 process である場合に限る。別 flight、偽の record、別 class、祖先でない pid、env なしは除外を続ける。
- `auto.json`（schema `kagiroi.storage_lifecycle_auto.v2`）の `kinds` は可逆 kind の重複のない部分集合とし、不可逆 kind を含む設定は拒否する。新しい kind ができる前に有効化した設定は、記載した kind だけを実行し続け、`enable` の再実行で新しい kind を加える。ただし、この部分集合の規則より前の helper は 4 kind と完全一致しない設定を拒否し、その checkout の flight-end maintenance と、その source からの lane 作成（設定の継承）が失敗する。そのため、新しい kind を加える `enable` は、source と、その source から lane を作る全ての checkout の helper が部分集合の規則を持つ版になってから行う。それまでは新しい kind を明示の `plan` / `apply` で実行する。空き容量のしきい値は必須で、旧 schema は `enable` で明示更新する。設定の無い checkout の maintenance は `auto_disabled` で skip する。
- hardlink や symlink で bytes を共有しない。consumer は nlink=1 の独立 inode を要求するためである。独立 inode を作る APFS clone（lane の compat rootfs、[Local Bulk Input Storage](#local-bulk-input-storage)）は使えるが、budget gate の `du` は clone の extent を file ごとに数えるため、budget は実際の使用量より多めに出る。
- apply は対象 checkout の `scheduler-v2.lock` を nonblocking で取得してから ActiveV2 と singleflight を再確認し、effect が終わるまで保持する。busy な対象は待たず keep する。これは broker admission との排他であり、singleflight guard の取得や execution authority の付与ではない。
- Cargo path / root の plan-time identity、ancestor symlink、除外 scope を再照合する。workspace effect では process cwd も各 action の直前に更新し、読取り失敗なら keep する。圧縮直前には新しい repository 参照と session の再使用を確認する。
- 既知の境界: broker を使わない writer との OS containment や、保護された source / evidence を含む全体への hard quota は持たない。圧縮済みの原本を読む既存 consumer は `restore` まで fail-closed になる。rollback は `git revert`、圧縮した内容は `restore` で戻す。

## Remote CI Posture

GitHub Actions で変更のたびに動かす検査は `ci.yml` の1本である。`xtask-ci.yml` は
手動でだけ起動でき、gate としては使わない。
手元の開発サイクルは GitHub Actions に依存せず（`github_actions_dependency` は `none`）、
この runbook の broker command と手元の artifact だけで判定する。`ci.yml` の成功は
release proof の代わりにならない。各 workflow の内容、制限、直し方は
[GitHub Actions で動かす検査](github-actions-posture.md) を正とする。

macOS/aarch64 で x86_64 固有の失敗が出る場合は、仕様として切り分け、理由と未検証範囲を報告する。

## Development Checks

Autogenesis の初回診断と Kernel の source inventory 変更には、[開発の手順](../../../CONTRIBUTING.md#変更に応じた検査)に従って `check` を実行する。
開発中の検査計画を作る前に、追跡中の目標文書と参照先の状態、ソースの世代を照合する。
通常の実行枠で変更に対応するホスト検査を選び、実行結果と先送りした検査を記録する。
実ゲストの起動、統合、リリースの合格はそれぞれの検査で確かめる。

[開発サイクルの CLI](../../../scripts/kagiroi_dev_cycle.py) は、開発中の確認を `check`、統合候補の検査を `merge-check`、候補の検査からローカル統合までを `merge` とする。統合まで依頼された場合は `merge` を一度だけ実行する。同じ候補で直前に `run` や `merge-check` を重ねる必要はない。
`doctor` はその場で検査を開始できるかを表示する。`stop` は開始を妨げる条件、`slow` は待機や追加の準備が発生する条件を示す。中断した検査の子プロセスがまだ動いている場合は終了を待って再実行する。再マウントなどで元の作業場所の識別子を確認できない場合は記録を残し、独立レーンを使う。
`doctor` は host admission の checkout config（`.git/kagiroi/host-admission.json`）が無い checkout も `stop` として示す。検査の各 gate は broker から受け取った admission のもとで子プロセスを起動するため、config が無いと broker は admission を渡さず、最初の cargo gate または host gate が子を起動する前に `CHILD_PROCESS_LAUNCH_FAILED`（`NATIVE_CARGO_PARENT_ADMISSION_INVALID` / `HOST_GATE_PARENT_ADMISSION_INVALID`、`end_observation` は `no_child_started`）で終わる。端末の有無や `timeout` での包み方には依存しない。`scripts/kagiroi_parallel_workspace.py` で作った lane は作成元の config を引き継ぐ。`git clone` やソース書庫から作った checkout では、`python3 dev.py setup --dev-cycle` で作る（作り方と policy の値は [Common Baseline](#common-baseline)）。同じく `stop` になる起動用の書庫（`dist/compat/rootfs.cpio`）は、`python3 dev.py desktop --prepare-only` で作る。
`merge-check` と `merge` は、変更影響計画が選ぶ検査を package 単位で実行し、全マージ共通の検査（`cargo fmt --check`、`cargo check --workspace`、doc-index、doc-lint、boundary-policy）を加える。xtask・controller・contract の package 全体の試験は、変更がそこへ届く場合に実行する。
統合時の別起動（futex と作業領域、書庫からの実行、Dawn の共有ページ）は、同じ候補と差分に対する計画の `guest_preparations` に従う。別のシナリオに分かれた変更を一組と数えない。単独の `run` や選択情報のない旧計画では、従来どおり変更パスから準備する。どちらも実ゲストの合否は、その回の実行記録を照合して判定する。
boundary-policy の checker は、共通の検査として毎回ホスト上でコミット済みの source 全体に対して実行する。同じ checker を固定 VM で実行する contained boundary gate は、次の場合に続けて実行する: `kernel/` または `abi/` の変更、変更影響計画が boundary-policy に結び付ける変更（Cargo の解決結果、checker、基準値）、`--exhaustive`。文書（`.md`。指示文書を含む）は checker がテキストとして読むだけで、ホストと固定 VM で結果が変わらないため、文書の変更だけでは固定 VM では実行しない（ホストの boundary-policy は毎回実行する）。実行したかどうかと理由は `contained boundary check:` の行に出力する。
contained boundary gate が要求する固定 VM 入力（boot input と boundary-policy builder input）が checkout に無い場合、CLI が Swift producer の後に [Contained boundary-policy](#contained-boundary-policy) の入力生成を実行する。既にある入力には触れず、固定 VM 入口の照合に任せる。
統合先を動かさずに同じホスト・ゲスト検証を行うときは `merge-check --with-live --base <統合先のコミット>` を使う。
変更に関係なく全ローカル検査と故障注入4群を実行する場合は `merge-check --exhaustive` を使う。既定の比較元は `master`。公開リポジトリでは `main` を含む候補で `merge-check --base main`、全項目なら `merge-check --exhaustive --base main` を使う。
開発時の基準リビジョンにはコミット済みの差分も指定できる。`check` は変更ファイルごとに直接関係する試験を優先し、同じ試験は一回にまとめる。横断監査は原則として統合時に行う。退役の故障注入が必要な変更では whole-lane と payload の両経路で孤児回収を検査する。
各実行の `out/review/verification-stages/<id>/autogenesis-gate-plan.json` に対象とマージ時に実行する検査を記録する。

ローカルの `merge` は統合先が `master` の環境専用。公開リポジトリでは Pull Request で `main` に統合する。

`merge` の統合先はクリーンな master、候補は別のクリーンな checkout とする。検査開始時に候補と統合先の SHA を固定する。候補ごとに独立した checkout で必要なホスト検査、固定 VM 検査、実ゲスト検証を終えてから、統合先のロックを取る。ロック中に双方の SHA、未保存の変更の有無、統合先のブランチを再確認し、一致した場合にだけ fast-forward する。先に別の候補が統合された場合、旧基準での検査結果は使わず、新しい master を含む候補で検査する。変更影響計画が故障注入の群を1つでも選ぶ変更では、4群すべての各ケースも確認する。どの群にも届かない変更では故障注入を実行しない。live が必要な候補は計画を先に照合し、必要な固定VM境界検査を終えてから、候補の `run --base <統合先のコミット> --merge-gates --ensure-target` で統合用の全ホスト検査とゲスト検証を一度の開発サイクルで実行する。ホスト検査を通ってゲストを起動する段階で共有VM枠を取得し、終了処理まで保持する。取得時に枠が埋まっていればRAMの実行枠を返し、待機列で順番を確保してから再実行する。ホストだけで足りる変更はVM枠を使わない。検査の失敗・結果不明・先端の移動はいずれも統合を止める。

`merge` と `merge-check --with-live` は、実ゲストの起動前に次のいずれかが確定した項目だけを警告として記録し、残りを検査する。

- 変更に対応した検査手順が未実装（`LIVE_VERIFICATION_PATH_MISSING`、`LIVE_KERNEL_ABI_PATH_UNSUPPORTED`、`LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED`）。
- 該当する自己構築イメージの登録がそのソース世代にない（`SELF_HOST_DEV_FOUNDER_NOT_REGISTERED`）。通常用と監督交代用は別に調べる。

実行した検査の失敗、登録済みデータの破損、証跡の欠落、タイムアウト、後処理の失敗は警告にできない。ホスト検査と必要な固定 VM 検査は従来どおり必須とする。すべての要求が合格または上記の未実施に対応する場合だけローカル統合を許可する。`live/development-cycle-live-requirements.json` の `unevaluated_requirements` に理由が残り、警告を含む回の `functional_acceptance_eligible` と `release_proof` はともに false のままになる。通常の `run`、strict、リリースの合格条件は変わらない。

統合先の CLI が新しい検査の選択肢に対応していない場合は、コミット済みの候補にある開発サイクルの CLI で `merge` を使う。`--candidate-checkout` に候補、`--destination-checkout` に統合先の作業場所を指定し、必要な検査の選択肢を渡す。統合先の順番待ちと対象の照合は同じように行う。
実ゲスト開始時の混雑で繰り返し待機に入る場合は `--reserve-guest-first` を指定できる。固定VMの境界検査後、実ゲストを含むサイクルの開始前に共有VM枠を最大2時間待ち、ホスト検査からゲストの終了処理まで枠を保持する。順番を待つ間はサイクル用のRAMを予約しない。
ここまでの検査が止めるのは、手元での統合だけである。GitHub の上での統合も止めるには、リポジトリの branch protection で
`ci.yml` の成功を必須にする（[リポジトリの設定](release-publication.md#リポジトリの設定)）。`ci.yml` が調べるのは一部だけなので、手元の
`merge-check` の代わりにはならない。

親 broker が保存する検証記録の通常上限は、ルートと manifest を含む1,024項目・512 MiB。
同じサイクル・ソースで複数の異なる必須ゲスト試験が完了し、live phase に記録した
SHA-256 が結果ファイルと一致する場合、通常枠を超える証跡を2,048項目・768 MiBまで保存できる。
1ファイル256 MiB、深さ64の制限は共通。署名済みの準備記録と manifest は使用した上限を記録する。

`kernel-source-inventory` は `kernel/src/`、`kernel/build.rs` とexact Kernel
source inventory基準に対する早期検査である。既存のexpanded source、macro
closure、backflowの厳密な検証器を実sourceへ適用する。Kernel検証器自身の変更でも
選択する。Cargo authority、production binary compile、host tests、完全な
boundary-policy、必要なlive gateは別途deferred/requiredとして保持する。
clock、syscall、hardwareやsurface-capture live受入をこのhost gateだけで検証済みにしない。

全xtask testと同条件の部分testが併存する場合、producerとbrokerの独立再構成は
canonicalな全体testへ統合する。元gate ID、command digest、対象path、invalidation
reasonを保持し、異なるpackage/target/features/options/thread条件は統合しない。
brokerは統合後のdeferred集合とinput digestを厳密照合し、単なる検査省略を拒否する。

freshな実行でも `--artifact-dir` は上記の固定rootを使う。実行ごとの出力は
その `generations/` に分離されるため、任意のrun名へrootを変更しない。
`lean-diagnostic-admission` はsingle-file/module/translationの診断launcherと
関連admission/runtime testのexact pathに対して、host admission検査64件だけを
実行する。予定件数・実行件数の一致、skipと
expected failureがないことを要求し、追加argv/test filterは拒否する。Lean実行、
全toolchainのhash走査、既存8系統とreplay3ケースのruntime corpusはこのgateに含めず、明示的なopt-in
診断として別に実施する。このgate単独でsandbox runtimeや証明を検証済みにしない。
5秒のgate見積は選択用の予算値であり、測定済みSLOではない。

依存付きの診断は `scripts/kagiroi_lean_module_diagnostic.py` にexact source
manifestとtoolchain inventoryのdigestを渡す。既存single-file launcherの
許可範囲は変えない。module sourceのhash、header、閉じたimport graphを検査し、
fresh private snapshot内で各moduleを順にコンパイルする。toolchain全体と
全入力はbatchの開始・終了時に検査する。各childに許可する書込みは自分の
object familyとログだけであり、依存package全体やambient cacheへの読取り、
network、fork、Lake、native plugin出力を許可しない。`module`形式は
`.olean/.olean.server/.olean.private/.ir`の4ファイル、従来形式は単一`.olean`を
必須とし、欠落・途中失敗・driftを成功にしない。必要な`include_str`入力は
manifest内のexact static dataとconsumerに限定する。コンパイル成功だけで
命題・公理・Rust対応・独立再検査が成立したとは扱わず、proofフラグはfalseを維持する。
Leanのメモリ検査の既定閾値は512MiB。実依存の同入力でmemory-limit failureを
確認した場合は`--memory-mib 1024`または`2048`で閾値を明示でき、実argvとreceiptに残す。
無制限値や任意上限は受け付けない。macOSではresident memoryを定期的に検査する
閾値であり、OSが強制するnative peak RSS上限ではない。

Lean launcher の `--mode replay` は `--input` / `--input-sha256` に加えて
`--producer-receipt` / `--producer-receipt-sha256` を要求する。入力は成功した
同一 source generation の `--mode check` が出力した `result.olean` と、その
同じ親にある `diagnostic.json` である。親が検証した exact bytes を fresh な
private snapshot へ複製し、pin 済み `leanchecker --fresh ReplayTarget` だけを
別プロセスで実行する。`LEAN_SYSROOT` は検証済み toolchain に固定し、ambient
helper spawn、network、object/source write、対象objectのsibling/IR読取りを許可しない。
入力・receipt・snapshot・toolchain は実行後にも再検証する。

これは同じ Lean kernel による宣言の再検査であり、独立した外部 verifier、命題の
期待値照合、許可公理の検査、Rust refinement ではない。公理を追加したモデルも
replay 自体は通るため、全 acceptance/proof フラグは false のままである。
実 runtime corpus は `--case replay` で正常定理・不正証明項・追加公理を区別する。
全 `Init` の fresh replay は既定30秒 CPU上限で停止した。上限を増やさず、対象に
必要な import を明示する。既存19定理モデルでは `prelude` の追加だけで本体を
維持して再検査できたが、性能比較や production 対応の完了とは扱わない。

## Kernel Native Check

Kernel / ABI / syscall 変更の最初の native 検査は次の正規 command とする。
`kagiroi_kernel` の host lib test は feature なしで compile でき、workspace の
`dead_code` / `unused_imports` deny のまま warning 0 でなければならない。
`host-registered-wait-contract` は waitset / timer wake / blocked-wait core の
実 API を host contract へ追加でつなぐ補助 feature であり、feature なし command の
代替にしない。sched の wait 系 core を変更した場合だけ2行目も実行する。

```bash
out/broker/bin/kagiroi-broker --scope kernel-lib-test --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package kagiroi_kernel --lib --tests --profile dev-fast
out/broker/bin/kagiroi-broker --scope kernel-lib-test-registered-wait --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package kagiroi_kernel --lib --profile dev-fast --features host-registered-wait-contract
```

host lib test は production binary を検査しない。両 arch の production compile は
`--bin kagiroi_kernel --features kernel-build` を明示した次の2 command で別に閉じる。

```bash
out/broker/bin/kagiroi-broker --scope kernel-check-aarch64 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target aarch64-unknown-none --profile dev-fast
out/broker/bin/kagiroi-broker --scope kernel-check-x86_64 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target x86_64-unknown-none --profile dev-fast
```

`kernel/src/**`（`kernel/src/arch/**` を含む）または `kernel/build.rs` の変更は、
attribute や空白だけでも
[Kernel Linux boundary inventory](../../../xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt)
の `expanded_source_set` digest と macro / builtin edge を変える。最終の
`check boundary-policy` や `cargo test --package xtask` で初めて drift を知らないよう、
source 編集直後に [開発中の検査](#development-checks) の
`check` を実行する。Kernel path の変更では
`kernel-source-inventory` gate が選ばれ、drift 時は
`KERNEL_SOURCE_INVENTORY_LEDGER_UPDATE_REQUIRED` で停止する。その場合は
[台帳を合わせる command](../../../CONTRIBUTING.md#カーネルを変えたとき)を使う。
書き直すのは、source から一意に決まる行だけである。Linux の方針に関わる呼び出しなど、人が判断して
書く行は変えず、名前を表示して nonzero で終わる。`--check` は台帳を変えずに古い行だけを表示する。
この command が内部で使う read-only observation は、次のように単独でも実行できる。

```bash
out/broker/bin/kagiroi-broker --scope kernel-inventory-observation --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package xtask --bin xtask kernel_boundary_v2_current_inventory_observation -- --ignored --nocapture > out/review/kernel-inventory-observation.log 2>&1
```

observation は `role=diagnostic_candidate`、`acceptance_eligible=false`、
`baseline_written=false` であり台帳を書かない。台帳の差分を読み、変更の理由をコミットに書いてから
boundary-policy を実行する。

## Gate Matrix
| Change type | Required gate | Extra evidence |
| --- | --- | --- |
| docs / AGENTS / runbook | common baseline と下記 docs gate set | generated index/matrix diff、[`docs audit`](documentation.md#fast-docs-audit) の報告、typed host-gate receipts |
| Kernel / ABI / syscall | common baseline と下記 boundary-policy gate。live を要する frontier 変更は DevelopmentCycleV1 の [Kernel / ABI 経路](autogenesis-xtask-cli.md#preflight--dev-loop) | Exokernel boundary explanation、`guarantee_scope` と保証しない範囲の記録 |
| libOS / runtime / service | common baseline | affected contract docs if behavior changed |
| DisplayOS / Wayland / DBus | common baseline、focused tests、必要時の presentable-surface/KLog2 contract audit | KLog2 episode, presentable-surface contract report, run-meta、serial.log diagnostic fallback only |
| RemoteOps / MCP | common baseline、docs checks、targeted RemoteOps verification | JSON-RPC error propagation evidence |
| broker / 開発スクリプト | common baseline と、impact manifest が選ぶ `build-orchestration`。開発中は利用先が分かる変更に対応する試験を選択 | `host-gate-*.json` の typed receipt |
| dependency hygiene | 下記 cargo-metadata gate と package-lock advisory audit（`npm audit --package-lock-only --audit-level=high`。ネット接続を使う） | locked metadata and npm advisory hygiene only、Linux proof の代替不可、`acceptance_eligible=false`、`release_proof=false` |
| release / tag | common baseline と `merge-check --exhaustive`。公開の手順は [公開の手順](release-publication.md) | release notes、version の差分 |
| rollback | targeted reproduction before rollback; post-revert gate for affected slice | incident evidence and reapply condition |

runbook / AGENTS / instruction 文書の変更では、docs gate set に加えて pure query
`out/broker/bin/kagiroi-broker --check-instructions` が exit 0 になることを gate とする。
runbook command scan は散文の命令文の判定で raw な gate 命令を検出し、doc-lint はこの検査を含まない。

docs / AGENTS / runbook の編集中は、目次の差分と doc-lint を並行して調べる
[`docs audit`](documentation.md#fast-docs-audit) を使える。tracked file を書かない
診断 observation（`acceptance_eligible=false`、`release_proof=false`）であり、
下記 gate set の代替ではない。

GitHub の `ci.yml` は、書式、runbook command scan、パッケージ、Web 版、導入スクリプト、doc-lint、ABI の
参照表だけを調べる（[GitHub Actions で動かす検査](github-actions-posture.md)）。boundary-policy、カーネルの
build、実ゲストの検査は含まないので、表の gate は手元で実行する。

表中の gate set は、次の各 command を独立 process として実行する。compound
operator で連結せず、各 terminal artifact を個別に確認する。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed
out/broker/bin/kagiroi-broker --scope doc-index --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- docgen doc-index
out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- check doc-lint
# boundary-policy は merge-check が毎回ホストで実行する。固定 VM gate（Contained boundary-policy）が要る変更は Development Checks に書いてある。
out/broker/bin/kagiroi-broker --scope cargo-metadata --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo metadata --locked --format-version 1 --no-deps
```

## Contained boundary-policy

macOS / arm64 の boundary-policy gate は、同じ source の固定 Linux checker を
Apple Containerization VM 内で実行する。generic native Cargo command の admission
を追加せず、`descendant-contained` と既存の native producer / closed reader を使う。

1. 変更済みファイルをコミットする。続いて [Common Baseline](#common-baseline) の
   正規 broker コマンドで2種類の metadata capture を取得する。
   capture は同じ source generation を要求する。host の PID / inode custody は
   preparation 時に検証し、VM へは metadata bytes と tool version をデータとして封印する。
2. canonical Swift producer、既存の boot / builder materialization、次の固定 workload
   producer を実行する。これらの診断成功だけで boundary gate を合格にしない。
3. 通常の boundary-policy コマンドを実行する。broker はこの checkout と世代の固定入力を照合し、同じ VM consumer に渡す。未使用の evidence root を要求する。
   全 build / test / VM は checkout の broker で実行する。

境界検査用の builder は固定 OCI input から生成する。専用の
`--boundary-policy-builder-input` は ext4 の UUID と inode 時刻を正規化し、
画像の SHA-256 `6da589d4dcdc2f2fcda2dc2b989d4f3699fafbd8cab84bb6c6a69ea94b272793`
を照合してから `boundary-policy-builder-input.json` を公開する。
固定 VM 入口は `out/run/containerization-boundary-policy-builder-input-v1` とこの record を要求する。
失敗 capture root と receipt は保持し、次の source generation の fresh root で検証する。

```bash
out/broker/bin/kagiroi-broker --scope boundary-policy-swift-producer --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- /usr/bin/swift build --package-path tools/mac_vz_execution_domain/containerization_controller --scratch-path out/swiftpm/containerization-controller-v1 --build-tests --disable-automatic-resolution --build-system swiftbuild
out/broker/bin/kagiroi-broker --scope boundary-policy-boot-input --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- "$PWD/out/swiftpm/containerization-controller-v1/out/Products/Debug/kagiroi-containerization-boot-input-diagnostic" "$PWD/out/run/containerization-boot-input-materialization-v1"
out/broker/bin/kagiroi-broker --scope boundary-policy-builder-input --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- "$PWD/out/swiftpm/containerization-controller-v1/out/Products/Debug/kagiroi-containerization-boot-input-diagnostic" --boundary-policy-builder-input "$PWD/out/run/containerization-boundary-policy-builder-input-v1"
out/broker/bin/kagiroi-broker --scope boundary-policy-workload-producer --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- boundary-policy-prepare
out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
```

workload は `out/run/boundary_policy-workload-input-v1-<source hex>`。入力 archive は
読み取り専用 mount、展開先は VM 内の private directory とする。checker の前後で
file set / digest を照合し、展開先を回収する。固定 command の deadline は300秒、
controller の process wait は420秒、外側 broker は900秒であり、timeout は失敗である。

broker の native reader が `boundary_policy-capture.json` と worker report を
同一 request / run / source / worker / manifest digest に結合する。検査件数0、
失敗を含む report、source drift、既存 evidence の流用、VM stop / process reap /
workspace cleanup の欠落は拒否する。`ContainedBoundaryPolicyCheckV1` が `passed`
であることと native closed reader の成功を gate の証跡とし、host stdout は使わない。
これは静的な境界検査であり、Kagiroi の実ゲスト受入や release の代替ではない。
`acceptance_eligible=false`, `release_proof=false`, `direct_merge=false` を保持する。

実装根拠と rollback は [固定 VM 入口計画](../../plans/boundary-policy-contained-entry-20261113.md)
を参照する。substrate が利用不能なら typed blocked で停止し、別 class へ降格しない。

## Resident Intelligence Gates

resident-intelligence-docs gate:

```bash
out/broker/bin/kagiroi-broker --scope doc-index --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- docgen doc-index
out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- check doc-lint
# boundary-policy は merge-check が毎回ホストで実行する。固定 VM gate（Contained boundary-policy）が要る変更は Development Checks に書いてある。
```

The release gate must check artifact hashes, acceptance matrix coverage, and
negative corpus results. Trust, preference, memory, screenshot, self-report, LLM
output, and generated tool output are never proof by themselves.

## Runtime Evidence Checks
Prefer structured evidence before serial logs. For Wayland / presentable-surface closure, KLog2 and Contract VM output are primary.

Primary presentable-surface audit:

```bash
out/broker/bin/kagiroi-broker --scope presentable-surface-audit --execution-class descendant-contained -- cargo run --package xtask -- logs audit \
  --input <episode-or-klog> \
  --gate wayland.presentable_surface.v1 \
  --json \
  --strict \
  --out out/review/presentable-surface-audit-current.json
```

Low-level KLog2 debugging:

```bash
out/broker/bin/kagiroi-broker --scope klog2-explain --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- logs explain \
  --input <episode-or-klog> \
  --gate wayland.presentable_surface.v1 \
  --json-out out/review/presentable-surface-explain-current.json
out/broker/bin/kagiroi-broker --scope logs-render --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- logs render --input <episode-or-klog>
out/broker/bin/kagiroi-broker --scope logs-query --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- logs query --input <episode-or-klog> --where 'event=PresentableSurfaceReady'
```

Diagnostic fallback only:

```bash
rg -n "WindowReady|B7|XDGTRACE" serial.log
rg -n "PANIC|ERROR|PAGE FAULT|failed" out/logs serial.log
rg -n "\\[BOOTCHK\\]\\[ERROR\\]|ring corrupt|dma|DMA|mismatch|inconsist" out/logs serial.log
```

serial.log grep is a supporting diagnostic observation only. It is not Wayland / presentable-surface / RemoteOps closure proof.
Serial/text-log diagnostic artifacts and CI summaries must explicitly carry `role=diagnostic_fallback`, `acceptance_eligible=false`, and `release_proof=false`; outputs without that posture are not release or acceptance evidence.

## Wayland / Presentable Surface Posture
- `build-all` / `test` success is not presentable-surface proof.
- timeout-only QEMU run is a blocked attempt, not a pass.
- final ACCEPT requires `wayland.presentable_surface.v1` contract pass from KLog2 / Contract VM.
- legacy B7 / WindowReady / serial-only evidence is compatibility diagnostic only.
- Use current run's KLog2 episode, presentable-surface structured report, and run-meta.json.
- Use serial.log only when structured artifacts are missing or invalid.
- stale `Actions.List` replies and fallback-seeded actions are not semantic proof.

Recommended audit command:

```bash
out/broker/bin/kagiroi-broker --scope presentable-surface-audit --execution-class descendant-contained -- cargo run --package xtask -- logs audit \
  --input <episode-or-klog> \
  --gate wayland.presentable_surface.v1 \
  --json \
  --strict \
  --out out/review/presentable-surface-audit-current.json
```

## Done Report
Every completion report must include:
- changed files
- commands run
- pass/fail result
- artifact paths when available
- hotload used: yes/no
- if no, reason: kernel/ABI/boot/xtask/release-acceptance/non-supported-service/etc.
- hotload manifest path when used
- known residual risk or `なし`

### Fixed hello retirement debugger workload

For an exact Kernel source breakpoint investigating embedded hello retirement,
`hello_process_probe: true` in the GDB capture JSON selects the internal fixed
`route 0` / `spawn observe` autoscript. No caller autoscript, interactive stdin,
network, auth or extra QMP command is admitted. Other capture submodes and delayed
breakpoints cannot be combined with this selector. The existing explicit guest
budget, source/ELF binding, observer deadline, owned cleanup and diagnostic-only
posture remain required. The autoscript triggers the failure; its serial ACK is
not live acceptance or retirement evidence.

### Fixed Hello Hotload transaction debugger

The native `--initial-export-hello-hotload-capsule` diagnostic may combine its existing
300-second fixed workload with `--qemu-gdb-capture`. Its JSON must explicitly
set `hello_hotload_transaction_probe: true`; other GDB submodes, delayed breakpoints,
caller scripts, network and authority inputs remain rejected. Use the same
fixed hello-hotload build profile and prebuilt `xtask --no-build` entry. The ordinary GDB
entry still rejects `--no-build`, and surface-capture/hello capture cannot use this mode.

The exact-load owner verifies QEMU and loaded bytes while the guest is paused,
then LLDB installs the source/digest-bound breakpoint before continuing it.
The retained collector performs the real capsule delivery and all ArtifactStream
ACKs. Debugger setup consumes the original budget; hello-hotload stage deadlines do not
change. The same QEMU owner drives worker termination and joins the collector
before RAM reclaim. All output remains diagnostic, including any complete
transaction observed with the debugger attached. Formal hello-hotload acceptance requires
the separate fresh contained workload without a debugger.

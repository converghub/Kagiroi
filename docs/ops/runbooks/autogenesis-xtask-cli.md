---
doc_id: OPS-RUNBOOK-AUTOGENESIS-XTASK-CLI
type: runbook
status: active
owner:
  - xtask
  - proof
  - release
version: v3
source_of_truth: docs/ops/runbooks/autogenesis-xtask-cli.md
applies_to:
  - docs/goal.md
  - xtask/src/cmd/autogenesis/cli.rs
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending-v3-autogenesis-spec-pack-integration
  ci_job: pending-doc-governance
replaced_by: null
generated_from: kagiroi_v3_autogenesis_reactor_spec_pack.zip:commands/xtask_autogenesis_cli.md
---

# xtask Autogenesis CLI Specification

ここに示す `cargo run` は論理CLI形である。通常のローカル診断は
`out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed`
の形で実行する。release / strict / governed conversion は同じ位置へ
`--execution-class descendant-contained` を明示し、前者への downgrade は行わない。
いずれも broker owner だけが singleflight guard を取得する。

## Canonical Development Cycle

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- \
  cargo run --package xtask -- dev --changed
```

`dev --changed` はGoalCurrent、source generation、impact、preflight、typed gate
plan、必要時だけのlive、review decision、cleanup receiptを同じcycle IDへ束ねる。
`--plan-only` は実行成功ではなくplan artifact、`--no-live` はlive-required変更で
typed blockedになる。orphan target resourceは既定dry-runであり、明示的に
`--apply-owned-orphan-cleanup` を付けてもowner manifest、run ID、PID、session
digest、resource digest、exact pathが一致し、PIDが死んでいるものだけを削除する。
orphan走査は`out/`直下のtool-owned subtree（`cargo`、`cargo-recovery-orchestrator`、
`toolchains`、`swiftpm`、`cache`、`broker`）を辿らず、reportの
`skipped_tool_owned_roots`へ記録する。target resourceのproducerはこれらの配下の
pathを、作成や子processの開始より前に`TARGET_RESOURCE_TOOL_OWNED_OUT_ROOT_REJECTED`で拒否する。
local cycleはGitHub Actionsに依存せず、すべてのartifactは`release_proof=false`である。

## Top-Level Commands

```text
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis goal-current
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis preflight
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis dev-loop
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis target start
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis target stop
```

## Common Args

```text
--artifact-dir <DIR>
--out <PATH>
--profile <PROFILE>
--scenario <SCENARIO>
--goal <PATH>
--strict
```

## preflight / dev-loop

`preflight` checks whether the current workspace can use the fast path:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis preflight \
  --mode fast-interactive \
  --artifact-dir out/reactor/preflight
```

It writes `autogenesis-preflight.json`. The verdict is `ready`, `degraded`, or
`blocked`.
`degraded` means the command may continue only with diagnostic-only pieces.
`blocked` means a dev loop must not proceed as proof.

Authenticated transport uses only an externally provisioned absolute,
current-user-owned, non-symlink token file with permission exactly `0600`.
The broker validates and flight-binds it, completes an authority-free build,
then projects an unlinked read-only FD only to the allowlisted exact runtime
consumer. Singleflight and compiler-side processes do not inherit it;
Autogenesis never recovers or copies authority from serial, target/session
JSON, or run artifacts.

`dev-loop` runs one live check on a QEMU target:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 2700 -- cargo run --package xtask -- autogenesis dev-loop \
  --ensure-target \
  --baseline dawn-ready \
  --hotload changed \
  --hotload-require-guest-receipt \
  --hotload-service hello_world \
  --artifact-dir out/reactor/hello-live
```

The loop starts the target, checks its health and its baseline snapshot,
restores that baseline, runs the live check of the scenario, and stops the
target. It accepts only what the guest itself recorded in this run; without
`--hotload changed --hotload-require-guest-receipt` it stays blocked with
`DEV_LOOP_GUEST_RECEIPT_REQUIRED`.

The live path follows the change's impact. Inside a DevelopmentCycleV1 cycle,
`dev-loop` recomputes the cycle's own impact report from its base and requires
the same changed-path set; outside a cycle `--hotload-service` names the path:

| Impact | Live path | Closes on |
| --- | --- | --- |
| `hello_world` | hello hotload | baseline → candidate → restored phases and the DiagnosticsOS `HelloHotloadDiagnosticsReceipt`, read from KLog2 through XChan2 (host ACK, guest cursor), then a second restored attempt |
| Dawn shared-page ABI and Wayland probe | fixed PCI VirGL guest and normal target | the sealed kernel contains the compiled probe, the acknowledged window and cursor DMA records match the window readback, the Contract VM passes on the same chunks, and the normal target emits its Dawn boot record and restores |
| DisplayOS | current-source boot | the presentable-surface window audited by the Contract VM (`wayland.presentable_surface.v1`), then a second restored attempt |
| Self-host kernel input builder or guest image packer | verified guest-built image | the completed founder Task matches this checkout, the guest source-tree digest matches the current packaged sources, the exact candidate boots twice for StorageOS write/readback, and the development target restores |
| persistent target / dev-loop / QMP controllers | target lifecycle | the start receipt and a restored attempt's two-chunk window |
| broad libOS / application rules (`libos-runtime`, `guest-application`) | none | typed blocked `LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING`, with the guest linkage derivation recorded |
| shared LibOS runtime (`libos-common`), alone or with the controllers above in its scenario | shared LibOS runtime | the start receipt, then the hello hotload trip above (its DiagnosticsOS receipt crosses the shared DiagnosticsOS → DisplayOS channel) and its restored attempt; `guarantee_scope`: "the shared IPC / Diagnostics path works in the guest built from this source generation" |
| frontier Kernel / ABI (`kernel-source`, `kernel`, `abi`, and the exact Kernel rules the storage image executes: the six registered-wait sources and `kernel-codegen-source` for `kernel/build.rs`) not taken by a narrower row, alone or with `libos-common`, the LinuxCompat API (`libraryOS/linux_compat/`) and the controllers above | current-source storage image and hello target | this cycle's x86_64 production compile and Kernel host test receipts, plus the registered-wait contract test receipt when a registered-wait source changed; the storage image's start receipt and, for LinuxCompat, its placement bound to the booted Kernel; StorageOS save and readback across a reboot of the same bytes and a restored attempt; the storage target is stopped (one live target root at a time); then a separately built hello target of the same source runs the shared LibOS trip, restores and is stopped. `guarantee_scope` lists what boot, readback and the trip execute; individual Kernel mechanisms and x86_64 behavior are recorded as not guaranteed. x86_64 or Wasm sources and other rules stay typed blocked `LIVE_KERNEL_ABI_PATH_UNSUPPORTED` with the paths named |
| the row above together with the Linux process library (`libraryOS/linux_libos/`) or the package mount it runs from (`libraryOS/ioos/src/pkg_mount*`, `pkg_store*`, `libraryOS/vfs/src/backend.rs`) | the row above, plus an independent desktop image | the storage image's embedded consumer of each changed package; and the [Linux ARM64 conditions](../../../apps/abi_resolver/live_witness.py): before any target starts, the ordinary desktop image is rebuilt from this source, and the same probe programs run on Linux and on that image (95 standard conditions without rules, with empty rules and with every rule, and 49 high descriptor number conditions). Every condition must give Linux's answer, except fourteen that must be cleanly refused without rules (three of POSIX timers, one of semaphore totals and ten of a pipe opened by its number's name), and one concurrent offset query that Linux itself may fail by timing: the guest is then held to the fixed ordered answer, counted apart from the matches. The Rust controller reads the broker records of the build and of each boot from the broker's own directory, and re-reads the saved journals without a boot. One witness closes one requirement of one cycle; a missing, stale or different one is `LINUX_ABI_WITNESS_INVALID`. Arbitrary applications, network traffic and what is refused without rules are recorded as not guaranteed |
| anything else that needs live (including `libos-common` with other rules) | none | typed blocked `LIVE_VERIFICATION_PATH_MISSING`, with the uncovered rules or paths in `failure_detail` |

Inside a cycle every live requirement is selected once before any target
starts, and `development-cycle-live-requirements.json` keeps one
`requirement_evaluations` row per requirement. A requirement whose
preselection no target could change (no path covers it) is not started and is
recorded as `not_started_no_live_path` with its reason; the next requirement is
still evaluated. A rejected operation, a source change or an unknown effect
still stops the loop, and each remaining requirement is recorded as
`not_evaluated_after_stop` with its preselection. An unexecuted requirement is
never accepted.

For [local merge verification](workflow-gates.md#development-checks),
the launcher requests `--local-merge-warnings` with the merge inventory and
target provisioning. A missing founder registration for this generation
can also be identified before starting a target. The report records it as
`not_started_founder_unregistered`. Only that case and the explicit
`not_started_no_live_path` cases can yield `DevelopmentCycleMergeWithWarnings`.
All runnable scenarios still run until a failure. The live receipt and the
functional cycle remain ineligible for acceptance. No warning applies to a
failed operation, normal development, strict verification or release.

Guest linkage is derived, not listed, and recorded; it never closes a
requirement. The roots are the packages whose build output ends up in a guest
image (`build::guest_image_root_packages`, the constants the build commands
use), including the Wasm scheduling policy (`wasm_policy_sched`) that
DisplayOS embeds with `kwasm-policy`; the closure is `cargo metadata
--all-features --locked --offline` over normal and build dependencies for every
platform; the guest builds' top-level dep-info files under the Cargo target
directory add files a guest compile read. Those files are not bound to the
binaries the image used (target, features, profile, bytes): a library's file,
an empty or partial file, a missing consumer's file or another profile's file
cannot be told apart from the production binary's complete one. The set of
guest binaries a change reaches (`guest_binaries_known_to_link_change`) is
therefore a lower bound (`consumer_set_complete=false`,
`producer_binding=absent`), and every package-scoped requirement stays typed
blocked with `LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING` until a producer
binding exists. An unattributed path, a missing root or an unreadable graph
has its own typed reason; a dep-info file that cannot be read is recorded in
`guest_build_dep_info_errors`. The derivation
(`kagiroi.autogenesis.guest_linkage_derivation.v1`) is written into
`dev-loop-live-selection.json` and the verification record.

For a Dawn shared-page change, set `KAGIROI_DAWN_LIVE_STORAGE_LIMIT_BYTES` to
the approved checkout budget when invoking the development CLI. On macOS
arm64, `run --ensure-target` builds and seals the fixed VirGL workload and
runs it under guest supervision before acquiring the normal persistent target.
The cycle consumes the fixed flight once. Each guest has its own kernel and
process identity. The verifier reads only acknowledged chunks for the fixed
guest's presentable-surface verdict. The resulting receipt covers local
development. Both raw captures retain their diagnostic flags.

For the self-host input builder and image packer, register the current checkout’s
completed original founder when first testing the image. Supply the founder
Task, its build directory under this checkout’s `out/`, and a fresh trial
directory. On a shared Mac, use the guest-slot wrapper described in the
[QEMU input runbook](qemu-input-runbook.md). Later development gates reopen the Task, check the build journal
against the current source tree, and boot the exact image on a fresh disk.

```sh
out/broker/bin/kagiroi-broker --scope self-host-founder-trial \
  --execution-class authority-free-local-diagnostic \
  --timeout-secs 1800 -- out/cargo/debug/xtask --arch aarch64 guest-image-trial \
  --task "$founder_task" --build-dir "$founder_build_dir" \
  --artifact-dir "$fresh_trial_dir" --register-for-dev-loop
```

Every path runs on a fresh attempt restored from the pre-boot baseline (see
`target start`). The hello path sends the target the one command the hello
window defines (`spawn hotload-hello <request digest>`) through the run-owned
serial input; the request binds the source generation, run, attempt, capsule,
manifest, candidate image and baseline image, and every one of them must match
the decoded guest records. A target built without the `hello-hotload` feature on
DisplayOS and the orchestrator is refused before the attempt starts. The first two ArtifactStream
chunks alone never close a change's verification.

`dev-loop-live-verification.json`
(`kagiroi.autogenesis.dev_loop_live_verification.v1`) separates the two kinds
of result: `acceptance_eligible` is the local development verdict
(`verification_scope=local_development_fast_path`,
`evidence_authority=local_verification_only`), while the raw guest records keep
`raw_evidence_acceptance_eligible=false`, `strict_acceptance=false` and
`release_proof=false`. No raw receipt, window report or broker artifact flag is
rewritten. The external `--hotload-guest-receipt` input and the
`diagnosticsos.dev_hotload.apply` lane were removed; that producer never
existed.

The verdict speaks only for the source the target was built from. `target
start` records `build_source_generation` before it builds (the cycle's
`KAGIROI_SOURCE_GENERATION` inside a DevelopmentCycleV1 live phase, otherwise
the broker's workspace generation), and the live check refuses a target whose
generation differs from the current one (`LIVE_TARGET_SOURCE_GENERATION_MISMATCH`),
for example an existing `--target` started before the latest edit.

The baseline is the snapshot that `target start` takes before the first guest
instruction. A missing or refused snapshot blocks the loop with a typed reason.

It writes `dev-loop-target-health.json`, `dev-loop-baseline-report.json`,
`autogenesis-impact-report.json`, `dev-loop-baseline-restore-receipt.json`,
`dev-loop-live-selection.json`, `dev-loop-live-verification.json`,
`dev-loop-ensured-target-stop.json`, `dev-loop-closeout.json`, and
`artifact-hashes.json`. `dev-loop-closeout.json` holds the verdict that the
development cycle reads.

`dev-loop` is not release proof. A missing target or baseline, serial text,
screenshots, host stdout, and an agent's own report never count as acceptance.

For `hello_world`, `dev-loop-live-verification.json` accepts only when the
decoded guest records bind the same source generation, run, attempt, capsule,
manifest and images, and a restored attempt follows. The guest records are
written to `hello-hotload-guest-receipt.json` in the attempt directory. Host-only
echoes, screenshots, serial grep, and mismatched service receipts stay
diagnostic-only.

## impact

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis impact \
  --base HEAD~1 \
  --artifact-dir out/reactor/impact \
  --strict
```

`autogenesis impact` is the standalone classifier. It writes
`autogenesis-impact-report.json`, `scenario-selection-report.json`,
`minimal-verification-plan.json`, `baseline-invalidation-from-impact.json`, and
`artifact-hashes.json`. The report classifies changed paths into scenario and
baseline effects: docs-only changes remain light and do not trigger full QEMU,
DisplayOS changes select `hotload-displayos-dawn`; NetworkOS and XChan2 changes
select `xchan2-artifact-stream`. The `steps` field in the minimal plan lists the
phases covered by the development cycle. The gate plan determines the checks to
run. Preflight and live verification can be marked `not_required` when the
change does not need them. Release verification requires separate evidence.

## gate-plan

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis gate-plan \
  --base HEAD \
  --artifact-dir out/reactor/gate-plan
```

`autogenesis gate-plan` writes `autogenesis-gate-plan.json`,
`gate-timing-report.json`, and `artifact-hashes.json`. The plan is preflight
first, maps changed paths to the minimal invalidated gates, records cache/reuse
decisions, invalidation reasons, failure buckets, deterministic elapsed-time
estimates, and the strict release gates still required after the fast path. It
includes untracked paths from `git status --short --untracked-files=normal` so a
new source file cannot be omitted from the changed-path map.

To rerun only invalidated gates from the same plan surface:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis gate-plan \
  --base HEAD \
  --artifact-dir out/reactor/gate-plan \
  --run-invalidated
```

The timing report remains speed evidence only. It is always
`release_proof=false`; release closure still requires the standard strict gates
and governed release artifacts.

## target fast path

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis target start \
  --profile qemu-aarch64-virt \
  --snapshot-backend qmp-snapshot-job \
  --artifact-dir out/reactor/live-target
```

These commands start, stop and reclaim the QEMU target that the live check runs
on; `dev-loop --ensure-target` and the cycle's live phase use the same code. A
target is not release proof. `target start` builds the Kernel, starts QEMU in
its own process group, records the QMP endpoint, connects the ArtifactStream
reader described below, and takes the `baseline` snapshot through a QMP
snapshot job. Screenshots and serial output are diagnostics. `target stop`
reconnects to the recorded QMP endpoint and removes the RAM and vmstate files
the target owned.

`target start` launches QEMU paused. Before the first `cont`, the owner compares
the strict-checked raw Kernel projection with the bytes in its own
`host-mappable-ram.mem` backend and resolves the initial-export anchor from the
same Kernel ELF. After `cont`, the shared retained-RAM reader reads the first two
DisplayOS ArtifactStream chunks. Each chunk must be durable and host ACKed, and
the guest ACK cursor must advance afterwards. `artifact_stream.guest_receipt`
binds that reader report to the run ID, the QEMU PID and start identity, the QMP
and serial endpoint, the Kernel ELF digest and the host RAM generation. The fast
path re-verifies the receipt against the session; `guest_receipt_verified` alone
is not enough. A load mismatch fails the start with a typed reason. A missing or
invalid window leaves the target unverified, and the start cleans it up. The
receipt only admits the fast path: `acceptance_eligible=false` and
`release_proof=false` stay unchanged. Under the native broker class the QEMU
process lives only for the flight that started it, so a target is reused within
one flight, such as a DevelopmentCycleV1 live phase. A target that
`dev-loop --ensure-target` started is stopped through its owner manifest when
that run ends.

The baseline snapshot is taken at that pre-boot point: right after the paused
Kernel load matches and the host RAM generation is written, and before the
first `cont`. `baseline_point=kernel_loaded_pre_boot` and
`snapshot_taken_before_cont=true` record it in the session and the baseline
receipt. Each live attempt restores this snapshot without resuming, checks that
the guest is paused at the pre-boot point, re-verifies the Kernel load against
the session's digests and the paused RAM, re-reads the host RAM generation
record, builds a fresh reader custody, and only then resumes. The attempt gets a new `attempt_id` under
`attempts/<seq>-<id>/`; a reader report, ACK or guest receipt from an earlier
attempt does not verify against it.

The target's primary serial is an exact socketpair owned by the run that
started QEMU. Its output is drained into `target-serial.log`, which stays a
diagnostic file. Only that run can write to it, in bounded writes, and only the
commands a live window defines (the hello window's `spawn hotload-hello`).
`serial_input` in the session records the contract and the endpoint digest.

A target this process spawned is observed through its retained child handle,
so an exited QEMU is reaped instead of looking live. `preflight` re-verifies
the start receipt and observes the process; the stored
`guest_receipt_verified` and `persistent_process_live` flags alone do not make a
target ready.

When a run fails after its target has died (for example when the broker ended
the flight), `target stop` cannot reconnect. Reclaim the target's owned RAM and
vmstate instead:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 300 -- cargo run --package xtask -- autogenesis target reclaim \
  --target out/reactor/live-target/target-session.json \
  --artifact-dir out/reactor/live-target/reclaim
```

Reclaim refuses a live owner process, a missing PID, an owner manifest whose
run, PID, session digest and identity, owner root or resource identities do not
match exactly, and a manifest copied to another directory. On success the owner
manifest moves to the terminal `owner_state=reclaimed` in place, so its file
identity is unchanged; running reclaim again re-checks that the resources are
gone and changes nothing. `dev-loop --ensure-target` reclaims this way on its
own whenever the target it started is already gone: when the target exited
during the live check, the ensured stop counts as complete only after the
reclaim is accepted, and a failing run that can no longer stop its target
reclaims it too. Size limits and owner checks are not relaxed.

`target start` writes `target-session.json`, `target-resource-owner.json`,
`baseline-snapshot-receipt.json` and the three logs; `target stop` writes
`target-closeout.json`.

If `target start` fails before a live QMP session is attached, inspect the
typed artifacts first. `target-session.json` and
`baseline-snapshot-receipt.json` distinguish local substrate failures such as
`PERSISTENT_TARGET_START_FAILED`, `QMP_CONNECT_FAILED`, and
`BASELINE_SNAPSHOT_JOB_NOT_EXECUTED`. Keep these as
fast-path diagnostics with `release_proof=false`.

When failure is caused by host disk pressure, free generated build cache rather
than source or reviewed proof artifacts. In this workspace,
`out/cargo/debug` is a rebuildable Cargo cache; removing it restored enough
space for another target attempt without deleting source files:

```bash
df -h .
du -sh out/cargo out/reactor gen/kex
rm -rf out/cargo/debug
df -h .
```

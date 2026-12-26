---
doc_id: OPS-RUNBOOK-SCHED-PROGRESS-DEBUGGING
type: runbook
status: active
owner:
  - displayos
  - kernel
  - linux_compat
version: 2026-05
source_of_truth: docs
applies_to:
  - libraryOS/displayos/src/runtime/progress.rs
  - libraryOS/displayos/src/runtime/tasks/wayland_runtime/**
  - kernel/src/arch/*/syscall/**
related_tests:
  - kernel/src/sched/handoff.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-sched-progress-refresh-2026-05-05
replaced_by: null
generated_from: null
---
# Scheduler Progress Debugging

## Trigger
- B7 stalls after `runtime_count=1`.
- Wayland bootstrap stops before surfaces/toplevels.
- Storage or Network progress appears to depend on stale handoff state.

## First Checks
1. Confirm DisplayOS uses `runtime::progress`, not `runtime::sched_handoff`.
2. Confirm Wayland identity normalization and dispatch do not call procfs helpers.
3. Confirm async submit paths do not call `sched_handoff_to`.
4. Confirm any remaining direct handoff is in an allowlisted blocking helper, not a submit-only path.

## Handoff Metrics
- Scheduler perf output must report `handoff_calls=` and related handoff counters, not legacy `run_for_calls=` names.
- Active serial logs must use `[SCHED][HANDOFF]` for scheduler mechanism and `[SCHED][PROGRESS]` for ProgressEngine outcomes.
- If a stale-continuation suspicion appears, inspect lease fields in this order: source pid, target pid, generation, budget, return policy, then abort reason.
- Expected abort classifications include switch failure, target mismatch, blocking syscall boundary, source dead, budget expiry, and manual abort.
- Fast grep: `rg "handoff_calls|\\[SCHED\\]\\[HANDOFF\\]|\\[SCHED\\]\\[PROGRESS\\]|handoff_eagain_waitset" out/logs`.

## Waitset And Blocking Progress Metrics
- Async submit paths are enqueue/doorbell/ready-hint only.
- Blocking wait helpers own waitset observation and bounded handoff escalation.
- For Storage, inspect `cooperative_wait_for_storage` instead of submit helpers.
- For NetworkOS, inspect `idle_wait` (event-only on IPC_STOR; the only deadline is `RESPONSE_RETRY_MS` while a response is held) and `hand_off_to_client` in `libraryOS/networkos/src/arch/common.rs` instead of nonblocking send paths.
- For Orchestrator spawn, inspect the blocking kick/call path, not `ipc_submit_spawn_request`.
- Fast grep: `rg "IPC_STOR|waitset|cooperate\\(|cooperate_nohang\\(|hand_off_to_client|cooperative_wait_for_storage" libraryOS out/logs`.
- If waitset metrics are present without an enclosing blocking helper, treat it as an async-submit boundary violation.

## RUNFOR Reintroduction Check
- Run `rg "\\[RUNFOR\\]|RUNFOR_|RunFor|runfor_|run_for::|process::run_for\\(|sys_exo_run_for\\(|SYS_EXO_RUN_FOR" abi/src apps kernel/src libraryOS tools xtask/src`.
- Allowed hits are deprecated ABI/API compatibility wrappers, migration docs and historical `docs/archive` content.
- Active implementation file names must stay on `*_handoff.rs`, `progress.rs`, and `service_kick.rs`; `runtime/run_for.rs` must remain absent.
- Any active `[RUNFOR]` log tag is a boundary regression.
- The primary migration is considered complete only if the active-source grep has no policy/log/primary API hits.

## Boundary Inventory
- Progress: active DisplayOS policy should use `request_progress` or `service_kick`; generic `ProgressAction::Handoff` is limited to the progress engine and explicit transitional allowlist.
- Identity: `libos_common::process_identity` / `linux_compat::process_registry` are proc-stats-backed facades. `/proc` is compatibility output only.
- Orchestrator IPC: `ipc_submit_spawn_request` is enqueue-only; blocking callers wait on the response doorbell plus `TIMER0` without a scheduler handoff helper.
- Storage IPC: submit helpers stay handoff-free; `cooperative_wait_for_storage` owns blocking queue/completion wait assistance.

## Process Identity And Procfs Boundary
- DisplayOS hot paths must use `libos_common::process_identity` or semantic runtime progress state.
- `/proc/<pid>/status`, `/proc/<pid>/cmdline`, and `/proc/<pid>/environ` are compatibility views, not identity truth.
- Wayland hot path must not call helpers containing `/proc/`, `procfs_read`, `proc_status`, or `open_readonly`.
- Current LinuxProcessRegistry V1 is a proc-stats facade. Do not document it as a full exec-image or exit-lifecycle registry until those APIs exist.
- If procfs appears in Wayland bootstrap evidence, first classify it as a boundary regression. Do not compensate by adding kernel policy or increasing handoff budgets.

## Live Evidence
Use the standard QEMU run and reliability probe when changing runtime behavior.

```bash
KAGIROI_QEMU_INPUT_DISPLAY=video0 \
KAGIROI_QEMU_ACCEL=hvf \
KAGIROI_VIRTIO_POINTER=mouse \
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- \
  --arch aarch64 run \
  --virtio-input \
  --with-net \
  --virtio-blk virtio_test.img \
  --hostfwd-udp 11000 \
  --timeout 420 \
  --summary
```

## Failure Classification
- `runtime_count=0`: spawn/import/runtime publication is still blocked.
- `runtime_count=1` with `/proc/<pid>/status` read in Wayland bootstrap: process identity boundary regression.
- `runtime_count=1` with no Wayland protocol progress: inspect Wayland decode/dispatch counters.
- Storage mount regression: inspect StorageOS progress requests and stale progress slots before Wayland policy.

## Rollback
- Revert the smallest commit that introduced the regression.
- Do not use `git reset --hard`.
- Treat timeout evidence as blocked, not pass.

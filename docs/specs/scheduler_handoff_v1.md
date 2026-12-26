---
doc_id: SPEC-SCHEDULER-HANDOFF-V1
type: spec
status: active
owner:
  - kernel
  - abi
version: v1
source_of_truth: docs
applies_to:
  - abi/src/syscall.rs
  - kernel/src/arch/*/syscall/**
  - kernel/src/sched/**
  - libraryOS/kagiroi_rt/src/process.rs
related_tests:
  - kernel/src/sched/handoff.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-sched-progress-refresh-2026-05-05
replaced_by: null
generated_from: null
---
# Scheduler Handoff V1

## Purpose
- Scheduler handoff is a kernel mechanism for bounded execution transfer to a target pid.
- It is not a service progress API, IPC continuation API, or Wayland/DBus policy hook.

## ABI Contract
- `SYS_EXO_RUN_FOR` remains syscall number `530` as the deprecated ABI name.
- `SYS_EXO_SCHED_HANDOFF` is the stable migration alias for the same syscall number.
- Runtime callers should use `sched_handoff_to(pid, budget)`.
- `run_for(pid, quantum)` is a deprecated compatibility wrapper only.

## Kernel Contract
- Kernel state must describe source pid, target pid, generation, budget, and return policy.
- Nested active handoff must fail explicitly instead of overwriting continuation state.
- Stale resume state must be cleared on switch failure, target mismatch, blocking syscall boundary, source death, manual abort, and timer expiry.
- Kernel logs must use `[SCHED][HANDOFF]` or `[SCHED][PROGRESS]`; `[RUNFOR]` tags are compatibility debt and are blocked outside explicit boundary tests.

## Forbidden Usage
- Kernel must not encode Wayland, DBus, GTK, storage bootstrap, or RemoteOps policy.
- Upper policy layers must not call raw handoff when a typed progress request or service kick can express intent.

## Current Migration State
- RUNFOR primary migration is complete for active implementation and logs.
- `SYS_EXO_SCHED_HANDOFF` is wired as the primary alias.
- `kagiroi_rt::process::sched_handoff_to` is the primary runtime wrapper.
- aarch64 and x86_64 syscall entry points use `sys_exo_sched_handoff`; old `sys_exo_run_for` names remain as deprecated wrappers only.
- `HandoffLease` owns the active handoff slot; resume tokens and ready-continuation slots live in the handoff substrate.

## HandoffLease Coverage
- `HandoffLease` records `source_pid`, `target_pid`, `generation`, `budget`, and `return_policy`.
- Unit coverage fixes stale-continuation behavior for nested handoff, switch failure abort, target mismatch, blocking syscall boundary, source-dead resume clearing, budget expiry, manual abort, and resume generation mismatch.
- `HandoffAbortReason` is diagnostic mechanism state only. It must not encode Wayland, DBus, GTK, Storage, or RemoteOps policy.
- Host-side `cargo test -p kagiroi_kernel --bin kagiroi_kernel handoff` is currently blocked by kernel test-harness AArch64 inline-assembly relocation, so closeout evidence uses source-level unit coverage plus `cargo check -p kagiroi_kernel` and full `xtask test`.

## Current Authority Boundaries
- Syscall entry owns target validation, scheduler switch attempt, and switch-failure abort.
- `kernel::sched::handoff` owns lease lifecycle, budget consumption, return-pending validation, resume tokens, and ready-continuation slots.
- Architecture IRQ/syscall glue still owns the final trap-frame switch mechanics. On aarch64, timer-expiry ownership for an actually published handoff is consolidated in `handoff_timer_entry_core` (see Handoff Timer Expiry Ownership below); consolidating the remaining resume authority is future work, not part of the RUNFOR primary migration closeout.

## Handoff Timer Expiry Ownership (aarch64)

- Contract: an actual selected-dispatch publication carries the exact source/target full PID, core and handoff generation into a per-core production one-shot `HandoffTimerEntryV1`. Only the selected-dispatch owner publishes it (`publish_handoff_timer_entry`), after current-PID publication on that core. The identity (`HandoffTimerEntryIdentityV1`) must be nonzero with source != target, and the dispatch word's low 32 bits must equal the target PID.
- State machine: `EMPTY -> PREPARING -> PENDING_RETURN -> STARTING -> SERVICE_STARTED -> EMPTY`. The masked final eret suffix (`handoff_timer_service_start_at_return_frontier_v1`, EL0 returns only) samples the selected timer's counter once, after all return claims and cleanup; a target mismatch cancels the entry, and ordinary syscall returns cannot refresh it. The first EL0 timer IRQ consumes the entry even when its expiry belongs to the current target.
- Exemption (`take_expiry_before_handoff_service`): only an enabled, unmasked, expired timer (CTL ENABLE=1, IMASK=0, ISTATUS=1) with `CVAL <= service_start <= counter`, a matching lease in `Armed` / `Running`, `HandoffBudget::Syscalls(1..)`, `ReturnToSource`, a matching resume token and `reservation::can_run` is excluded from that handoff's timer-return decision (`TimerSwitchWindowV1::requested`). Linux slice expiry, a missing current PID and the ready-continuation / vfork deferrals still apply.
- Counter domain: CNTV CVAL with CNTVCT; CNTP / CNTPS CVAL with CNTPCT (selected by `TIMER_SOURCE`). Unknown state, identity mismatch, switch failure or an exhausted lease gives no exemption.
- The entry never programs CVAL/TVAL, rearms, extends or resets the periodic timer, and grants no slice; it only classifies the first EL0 expiry after service start.
- Boundary: resource-time ownership only. No GTK, Wayland, loader, application priority or retry policy enters the Kernel, and diagnostic entry caches never supply control authority.

## Registered Blocking Wait Dispatch (aarch64)

- A registered blocking waiter (Linux compat blocking read/write, futex, ppoll/select and epoll through `switch_to_next_dispatch_from_blocked_wait`) publishes another selected context through the explicit `DirectSwitchPredecessorKindV1::BlockedWait` predecessor (`prepare_blocked_wait_switch_bookkeeping`). It needs neither the one per-core `PreemptEvent` slot nor a `RunQueue` row. Regular dispatch keeps `Idle` / `TimedWait` / `PreemptEvent`, and existing preemption events and selected-target source ownership are retained.
- `prepare_blocked_wait_dispatch` acquires the exact full-PID waitset configuration writer before reading state and admits only a blocked state with the same opaque reason and the same `WaitRegistrationV1` (`wait_mask`, `deadline_tick`, `out_ptr`, `out_len`). The returned `BlockedWaitDispatchCustodyV1` keeps that writer through TTBR/current/context publication. A zero PID, reason or mask, or a TIMER0-only mask without a deadline, is `InvalidState`.
- Readiness that already matches the mask returns `AlreadyReady` without consuming it; custody preparation never consumes a wakeup or preemption event. Only `prepare_callback_pending_dispatch`, chosen from an exact owned callback-pending receipt, proceeds while the notification is retained for the next completion probe.
- The reason is an equality-bound opaque value; scheduling does not interpret Linux fds, poll policy or protocol state.
- Failure: a wrong current full PID, absent resume source, replaced registration, unavailable writer or lost selected ownership never passes. No failure may erase an existing preemption event, make a blocked caller runnable without its real source, or partially replace an older wait. Only `HintMailboxBusy` / `PidAlreadySelected` / `ConfigWriterBusy` / `ReturnAdmissionDeferred` count as contention (`BlockedWaitDispatchFailureV1::is_contended`).
- No fixed-PID special case, synthetic ACK, retry, timeout extension or unconditional enqueue.

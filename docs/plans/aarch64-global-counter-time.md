---
doc_id: PLAN-AARCH64-GLOBAL-COUNTER-TIME
type: plan
status: active
owner:
  - kernel
version: 2026-10-03
source_of_truth: docs
applies_to:
  - kernel/src/arch/aarch64/timer.rs
  - kernel/src/arch/aarch64/irq.rs
  - kernel/src/arch/aarch64/system_counter_core.rs
  - kernel/src/arch/aarch64/mod.rs
  - kernel/src/mapping_lease_core_lib.rs
  - kernel/src/event/tx.rs
  - libraryOS/displayos/src/orchestrator/native_clock.rs
  - libraryOS/displayos/src/orchestrator/mod/prelude_state.rs
related_tests:
  - kernel/src/arch/aarch64/system_counter_core.rs
  - kernel/src/memory/mapping_lease/tests.rs
  - kernel/src/event/tx.rs
  - libraryOS/displayos/tests/frame_cadence_clock_contract_tests.rs
supersedes: []
validated_at:
  commit: pending-global-counter-time
  ci_job: local-diagnostic-only
replaced_by: null
---

# aarch64 global counter time

After the CPU-local GICR repair, all four configured CPUs receive their local
1 kHz timer. The old IRQ handler incremented one global TICK_COUNT on every
CPU, while Kernel waitsets/reservations and service deadline consumers treated
that aggregate as global 1 kHz time. Thus CPU count could accelerate deadlines.
Creator-poll diagnostics now establish actual polling and a matching target
Permit-kind dequeue before GPU inflight expiry; notification absence alone did
not explain the remaining timeout. The SMP count/time mismatch is a concrete
mechanism defect, not a reason to enlarge the existing 30-second deadline.

Use the already existing physical counter path in ordinary and skip-timer
execution alike: ordered CNTPCT_EL0 plus CNTFRQ_EL0, converted to global 1ms
quanta. The origin is the architected counter's origin, as in the former
skip-timer path; callers create relative deadlines from the same time domain.
No boot-zero assumption or CPU-count division is added. Keep per-CPU timer
delivery/rearm/preemption and the aggregate IRQ_COUNT diagnostic separate.
Kernel waitsets also consumed the aggregate, so this cannot be fixed solely in
libOS. Kernel remains limited to time/interrupt/resource scheduling mechanisms.

The conversion uses quotient/remainder with checked overflow and preserves
non-integral-kHz frequencies. Zero or nonarchitectural (>32bit) frequency and
unrepresentable time fail closed; no invented fallback frequency or IRQ-count
clock is retained. The physical counter is also the primary DisplayOS native
cycle source. IRQ deassert remains before time sampling and callbacks; exact
EOI/return-receipt/rearm ordering is unchanged.

Contract: shared counter/frequency -> global 1kHz time, independent of IRQ count.
State before: four independent IRQ sources advance one assumed 1kHz clock.
Expected transition: one second of counter progress advances 1000 global ticks.
Structured evidence: existing telemetry scheduler_ticks, GPP/GPX and exact QMP
run/snapshot records. They remain diagnostics and cannot prove GPU completion.
Tests: production conversion at four-CPU sample rates, missed IRQ intervals,
rounding, invalid frequency and overflow; existing IRQ ordering guards retained.
Live: unchanged four CPUs, outer90s and inner30s GPU workload; same-run artifacts
must distinguish response progress from timeout and from CPU-only closure.
Invalidation: unavailable counter, failed conversion, lost/invalid stream,
unknown effects or missing completion keep the run unaccepted.
Legacy/fallback excluded: serial text, CPU image and host tests are not acceptance.
Effect class: authority-free-local-diagnostic; authorization mode: user_goal.
Rollback anchor: bb77e467266c6af374102bac20e90d0d2a9439d0; confirmed regression
requires owned commit revert. Preference/trust/memory mutation: none.

The counter-based timeout model is consistent with
[Arm Trusted Firmware's generic delay timer](https://github.com/ARM-software/arm-trusted-firmware/blob/master/drivers/delay_timer/generic_delay_timer.c).
`acceptance_eligible=false`, `release_proof=false`, `direct_merge=false`.

DisplayOS also switched to its TSC/soft fallback when two valid telemetry
reads returned the same tick. A repeated millisecond is valid clock data,
not provider failure. The native clock selector now always uses a present
telemetry sample, including unchanged samples. Its existing unavailable-
provider diagnostic fallback remains only for an absent telemetry sample;
this repair does not promote that fallback into acceptance. Tests execute
the production selector with a panic fallback and thousands of equal samples,
then verify the unchanged 30-second deadline expires only on real clock
progress. Global atomic max preserves concurrent monotonic observations.

Critical review found EventTx token refill still counted callbacks. Each
resource now owns a nonblocking refill gate plus its last global refill tick.
Only one tick writer updates tokens/cursor; same or older ticks add zero.
Elapsed ticks refill rate*delta, bounded by burst. Concurrent signal continues
to consume the existing atomic token count. A busy refill gate returns without
spinning; later ticks catch up by delta. Creation initializes the epoch from
the current architecture clock before publication, not from counter origin or
zero. NOW_TICK advances by atomic maximum, so stale callbacks cannot regress it.
Tests cover same-tick four-CPU interleaving with signals, old callbacks, missed
IRQ delta, nonzero creation epoch, and busy writer/pending catchup.
No IRQ-blocking global mutex or change to event authority is introduced.

Signal also uses the same nonblocking resource writer to refill before
consumption. A delayed hidden publication therefore cannot accumulate unused
historical credit after spending its initial burst. Contended signal is
suppressed/coalesced, never waits for an IRQ-interrupted writer.

## CPU-local GICR selection and configuration

Contract: actual affinity -> unique local frame -> verified local configuration
-> interrupt publication. EL1 interrupt configuration cannot be repaired from
libOS, so this is a Kernel mechanism only.

- Selection (`gic_redistributor_core::select`): the raw `MPIDR_EL1`
  Aff3:Aff2:Aff1:Aff0 (`affinity`) must equal the upper 32 bits of the actual
  `GICR_TYPER`, read with one aligned 64-bit load. The walk continues to the
  frame with `Last` set and requires exactly one match; there is no CPU-number
  clamp and no CPU0 fallback.
- Bounds: only the QEMU virt low redistributor region (`GICR_BASE=0x080A_0000`,
  `GICR_LEN=0x00F6_0000`, i.e. `[0x080a0000,0x09000000)`), checked address
  arithmetic, a 128 KiB frame (`FRAME_SIZE`) or 256 KiB when `VLPIS` is set,
  and full-frame bounds. Extended PPI layouts, missing or duplicate affinity
  and a missing `Last` fail as `UnsupportedLayout` / `MissingAffinity` /
  `DuplicateAffinity` / `MissingLast` / `Bounds` before any local write.
- Ownership: only the BSP writes the global distributor enable (`GICD_CTLR`).
  Every CPU, including secondaries after the existing CPU_ON order, configures
  only its own frame and ICC registers. With `USE_GICC_INTERFACE`, SGI/PPI
  registers are CPU-banked and are configured on each CPU.
- Order (`initialize`): wake, disable all, RWP completion, group /
  group-modifier / trigger / priority, readback, enable, RWP and enable
  readback. Wake or RWP timeout (`WakeTimeout` / `WritePendingTimeout`) and an
  unreflected write (`Readback`) stop before timer, DAIF unmask and online
  publication. The timer INTID must be in 16..32 and the SGI below 16
  (`InvalidIntid`).
- Every local accessor (`set_ppi_pending`, `enable_ppi`, ...) resolves the same
  selector through `local_sgi_base` and rejects out-of-range INTIDs without a
  write. Diagnostics never acknowledge an interrupt to inspect it.
- Excluded repairs: FIQ masking, rerouting to IRQ, reducing the CPU count or
  extending deadlines.

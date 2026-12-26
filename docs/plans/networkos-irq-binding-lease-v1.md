---
doc_id: PLAN-NETWORKOS-IRQ-BINDING-LEASE-V1-2026-07-20
type: plan
title: NetworkOS IRQ Binding Lease V1
status: active
owner:
  - architecture
  - kernel
  - networkos
  - proof
version: 2026-07-20
source_of_truth: docs/goal.md
applies_to:
  - abi/src/syscall.rs
  - kernel/src/arch/aarch64/syscall/trap_entry.rs
  - kernel/src/arch/x86_64/syscall/**
  - libraryOS/networkos/src/virtio/**
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
  - docs/goal.md
related_tests:
  - libraryOS/networkos/src/virtio/queue.rs
  - libraryOS/networkos/src/virtio/rx.rs
  - libraryOS/networkos/src/virtio/tx.rs
  - libraryOS/networkos/src/virtio/transport/mod.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-networkos-irq-binding-lease-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# NetworkOS IRQ Binding Lease V1

## Status

- Current NetworkOS transport policy is modern PCI polling on `TIMER0`.
- Legacy `SYS_EXO_BIND_IRQ` publication is not used because it has no
  caller-owned exact unbind operation.
- Polling is an explicit NetworkOS scheduling policy only. It is not IRQ proof,
  lifecycle acceptance, or release proof.
- The device-lifecycle side is represented by one mutex-owned
  `Vacant | Initializing | Live | Closing | Quarantined` slot and a non-copyable
  owner/generation lease. This does not claim that `irq_binding_lease.v1`
  exists in the Kernel.
- Source-level implementation is not a structured lifecycle artifact. Until a
  digest-bound `networkos.device_lifecycle.v1` emitter and fail-closed verifier
  consume the same-run identity/generation and complete transition receipts,
  `acceptance_eligible=false` and `release_proof=false` remain mandatory.

## Implementation checkpoint (2026-07-20)

The current source now enforces the following local contract without a legacy
compatibility send path:

- The virtqueue TX publication path carries `TxPublicationResultV1`. Only
  `NotifySubmitted` returns a success receipt to callers that actually reach
  that path; their retry, sequence, inflight, packet-number, and telemetry
  accounting advance after that receipt. This contract does not claim effects
  for protocol or control-plane work that did not publish to the TX virtqueue.
- A notify failure after avail publication becomes `Indeterminate`, records the
  exact queue/descriptor/device-generation/avail-sequence identity, moves both
  RX and TX transaction ledgers into the non-copyable cleanup authority, and
  quarantines the device/DMA generation. Constructor boot probes abort
  immediately after an indeterminate publication or lease loss; an unusable
  `Ok(VirtioNet)` cannot escape.
- The shared avail ring is observation/mutation memory, not publication
  authority. `driver_avail_idx` must equal the shared pre-read; the exact ring
  slot and next idx must read back before `AvailPublished` is committed.
- Descriptor ids are one-shot within one device generation. Completion moves
  `UsedObserved -> Retired`, never back to `Idle`; exhaustion fails closed until
  an exact device reset establishes a fresh generation. This intentionally
  removes same-generation descriptor reuse and stale-completion ambiguity.
- RX publication requires `virtio_net_hdr + 14-byte Ethernet header` as its
  minimum used length. A shorter used element fails before cursor advance, and
  `handle_frame` repeats the typed length guard before slice construction or
  byte indexing.
- Queue cleanup custody is one non-copyable RX/TX pair. Both queues are
  preflighted before either source is mutated, then both transaction ledgers
  move infallibly into one authority. A one-sided or duplicate extraction
  returns `CleanupCustodyAlreadyTaken` without manufacturing partial authority.
- Every init-commit precondition and `commit_live` failure captures both queue
  ledgers before quarantine. Queue state, DMA manager/mapping, device
  generation, interrupt/config custody, and close receipt therefore remain in
  one quarantine authority instead of being split across rollback temporaries.
- Queue completion enforces
  `min_used_len <= max_used_len <= descriptor.len` before publication and exact
  queue/generation/descriptor/sequence binding before cursor advance.
- Device and close FSMs accept only enumerated forward edges. Cleanup enters
  through a unique borrowed `Closing` lease and checks exact owner/generation
  identity before resource mutation.
- Initialization and close share an eight-observation reset-to-zero helper.
  Every observed status is retained as a progressive prefix; exhaustion is a
  typed close failure and retains authority in quarantine.
- notify multiplier is exactly zero or an even power of two. Base and computed
  addresses must be `u16` aligned, and offset/address/end/range calculations
  are checked before MMIO.
- Capability rights reject unknown bits with `Rights::from_bits`; dataplane RX
  and TX queue generations must equal the live device lease generation.
- Legacy IRQ markers, polling progress, ping text, and UDP text cannot
  influence an acceptance verdict.

This checkpoint is source/test-contract progress only. No live structured
artifact has been emitted or verified in this milestone.

## Replacement contract

`irq_binding_lease.v1` must publish one non-copyable, generation-bound lease
covering the exact interrupt resource, owner process, event-ring mapping, and
device vector configuration. The Kernel supplies isolation and atomic
publication only. NetworkOS owns vector selection, affinity, polling/interrupt
policy, and retry policy.

The lease FSM is:

```text
ReservedHidden -> Active -> Closing -> Retired
                        \-> Invalidated
```

Every transition carries the same owner identity and monotonically increasing
generation. `Closing` must mask the device vector before the Kernel retires the
ring binding. A failed close retains both device and Kernel custody in a typed
quarantine; it must not free the ring or reopen admission.

The IRQ lease is subordinate to one non-copyable `NetDeviceLeaseV1`. This
single owner-generation object replaces independent global admission flags and
per-instance cleanup booleans. Its FSM is:

```text
Vacant -> Initializing(generation) -> Live(generation) -> Closing(generation)
                                  \-> Quarantined(generation)
```

Only `Closing -> Vacant` may reopen admission. Missing ownership, stale
generation, a partially observed device transition, or any close failure moves
the exact lease and all reachable cleanup authority to `Quarantined`.

Queue publication is a separate bounded transaction under the same device
generation:

```text
Idle -> Prepared -> AvailPublished -> NotifySubmitted -> UsedObserved -> Retired
                           \-> Indeterminate --exact matching used--> UsedObserved
                                            \--device close/reset--> retired
```

After `AvailPublished`, a notification error is not an ordinary failed send:
the descriptor may already be visible to the device. The descriptor and DMA
buffer must not be reused, and NetworkOS must retain the transaction until a
matching used entry is observed or the device close/reset receipt proves DMA
has stopped. RX buffer publication follows the same rule. Ignoring a notify
result or converting it into successful packet accounting is forbidden.
Same-generation descriptor recycling is not a recovery mechanism; it stays
deleted until an incarnation-reset FSM can prove exact idle, reset to zero,
queue reconfiguration, and a new generation.

A used entry advances the software cursor only after queue index, descriptor
identity, device generation, descriptor snapshot, sequence bounds, and used
length have all passed. Duplicate completion, sequence gap, wrong identity, or
descriptor mutation quarantines the device generation.

## Artifact path

The close transaction emits an `IrqBindingCloseReceiptV1` containing:

- owner PID and binding generation;
- interrupt resource identity;
- device-vector masked readback;
- Kernel binding-retired readback;
- event-ring mapping retirement receipt;
- completeness or typed invalidation reason.

The receipt is carried in the NetworkOS lifecycle artifact and bound to the
same runtime generation. Serial text and interrupt counts are diagnostic only.

`NetDeviceCloseReceiptV1` retains each completed prefix rather than constructing
one all-or-nothing receipt at the end:

- post-reset, read-only `queue_enable == 0` observations;
- interrupt/vector mask observations;
- bounded device-reset observations, including the full progressive prefix on
  reset-to-zero exhaustion;
- DMA-registration retirement observations;
- DMA/config mapping close observations;
- first incomplete transition and its retained authority.

If a later transition fails, the earlier receipt prefix remains reachable in
the quarantine. Retrying cleanup from reconstructed scalar MMIO values is not
permitted.
For modern PCI queues, NetworkOS never writes `queue_enable = 0`: it masks the
interrupt configuration, writes and reads back `device_status = 0`, and only
then observes every selected queue's reset state.

## Polling removal condition

NetworkOS may remove the polling-only restriction only when all of the
following are true in one milestone:

1. `irq_binding_lease.v1` and `IrqBindingCloseReceiptV1` are public ABI.
2. x86_64 and aarch64 implement identical reserve/activate/close semantics.
3. NetworkOS init transfers the lease into `VirtioNet` without an admission
   gap.
4. Runtime shutdown orders vector mask, binding retirement, device reset,
   read-only queue-reset observation, DMA unregister, and mapping close with
   exact readback.
5. Any failed step retains authority in a typed quarantine.
6. Strict verification consumes the structured receipt without serial or
   screenshot fallback.

## Acceptance migration

- Keep the current polling-only source negative corpus until the new lease
  tests and live structured artifact are green.
- Land the ABI and Kernel mechanism before enabling NetworkOS interrupt policy.
- Switch NetworkOS and remove the polling-only negative corpus in the same
  commit that adds the exact close tests.
- Do not keep a dual legacy/new binding path.

## Required tests

- positive reserve/activate/close;
- wrong owner and stale generation rejection;
- duplicate activate and duplicate close rejection;
- device-vector mask failure retains binding custody;
- Kernel retire failure retains ring/device custody;
- sequence gap and generation wrap rejection;
- runtime admission remains owned from init through close;
- stale owner generation cannot close or reopen a newer device lease;
- notification failure after avail publication prevents descriptor reuse and
  successful packet accounting;
- shared `avail.idx` pre-read mismatch, ring-slot readback mismatch, and idx
  readback mismatch fail closed without adopting shared memory as authority;
- an exact prepared-publication token is required for publication and the same
  queue/descriptor/generation/avail identity is required for notify outcome;
- a completed descriptor is `Retired` and cannot be prepared again in the same
  device generation; a stale completion replay is rejected;
- RX and TX queue transaction ledgers plus DMA identity remain owned by cleanup
  quarantine after an indeterminate publication;
- constructor boot probes return `Err` immediately after indeterminate
  publication, queue-contract quarantine, or device-lease loss;
- TCP `last_tx_ticks` remains unchanged without a `NotifySubmitted` receipt;
- RX used length below `rx_hdr_len + 14` leaves the software used cursor
  unchanged, maps to typed queue-contract quarantine, and cannot reach frame
  indexing;
- init commit fault injection retains the lease in `Initializing` and routes
  every failed commit edge through queue-custody capture before quarantine;
- one-sided or duplicate cleanup-pair extraction leaves the other queue owner
  state and ledger unchanged and cannot emit a partial or second empty
  authority;
- used observation closes only the matching queue index and device generation;
- partial queue/vector/reset receipts survive every later close failure;
- queue count/select/maximum size/initial enable/exact size/address/vector and
  final enable readbacks reject injected mismatch;
- notify capability `offset + length` and each selected queue's notify offset
  remain inside the single mapped page, with zero-or-even-power-of-two
  multiplier and checked aligned address/end calculations;
- MAC reads use volatile access inside a bounded stable
  `config_generation` window;
- polling policy cannot be silently reclassified as IRQ proof;
- serial NetworkOS scenarios fail closed before reading text and name
  `networkos.device_lifecycle.v1` as the only future canonical contract;
- legacy `SYS_EXO_BIND_IRQ` caller absence after cutover.

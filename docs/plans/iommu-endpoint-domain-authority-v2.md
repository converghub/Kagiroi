---
doc_id: PLAN-IOMMU-ENDPOINT-DOMAIN-AUTHORITY-V2-2026-07-19
type: plan
title: IOMMU Endpoint / Domain Authority V2
status: active
owner:
  - architecture
  - kernel
  - orchestratoros
  - proof
version: 2026-07-19
source_of_truth: docs/goal.md
applies_to:
  - abi/src/iommu.rs
  - abi/src/endpoint_mmio.rs
  - apps/endpoint_mmio_probe/Cargo.toml
  - kernel/src/iommu/**
  - libraryOS/orchestratoros/src/**
  - docs/specs/abi.md
  - docs/goal.md
related_tests:
  - abi/src/endpoint_mmio.rs
  - kernel/src/memory/endpoint_mmio_core.rs
  - libraryOS/displayos/tests/wayland_dbus_activation_policy_tests.rs
  - libraryOS/orchestratoros/src/spawn_server/endpoint_mmio_probe.rs
  - xtask/src/cmd/initial_export/stream/mmio_window.rs
  - kernel/src/iommu/backend.rs
  - kernel/src/iommu/virtio_protocol.rs
  - kernel/src/iommu/virtio_mapping.rs
  - kernel/src/iommu/virtio_fault.rs
  - kernel/src/iommu/dma.rs
  - kernel/src/cap/res_table.rs
  - xtask/src/cmd/boundary_policy.rs
  - tests/property/tests/boundary_oracles.rs
supersedes: []
validated_at:
  commit: pending-iommu-endpoint-domain-authority-v2
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# IOMMU Endpoint / Domain Authority V2

Production activation is retired until this contract is complete.

## Decision

The Kernel must not infer a hardware domain from a service PID, PCI device
class, generated influence policy, or enumeration order. Those are libOS
placement decisions. The Exokernel owns only endpoint discovery, exact
capability enforcement, hardware-domain resource multiplexing, transactional
map/unmap, isolation, and invalidation.

The previous V1 activation path is deleted. It is not a compatibility or
diagnostic acceptance path. Until V2 is wired end to end:

- x86_64 has no IOMMU backend; boot reports the requested one and enforcement
  remains `Disabled`;
- DMA registration cannot publish a mapped DMA capability;
- virtio-iommu may have transport implementation code, but transport readiness
  is not endpoint coverage or hardware enforcement;
- VT-d is absent from production selection and source;
- no unknown endpoint is attached to a default/first domain.

The earlier x86_64 virtio-iommu transport and its runtime were never activated.
Both were removed.

## Ownership boundary

Kernel mechanism:

- enumerate an opaque hardware `EndpointIdV2` such as segment plus BDF;
- mint and validate exact endpoint/domain/binding capabilities;
- allocate non-reused hardware domain identities with boot epoch and generation;
- execute bounded prepare/commit/abort for attach, detach, map, and unmap;
- maintain exact hardware-effect journals and quarantine ambiguous state;
- emit structured transition evidence.

OrchestratorOS/libOS policy:

- interpret vendor/device/class and service role;
- choose which service receives an endpoint;
- choose domain grouping and permissions;
- delegate exact endpoint/domain authority to the target service;
- project only that target's grants and bindings into BootInfo.

Device kind may remain witness metadata, but it cannot select or authorize a
Kernel binding.

## Required identities

The V2 ABI must introduce opaque, generation-bound identities. Names are
provisional until the ABI slice lands.

```text
EndpointAuthorityV2 {
  endpoint_id,
  endpoint_generation,
  authority_cap
}

DomainAuthorityV2 {
  domain_id,
  boot_epoch,
  domain_generation,
  authority_cap,
  max_permissions
}

BindingAuthorityV2 {
  endpoint_id,
  endpoint_generation,
  domain_id,
  domain_generation,
  binding_generation,
  authority_cap
}

MappingAuthorityV2 {
  binding_generation,
  iova,
  exact_page_cap_digest,
  page_count,
  permissions,
  mapping_generation
}
```

`domain_id` is never a PID. The public V1 map shape and its pool vocabulary are
deleted. `IommuDomainIdentityV2` and `IommuMappingIdentityV2` are Copy
correlation values only. Backend requests, route ledgers, and the map journal
may retain those identities but cannot perform a lifecycle transition with
them. The DMA lifecycle alone owns the private-field, non-Copy
`IommuMappingAuthorityV2`; it lends the identity to MAP/UNMAP and moves the
authority exactly once into Active, map-outcome quarantine, sealed teardown,
or retirement. A sealed snapshot copies only the identity while the authority
remains in its single row. No public scalar-domain compatibility adapter
exists. Production still has no constructor for a domain identity backed by
an endpoint/domain activation receipt.

## State machines

Endpoint:

```text
DiscoveredUnbound
  -> AttachPrepared
  -> Bound { domain_generation, binding_generation }
  -> DetachPrepared
  -> DiscoveredUnbound

any unknown/partial hardware outcome -> Quarantined
```

Domain:

```text
Allocated { boot_epoch, generation }
  -> Active
  -> Draining
  -> Retired

generation exhaustion or ambiguous hardware state -> Quarantined
```

Mapping:

```text
Reserved
  -> HardwareMapped
  -> JournalCommitted
  -> Published
  -> Sealed
  -> HardwareUnmapped
  -> Removed

failure after a possible hardware effect -> Quarantined
```

The current command submission prefix separates requested device effect from
activation-authority health:

```text
IommuCommandResultV2 {
  identity: { backend_incarnation, sequence, request_digest },
  effect: Committed
        | RejectedNoRequestedEffect(IommuError)
        | OutcomeUnknown(IommuError),
  activation_health: Healthy | Invalidated(reason)
}
```

`RejectedNoRequestedEffect` means that absence of the requested hardware effect
is known. It covers host-side rejection before the virtqueue avail index is
published and the explicitly enumerated non-OK response statuses for one
atomic Virtio-IOMMU MAP/UNMAP request. On the normal prevalidated command lane,
an enumerated device rejection still invalidates activation health because the
device domain, configuration, or capacity state has diverged from the admitted
authority. A healthy negative result requires a separate typed negative-probe
receipt and is not inferred from the normal lane. Virtio 1.3 section 5.13.6 requires the
request to be split into a device-readable request prefix and a
device-writable status tail; malformed or short requests may be returned
without writing status. The implementation therefore:

- publishes only `offset_of!(Request, tail)` as the readable descriptor;
- initializes the separate writable status byte with a non-status sentinel;
- requires exactly one expected used-index advance, the current
  sequence-bound non-reused descriptor head id, and `used.len` in the
  spec-compliant `1..=sizeof(response tail)` range;
- ignores response-tail reserved bytes as required by Virtio 1.3;
- allocates a distinct descriptor pair, request buffer, and status buffer for
  every command in an incarnation; slots are never reused, and exhaustion
  invalidates the lane before descriptor mutation;
- binds every result to a non-reusable backend-incarnation/sequence/SHA-256
  request identity and rejects duplicate, reordered, wrong-incarnation, and
  wrong-digest results;
- admits command identity in a backend-owned lane before any transport/config/
  route preflight and consumes that identity exactly once for both committed
  execution and healthy mutation-zero rejection; the queue is not the command
  sequence owner, so a pre-effect rejection cannot strand its next sequence;
- accepts `S_OK` only after the sentinel was overwritten;
- treats enumerated no-effect response statuses as definite effect rejection
  plus typed activation invalidation;
- treats timeout, sequence gap, wrong descriptor id, zero/oversized used
  length, untouched status, IOERR/DEVERR, and every unknown status as
  `OutcomeUnknown`.

An `OutcomeUnknown` poisons the exact single command lane and the unified
runtime incarnation. A mutation-zero identity/protocol violation can also
invalidate activation health even when the requested effect is known absent.
Every later command is rejected before descriptor or avail mutation. There is
no automatic retry, command replay, fallback, or reactivation. The sole
automatic transport retirement is a Virtio `DEVICE_NEEDS_RESET` response: if
observed immediately before avail publication, the effect is
`RejectedNoRequestedEffect`; if observed after used publication, the effect is
`OutcomeUnknown`. Both invalidate the incarnation, perform a bounded status
reset only to settle queue-page custody, and require a fresh explicit
activation generation before any later command.

The x86 PCI inventory is a one-shot serialized, mutation-zero discovery
transition. Only its uninitialized owner disables IO/memory decode, probes each BAR with
all ones, restores every BAR, restores the exact command word, and verifies
both readbacks. Header type limits the BAR count. A power-of-two probed size,
aligned base, non-overflowing end, and exact restore are required before a
`PciBarApertureV2` is issued. Later callers consume the cached read-only
inventory and never probe an active device again. Capacity exhaustion is a
typed inventory failure; BAR or command restoration failure records the typed
failed state and fail-stops. Concurrent or same-owner re-entry returns the
finite typed `InitializationInProgress` result and never spins. Discovery does
not alter IO/MEM/BUS_MASTER/INTx/MSI/MSI-X state and cannot classify vendors,
select a service, or activate a device. Raw BAR address/type arrays are not
part of `PciDeviceInfo`; consumers can obtain a range only from a checked
`PciBarApertureV2`. Generic config-write methods are absent from the read
transaction. The sole mutation surface is a non-Clone, non-Copy
`PciBarProbeMutationV2` which captures one BDF/BAR and the exact original
COMMAND/BAR values; its Drop path restores and verifies them, so aliases cannot
turn discovery custody into activation authority.

The rewritten x86 boot path exports no PCI resource claim, service PID
placement, CapSlot, PCI-config mapping, or virtio BootInfo device/config
record. Until explicit Orchestrator authority exists, its sole encoder emits an empty
`BootVirtioHeader`; the legacy serializer is deleted. Physical PFNs remain
`u64` until they pass both `DMA_PFN_EXCLUSIVE_END_V1` and an exact ResId payload
round-trip. A missing framebuffer translation emits an empty framebuffer
record rather than a fixed physical-address fallback. Bootstrap page ownership
is assigned only to the initial Orchestrator image; no service-PID CapTable
mirror or fixed-PID DMA-grant record is created. The path observes only the
opaque cached inventory count with `acceptance_eligible=false`. The removed
fixed PIO span, fixed four-page MMIO projection, truncated PFN payload, and
implicit DisplayOS sharing have no compatibility adapter. Device activation
and target-specific projection remain explicitly
`DisabledEndpointDomainBindingAuthorityUnavailable` until the move-only
OrchestratorOS endpoint/domain/binding grant transaction exists.

The aarch64 initial-image path has not reached that boundary yet. It still
partitions one boot RAM pool by fixed service PID and emits fixed QEMU
virtio-MMIO/IRQ grants from Kernel boot code. Its PFN/ResId conversion and
claim publication are now exact and fail-closed, but that only closes aliasing
and ignored-claim corruption; it does not legitimize the placement policy.
Removing those fixed owners and grants in favor of the same opaque inventory
plus explicit OrchestratorOS delegation is a required V2 slice and an
architecture-acceptance blocker. No current aarch64 BootInfo artifact is
release proof.

Generic `exo_claim` treats hardware resource types `0..=3` (PFN, IRQ, PIO,
MMIO) as existing-inventory-only identities. The atomic
`claim_existing_with_publication_custody` transition may acquire an exact
pre-registered owner-zero tombstone or refresh the exact same owner, but it has
no empty-slot insertion, colliding-tombstone replacement, or `owner_of`
precheck. Typed architecture registration and internal allocators are the sole
insertion path; an unprivileged caller cannot mint an arbitrary hardware
identity by choosing a `ResId`. With no explicit storage endpoint inventory,
both architectures report zero devices, reject nonzero namespace grants, and
reject every caller-supplied DMA device attachment instead of inferring a
device from MMIO layout or an integer.

This slice closes only the generic identity-mint bypass. It does not constitute
endpoint activation, hardware enforcement, or release evidence. Explicit x86
PCI BAR/IRQ/PIO inventory plus type-3 MMIO range and overlap semantics remain
the next authority slice. Until those exact inventories and their binding
transactions exist, `acceptance_eligible=false` and `release_proof=false`.

The public DMA witness ABI has one current schema only:
`DmaTxV2` / `DmaWitnessContextV2` / `DmaWitnessV2`. The witness carries a
domain-separated SHA-256 `Digest256`; the former V1 types, V1 schema names,
u64 evidence digest, and FNV implementation are deleted rather than retained
behind a compatibility adapter.

Activation:

```text
Disabled
  -> CandidatePrepared
  -> ExactAttachCoverageComplete
  -> PositiveMapCommitted
  -> PositiveUnmapCommitted
  -> NegativeIsolationRejected
  -> ActivationCommitted(HardwareEnforced)
```

No intermediate activation state is acceptance eligible. A failed or missing
transition returns to `Disabled` if rollback is proven exact; otherwise it
enters `Quarantined` and cannot retry in the same generation.

## Backend transaction contract

Both virtio-iommu and any future VT-d backend must provide:

```text
discover_endpoints() -> exact inventory
prepare_domain() -> domain prepare custody
commit_domain(custody) -> DomainAuthorityV2
abort_domain(custody) -> exact rollback receipt
prepare_attach(endpoint authority, domain authority) -> attach custody
commit_attach(custody) -> BindingAuthorityV2
abort_attach(custody) -> exact rollback receipt
map(binding authority, exact page caps, iova, permissions) -> MappingAuthorityV2
unmap(exact MappingAuthorityV2)
prepare_detach(binding authority)
commit_detach(custody)
abort_detach(custody)
retire_domain(exact domain authority)
```

Map capacity and the exact route identity must be reserved before a hardware
command. Unmap consumes the full domain, IOVA, PFN/page digest, page count,
permission, epoch, and generation identity. Equal IOVA ranges in independent
domains are valid and independent. A committed mapping advances a fixed
per-domain generation high-water in both runtime and hardware-route ledger.
UNMAP removes only the active exact route; it never lowers the high-water, so
MAP -> UNMAP -> replay of the same mapping generation is rejected before a
second hardware effect.

VT-d may be reintroduced only when context-entry creation, endpoint attach,
RMRR handling, invalidation, map/unmap, and teardown all use the same bounded
prepare/commit/abort custody. Scanning all PCI devices and attaching them during
backend initialization is forbidden.

## Current MAP-outcome quarantine custody

DMA registration consumes the typed backend result as follows:

- `Committed` plus `Healthy`: activate the exact DMA row, publish the DMA RES
  owner, then publish the already-reserved hidden CapSlot;
- `RejectedNoRequestedEffect`: drop the unchanged hidden CapSlot reservation,
  remove the reserved DMA row, roll back the DMA RES claim, and release exact
  backing-page dependency pins;
- `OutcomeUnknown`, or `Committed` plus `Invalidated`: drop the unchanged hidden
  CapSlot reservation without publishing it, publish the dedicated DMA RES only
  together with an exact dependency pin, and move `{DmaIdentityV1,
  IommuMappingAuthorityV2, IommuCommandIdentityV2, error, page pins, DMA RES
  pin}` into `DmaSlotV1::MapOutcomeUnknown`.

The unknown row is excluded from active lookup and capability publication but
remains registered for PFN alias and reuse protection. Ordinary DMA RES
release, backing-page release, transfer, rotation, group exit, a second
backend command, wrong-op reconcile, and duplicate reconcile are mutation-zero
failures.

Production exact reconciliation is intentionally not implemented yet. A
backend-incarnation-, command-sequence-, and request-digest-bound receipt must
prove the submitted MAP absent before the quarantine row may atomically retire
its pinned DMA RES and release page pins. Unit tests exercise this cleanup
state transition with a private test-only absent-map receipt; production has no
receipt constructor or cleanup entrypoint. Therefore current V2 activation
remains blocked instead of pretending that queue reinitialization proves an
exact mapping absent.

The DMA syscall output mapping must remain pinned across the irreversible MAP
and hidden-Cap publication suffix. The 2026-09-27 slice below replaces the
separate prefault/scrub/final-copy acquisitions with one existing prepared
user-write owner on both architectures. Its root pin and MappingLease exclusion
(plus the x86 page-table writer) prevent replacement of the output page set and
permissions throughout the interval. A final invariant loss is fail-stop;
successful copy to a newly resolved ambient mapping is never a substitute.
Production activation and backend installation remain absent. Hardware
activation still requires the remaining endpoint/domain/binding contract and
same-run validation with the retained output owner.

## Binding-bound normal DMA registration

- Kernel changes are limited to authenticated capability inputs, dependency custody, exact hardware effects, isolation and generation/resource checks; libOS cannot authenticate Kernel RES/CapTable ownership or mint a target-owned IOMMU capability. Endpoint selection, grouping, service role, input negotiation and rendering remain OrchestratorOS/DisplayOS policy.
- Normal DMA has one canonical versioned entry, `SYS_EXO_REGISTER_DMA_V2` (641): `request_ptr`, `out_ptr` and a reserved argument that must be zero. `DmaRegistrationRequestV2` (40 bytes) carries one explicit binding capability (`dma_binding_selector_v2_canonical`) and a bounded owned page-capability array (at most `MAX_DMA_REGISTRATION_PAGES_V2`). It has no PID, numeric domain selector, implicit binding, dual decoder or fallback; the retired positional page-array number 534 is never decoded as V2.
- One CAP guard authenticates the binding and all RAM inputs and is held through hidden output reservation and publication. The non-Copy `DmaBindingCustodyV2` is issued only from the authenticated retained attached Binding, pins its exact RES incarnation and moves into the sole active or quarantined DMA mapping owner. Binding DETACH and delegation revocation return Busy while normal DMA retains that dependency (`binding_has_mapping_dependency`).
- Missing binding, wrong kind/owner/MAC/generation and unavailable activation are mutation-zero. Transport readiness never constructs hardware activation, and an unknown effect keeps mapping, binding and pages in quarantine without replay.
- Command routing: MAP is submitted through the retained binding's Runtime/Transport, and UNMAP through the same binding with the complete mapping identity; a Copy domain/IOVA or a global architecture stub is insufficient. Before UNMAP the sealed DMA row lends a bounded command borrow with an additional exact RES dependency pin while the original mapping owner stays in the row. The lock order is `CAP_TABLES -> IOMMU_RUNTIME -> DMA_TABLE`. Only a known healthy exact UNMAP permits row/page/binding retirement; a rejected, unknown or invalidated completion keeps the owner quarantined.
- Runtime revalidates the attached binding, domain, endpoint reserved regions, probe exclusion and invalidation before the actual Transport command. This routing creates no activation receipt and cannot turn retained diagnostic probe evidence into normal DMA authority.

## Root-bound activation preparation owner

- LibOS cannot authenticate Kernel CapTable/RES incarnations or attest retained hardware ATTACH completions, so preparation custody is a minimal Kernel mechanism. Endpoint selection and the device protocol (negotiation, reset, queues) remain libOS policy.
- Entry: `SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2` (645) with `abi::iommu_activation::Request` (168 bytes; PREPARE, ABORT and the later nonce-scoped operations) and a 96-byte field-encoded `Reply`. AArch64 implements it; x86_64 returns ENOSYS. PREPARE carries the exact Root plus 1..=`MAX_BINDINGS` (8) distinct Binding tokens and accepts no RAM, numeric domain selector or caller-chosen proof flag (`flags == 0`).
- PREPARE captures all inputs in one CAP batch and retains exact Root/Binding RES dependency pins. The selected set must equal every current attached Binding of the caller. Duplicates, partial coverage, a foreign Root/holder/generation, a missing or inconsistent retained ATTACH ACK, a pending diagnostic probe, an existing delegation or candidate, quarantined resources, a live DMA mapping dependency or unknown hardware state reject before publication.
- The `Reply` binds a non-reused nonce (consumed even when output copy fails), the backend incarnation, endpoint/binding counts, the endpoint inventory digest and the expected-binding digest over each Binding's RES/endpoint/domain generations and ATTACH ACK identity. It is data, never activation authority: copy failure publishes no candidate and PREPARE issues no backend command.
- While the candidate is retained, every ordinary control operation except endpoint query returns Busy, so the frozen Binding set cannot change. ABORT requires the same authenticated Root, the exact nonce and an unchanged candidate, is refused while any device slot, mapping history or activation-tagged mapping is not retired, and retires only preparation custody. Unknown or mismatched state stays held; there is no automatic retry or Drop cleanup.
- Later mapping, device window (positive/denied WINDOW, ARM, STOP) and commit transitions consume this retained Root/nonce owner. A normal positive window also requires the same physical fence owner to hold CPU-write exclusion (matching user leaves read-only, overlapping RW publication rejected) through ARM; the fence retires only after a known hardware terminal, and Drop quarantines instead. BME readback or prepared data never constructs activation by itself.

## Structured events and artifact

### Portable Virtio completion core, 2026-09-27

- Capability gained: the existing Virtio-IOMMU completion classifier, command
  sequence checks and negotiated range checks compile and execute on aarch64
  as well as x86. The current PCI backend consumes the same implementation.
- State before: these mechanisms and their unit tests reside inside an
  x86-only module. The aarch64 host harness cannot execute those tests.
- Targets: the existing backend, a private architecture-neutral IOMMU module,
  and the corresponding existing positive/negative tests. No new ABI or
  activation authority; endpoint/domain binding remains unavailable.
- Contract: preserve request incarnation/sequence/digest, non-reused slot,
  expected used id, bounded used length, overwritten status, reset/effect
  distinction and sticky invalidation. Hardware MMIO, DMA barriers, queue-page
  custody and source guards stay with the actual platform adapter.
- Observation / tests: compare the moved function bodies, run the original
  completion/sequence/range corpus on the host, then compile both production
  Kernel binaries. No copied fixture implementation substitutes for the core.
- Evidence: `out/review/iommu-v2-portable-core-20260927/`, diagnostic only.
  This refactor adds no live activation event or device-success claim.
- Stop: changed outcome classification, weakened negative case, architecture
  compile failure or a new producer that can construct activation authority.
- Rollback: `git revert` on an evidenced regression; anchor `8672989ca`.
- Remaining: actual aarch64 PCI/queue adapter, resource lifecycles, explicit
  Orchestrator authority, attach/detach, activation and real input/GPU/storage.

The first aarch64 host execution found one old negative fixture that changed
the incarnation without regenerating its digest, so it tested digest tampering
instead of the intended foreign incarnation. Reconstruct that request with a
valid digest and retain both rejection cases. Two additional tests reproduced
late healthy completion reactivating an invalidated lane and stale completion
rewinding the consumed sequence. Finalization now revalidates the current
identity, keeps the first invalidation sticky, and returns the final activation
health to the actual PCI backend result. Device effect and request identity are
preserved; uncertain or invalidated effects still quarantine in the existing
DMA lifecycle. This is a host-reproduced mechanism defect, not a claim that the
unconnected hardware path has already exhibited it in a guest.
The shared finalizer also preserves a possibly committed device effect when
the lane is missing or the completion identity is foreign; it changes only
activation health. It cannot turn post-effect custody loss into a definite
mutation-zero rejection or rewrite a foreign identity to the expected one.

Verification so far: 50 IOMMU host tests pass, including the shared finalizer
feeding the actual DMA quarantine/RES dependency-pin implementation. Both
production Kernel binary checks pass. The exact inventory observation limits
all macro deltas to the old adapter, the new core and the DMA test; Linux
policy backflow is unchanged. Builtin attributes increase by 10, function
macro calls by 41, and the two added import records are the new test module's
`super::*` and test-only `Health` alias. Derive count is unchanged; its owner
path changes with the moved types. These are reviewed exact records, not
additional budget headroom.

### 2026-09-27: DMA output custody connection

The next local slice connects both production DMA-registration syscalls to
the existing prepared user-write owner. Inputs are copied before this owner
is acquired. One owner covers output zeroing, DMA/RES/hidden-Cap staging,
the bounded hardware command, final capability copy and teardown. The
architecture's MappingLease exclusion and exact root lifetime pin therefore
remain held throughout; the suffix never reacquires an ambient user mapping.
No activation constructor, endpoint policy or new authority is introduced.

- Contract / missing transition: output preflight previously released its
  mapping custody before MAP; keep the same owner through publication.
- Targets: aarch64 `stats_cap_iommu.rs`, x86 `user_copy_dma.rs`, focused
  user-copy/DMA regressions. Kernel is required because libOS cannot exclude
  another thread's page-table mutation across a syscall's irreversible effect.
- Tests: cross-page exact zero/final copy under one owner; wrong size, invalid
  output, identity loss and early failure; actual DMA rollback/quarantine
  regressions; both production Kernel binaries compile.
- Host tests remain
  diagnostic. Existing IOMMU command identities/effects are unchanged and no
  hardware activation event is emitted by this slice.
- Completeness: both syscall paths retain the owner before staging through
  final copy; a copy invariant loss after MAP is fail-stop, never a retry.
- Stop: lock-order inversion, production compile failure or any capability
  publication without exact output custody. No fallback or gate relaxation.
- Rollback: revert the slice on reproduced regression; anchor `dde0e2d5f`.
  Domain/binding/backend activation and same-run live proof remain unfinished.

The caller-zero `copy_bytes_to_user_no_fault` entry is removed; prepared output
is its replacement and the regression rejects reacquisition inside either DMA
syscall. The exact raw source digest and the two affected backflow owner
digests are refreshed from the canonical read-only inventory observation.
Backflow counts remain aarch64 0 / x86 2. The macro inventory changes the two
panic messages and adds four assertions in the RAM publication host fixture
(12,315 -> 12,319); no production policy or source edge is added.
Separately, Cargo's exact metadata gains only the existing
`wayland_window_ownership_tests` test target: removing that one target from the
observed JSON reproduces the previous entire normalized metadata digest.
`metadata-delta.json` records that comparison; no dependency changed.

Focused user-copy tests passed 13 + 3, IOMMU regressions passed 34, and both
`--bin kagiroi_kernel --features kernel-build` production-target checks passed.
The full Kernel host run exposed a pre-existing parallel-fixture assumption:
its assertion attributed all increments of the global capability epoch to one
RAM batch. An isolated run passed. The corrected test injects two unrelated
epoch allocations, then checks the actual owner's exact resource set and each
batch publication epoch, preserving count/contiguity/non-reuse assertions.
The full parallel rerun passed 946 tests / 8 ignored in 1.44 seconds. This is
test-fixture isolation; the production CapTable allocator did not change.

Required structured events:

- `IommuEndpointDiscoveredV2`
- `IommuDomainPreparedV2`
- `IommuDomainCommittedV2`
- `IommuAttachPreparedV2`
- `IommuEndpointBoundV2`
- `IommuMapCommittedV2`
- `IommuUnmapCommittedV2`
- `IommuNegativeIsolationRejectedV2`
- `IommuAttachCoverageCompleteV2`
- `IommuActivationCommittedV2`
- `IommuAuthorityInvalidatedV2`
- `IommuHardwareStateQuarantinedV2`

The acceptance artifact is `IommuActivationReceiptV2`. It must be same-run and
digest-bind:

- boot/run identity and backend incarnation;
- nonzero noncycling domain epoch;
- complete discovered endpoint inventory;
- explicit expected endpoint set supplied by authorized libOS policy;
- exact endpoint/domain binding receipts;
- positive exact map and exact unmap receipts;
- cross-domain and stale-authority rejection receipts;
- final hardware and software journal digests;
- rollback or quarantine posture.

KLog2 plus digest-bound artifact transport is the primary evidence path.
Serial text is diagnostic-only with `acceptance_eligible=false`.

## Completeness and invalidation

Activation is complete only if:

1. every expected endpoint has exactly one current binding;
2. every binding references the current endpoint and domain generation;
3. there are no unknown automatically-bound endpoints;
4. positive exact map and exact unmap both succeeded;
5. wrong domain, stale generation, wrong PFN/page digest, wrong permission, and
   cross-domain unmap were rejected without mutation;
6. backend-specific hardware evidence and the Kernel journal are consistent:
   a backend with translation-table readback binds its physical-table digest;
   Virtio-IOMMU, which provides no table readback API, keeps
   `physical_table_readback_supported=false` and binds a separately named
   command-acknowledged route-model digest plus actual positive device DMA,
   exact negative fault, unchanged owned guard, and known UNMAP/retirement;
7. the complete receipt was committed before `HardwareEnforced` became visible.

Invalidate or quarantine on endpoint hot-remove, generation mismatch, sequence
gap, duplicate/contradictory ACK, attach/map/unmap timeout with unknown hardware
outcome, journal mismatch, digest mismatch, capacity loss, or incomplete
rollback. Invalidation seals publication before releasing page or binding
authority.

For MAP submission, completeness additionally requires the same runtime and
backend incarnation, exact request identity, one expected used sequence
transition, the current non-reused descriptor head id, a nonzero in-bounds
`used.len`, an overwritten status sentinel, and a recognized response status.
Reserved response-tail bytes never affect the verdict. Failure of any identity
field invalidates the command lane and keeps DMA authority custody quarantined.

## Deletion and migration

Current retirement slice:

- delete Kernel device-kind to PID/domain selection;
- delete default/first-pool fallback and `pools.rs`;
- delete public `allow_pool`/`bind_pool` adapters;
- delete VT-d production backend and selector;
- stop automatic x86 activation;
- remove the public scalar map request and pool identity vocabulary;
- make backend map/unmap consume the exact private, generation-bound mapping
  authority;
- make the virtio route ledger fixed-capacity and full-identity;
- bind each queue command and completion to backend incarnation, nonzero
  sequence, and request digest;
- separate command effect from activation health and make invalidation sticky.
- consume every backend-admitted command identity exactly once, including
  healthy pre-effect rejection;
- preserve one-shot mapping-generation high-water across exact unmap;
- keep PCI discovery mutation-zero and remove all discovery-time activation;
- remove raw BAR, fixed PIO/MMIO projection, PID placement, and implicit
  DisplayOS grant sharing from the boot path;
- replace the property oracle with generation-bound domain/binding/mapping
  identities, a fixed 64-row journal, checked half-open ranges, exact unmap,
  and sticky invalidation;
- fail the property source guard if retired mapping/pool or syscall symbols
  return, using a path-aware lexical inventory that ignores comments and
  strings while also checking generated ABI code spans.

Remaining V2 slices:

1. remove aarch64 fixed service-PID RAM partitioning and QEMU MMIO/IRQ grant
   projection, replacing it with opaque inventory plus explicit OrchestratorOS
   delegation;
2. add explicit x86 PCI BAR/IRQ/PIO inventory and exact type-3 MMIO
   range/overlap authority semantics;
3. add exact endpoint/domain/binding capability identities to the ABI only after
   their Kernel resource-table lifecycles exist;
4. implement Kernel endpoint/domain/binding resource tables and transactions;
5. implement virtio explicit attach/detach and activation receipt;
6. add OrchestratorOS policy registry and target-specific BootInfo projection;
7. pass exact binding authority into DMA registration;
8. bind DMA output copyout to exact MappingLease root/UVA/PA/permission custody;
9. reintroduce VT-d only after its transactional test matrix is green.
10. regenerate `docs/reference/generated/abi-docs.md` through the canonical
   doc generator and run doc drift/lint gates; the checked-in generated file is
   not acceptance evidence until Main performs that freeze-time gate.

There is no V1 fallback acceptance. Old PID domains, implicit attach, shared
service grants, serial success markers, transport-ready state, and software
journals cannot alter an acceptance verdict.

## Required negative corpus

- empty policy/inventory does not create domain 1;
- unknown endpoint remains unbound;
- device-kind mutation cannot affect Kernel binding;
- attach failure cannot publish binding or activation;
- missing endpoint coverage cannot publish activation;
- stale/wrong endpoint, domain, binding, and mapping generation;
- wrong page capability/digest, PFN, permissions, or lane;
- duplicate attach/map/unmap ACK and sequence gap;
- equal IOVA in two domains followed by exact unmap of only one;
- cross-domain or domain-less unmap is mutation-zero;
- map ledger full before hardware effect;
- detach/domain retirement with a live mapping;
- diagnostic or serial observation cannot promote acceptance;
- source guards prove legacy pool/device-policy symbols are absent;
- definite pre-effect rejection releases all DMA registration custody;
- unknown MAP retains exact op, DMA identity, DMA RES pin, and page pins while
  the hidden CapSlot remains absent;
- a poisoned queue rejects a second command before any descriptor or avail write;
- a delayed duplicate completion for an older head slot cannot satisfy the
  current command;
- used length 1 is accepted, zero and descriptor overflow are rejected, and
  nonzero reserved response bytes are ignored;
- NOENT/RANGE/INVAL/NOMEM on the normal lane invalidates domain/config/capacity
  authority and blocks a second command before descriptor mutation;
- queue-page reset uncertainty quarantines allocator custody, double return is
  impossible, and typed quarantine-ledger exhaustion is fail-stop;
- wrong-op and duplicate reconcile are rejected;
- only a same-identity exact absent-map receipt permits quarantine cleanup.

## A4.1 boundary

This contract blocks any A4.1 claim that includes hardware-enforced DMA
publication. The initial-image lifecycle portion may remain separately
described, but until V2 activation is complete the repository must retain
`acceptance_eligible=false`, `release_proof=false`, and no DMA hardware success
claim.

## 2026-09-27: aarch64 DTBからのread-only PCI discovery

- 実能力: bootで検証・選択したDTBからgeneric ECAMの有限範囲を読み、
  BDF/vendor/device/class/headerを実config spaceから列挙する。既存xHCI
  diagnostic callerも同じinventoryを消費し、二重のPCI走査をしない。
- 対象: `kernel/src/arch/aarch64/{pci_discovery_core,pci,entry,mod}.rs`、
  host共通test harness。Kernel内ではdiscovery/minimal mechanismに限定する。
- 仮説: 固定ECAMと無検査のoffset切下げはDTB変更や不正アクセスを別機器へ
  aliasさせる。16bit COMMANDの32bit read-modify-writeは隣接STATUSのW1Cを
  消す。DTB範囲とアクセス幅を検査し、COMMANDはnative16bitで書く。
- 正/負test: 非zero開始bus、multifunction、実header識別、破損/truncated DTB、
  overflow、範囲/幅違い、複数host、未対応translation、capacity/transport failure。
- 制限: root直下の単一generic ECAM/segment0と既存early Device mappingのみ。
  未対応構成・欠落・破損は利用不可。固定addressへのfallbackはない。
- 既存legacy caller: `usb_xhci::init`とIRQ poll向けのxHCI診断bootstrapは保持。
  DTBのidentity-translated低位non-prefetch apertureだけを使用する。
  V2 endpoint/domain/bindingを使うlibOS driverへ置換・現行callerゼロ・負testが
  成立した段階で旧bootstrapを削除する。現時点でDMA隔離/入力受入とは扱わない。
- 残不足: domain/endpoint/binding capability、実backend activation、BootInfoへの
  authority投影は未実装。inventoryはindexでありRES/CapTableの代替ではない。
- 既存GDB captureを使う実guest
  観測もdiagnosticでありacceptance_eligible=false/release_proof=falseを維持する。
- 停止: 新しいabort/hang、DTBの出所未確認、早期mapping範囲外、authority拡張。
  Rollbackは回帰一次証跡がある場合のみ当該commitをrevertする。anchor `67e58a1c7`。

## 2026-09-28: PCI requesterから実IOMMUへの対応

- Contract: boot DTBの`iommu-map`、phandle、IOMMU nodeのPCI regを、
  実ECAM header inventoryへ結ぶ。BDF固定値・列挙順・device kindによるdomain選択なし。
- State before: PCI headerは列挙するが、IOMMU coverageの出所と接続先を保持しない。
- 実能力: firmwareが示したexact backend BDF/vendor/device/headerを照合し、
  PCI requesterだけを有限・非重複のendpoint rangeへ変換する。MMIO deviceは対象外。
- 対象: aarch64 pci_discovery_core.rs / pci.rsとproduction coreのhost test。
- 失敗仮説: phandle衝突、maskによるalias、range overflow/重複、別backendへの
  置換、controller自身のcoverageが誤ったattach先を生む。全てfail-closedで拒否する。
- 正/負test: QEMUと同じ二つのrange、非identity endpoint base、holes/境界、
  absent/disabled/wrong backend、phandle alias、overflow/duplicate/maskを検査する。
- Structured state: one-shot PciDiscoveryが検証済みtopologyを保持する。これは
  inventory metadataでありRES/CapTable、attach receipt、DMA authorityではない。
- actual QEMU DTBと起動診断で
  producer/consumerを照合する。serial/screenshot/host testはformal live proofにしない。
- 残不足: BAR/transport、endpoint/domain/binding lifecycle、explicit libOS delegation、
  attach/activationとDMA publication。既存MMIO driverをPCI保護済みと扱わない。
- 停止: unknown topology、新hang/corruption/cleanup不明。実回帰時のみ対象commitを
  git revert。rollback anchor17578015f。effect_class=local reversible diagnostic、
  authorization_mode=explicit user task、acceptance_eligible=false、release_proof=false。
- 一次仕様: QEMU hw/arm/virt.cのcreate_virtio_iommu_dt_bindingsと、
  devicetree-org/dt-schema schemas/pci/pci-iommu.yaml。未知controllerへのfallbackなし。

## 2026-09-28: Kernel controllerのCPU MMIO接続

- Contract: verified DTB/ECAM controller → exact BAR size probe → aperture allocation
  → memory decodeのみ → bounded modern common capability → actual feature read。
- 実能力: 現在未割当のcontroller BARを実hardwareへ反映し、既存aarch64 initが
  実common configのfeatures/queue数を読む。DMA/endpoint/domain activationは別の未完項目。
- Kernel側の理由: IOMMUは隔離を提供するKernel所有のhardware mechanism。controller
  の初期設定をuser driverに委譲するとDMA隔離権限の根がなくなる。service選択policyは追加しない。
- Ownership: bootのone-shot controller ownerだけが割当と範囲を保持。generic claim用
  owner-zero hardware inventoryやuser MMIO capabilityを作らない。no ABI/user authority expansion。
- 対象: aarch64 pci_controller_core/pci、iommu aarch64 init、host harness、関連test。
- 仮説: 未割当BARへの固定address書込み、64bit BARの片側probe、STATUS W1C replay、
  既存peerとの重複、失敗後の無確認解放がcontroller corruptionを生む。
- 境界: 初期adapterは全PCI peerがdecode/DMA停止かつBAR未割当のsingle-root構成に限定。
  assigned peer/ROM/bridge/未知rangeはmutation前に拒否し、予備addressを推測しない。
  IOMMU routingがある場合、bindingを持たないlegacy xHCI bootstrapのBAR/BUS MASTER操作を禁止。
- 正負test: actual size/multiword probe、全write-prefix failureのexact restore、
  restore unknown、peer mutation拒否、range exhaustion、capability bounds/loop、native16 COMMAND。
- 失敗: exact restore成功だけを元状態復帰とし、確認不能はRestoreUnknownをone-shot ownerに保持。
  同bootで再試行・allocator返却・fallbackしない。正常後もBUS MASTER=0、DMA publish不可。
- QMP BAR/common feature診断はformal acceptanceではない。
- 残不足: request queue、attach/detach/probe、RES/CapTable endpoint/domain/binding、
  libOS placement/delegation、activation receipt、DMA consumer。transport-readyをenforcedにしない。
- 停止: unknown restore、新hang/corruption、同時owner、authority不明。回帰一次証跡時のみ
  対象commitをgit revert。rollback anchor5c362ddcf、effect_class=local reversible diagnostic、
  authorization_mode=explicit user task、acceptance_eligible=false、release_proof=false。

## 2026-09-28: coherent request queueと実PROBE

- Contract: DTBのcontroller/coherence → Kernel-owned BAR → required feature negotiation
  → exact allocator-owned queue pages → queue address/enable readback → controller専用
  BUS MASTER → PROBE prefix/response descriptor → unique used completion → bounded reset
  + BUS MASTER停止 → allocator返却。domain/attach/user DMA authorityを発行しない。
- 実能力: 実endpointの予約領域をPROBEし、同じqueue identityへresponseを結び、
  cleanupまで通す。架空domainやcfg(test) identityでMAP経路を迂回しない。
- 対象: iommu backend/virtio_protocol/共有virtio_queue/virtio_probe、aarch64 transport、
  PCI controllerとDTB coherence、production core host tests。
- Shared mechanism: x86のsplit-ring構造・layout・page custodyを共有化。MAP/UNMAPの
  request意味は保持し、sealed command payloadにread-only PROBEを追加する。
- Identity: backend incarnation/sequence/request digestにendpointとprobe_sizeをbind。
  descriptor headは同incarnation内で非再利用、exact used進行と上書きstatusを要求する。
- Negative PROBE: 既知NOENTはread-only discoveryの対象不在として保持できる。
  これはnegative DMA isolation receiptではなく、既存MAP/UNMAPのNOENT invalidationを変えない。
- Ownership:既存typed contiguous page allocatorをmove-only queue ownerへ接続。
  queue enable前はHostOwned、enable以降はDeviceMayAccess。reset0とPCI BME停止が
  両方確認できた場合のみReturn。Unknownは全allocation identityをquarantineへ保持し、
  ledgerを上書きせず、同bootで再送・自動reinitしない。
- Bounds: request queue最大256 descriptor、128KiB、PROBE properties8〜2048bytes。
  boot-local単一controller owner。request deadline100msか有限poll budget到達で停止。
  これらは新機構の上限であり、既存失敗をtimeout延長で成功扱いする変更ではない。
- Coherence: root/PCI/controllerのdma-coherent継承をDTBで確認。明示noncoherent/不正/
  欠落はDMA前に拒否。Release/Acquireとaarch64 device barrierを用い、volatileだけで代用しない。
- 正負test: wire size/endpoint binding、wrong/stale sequence、short/overflow/sentinel
  completion、reserved response bytes、property bounds/unknown type、layout bounds、
  reset未知時のcustodyと二重返却禁止、coherence継承/矛盾。実QEMU PROBEとcleanupは別に診断する。
- Structured state: boot-local ProbeRunReportはactual command identity/used index/
  used length/actual reported response digest/予約領域/返却page数を保持。serialは診断のみ。
- 残不足: event fault queue、endpoint/domain/binding resource lifecycle、ATTACH/DETACH、
  activation receipt、positive/negative DMA、libOS delegationと実input/GPU/storage。
- 新hang/unknown/cleanup不明で停止、
  同要求の自動再送なし。回帰一次証跡時のみgit revert、anchor d64762ad9。
  effect_class=local reversible source/owned guest hardware mechanism、authorization_mode=explicit user goal。
  acceptance_eligible=false、release_proof=false、direct_merge=falseを維持する。
- 一次wire参照: Linux include/uapi/linux/virtio_iommu.h、QEMU v11.0.1
  hw/virtio/virtio-iommu.cとhw/arm/virt.c。PROBE prefix72byte、properties後のtailを使用。

実guest診断: PROBE endpoint0/24の2要求が完了し、reset0/PCI BME停止
を確認後に21ページをallocatorへ返却。35.124秒/exit0/timeoutなし、Dawn表示。
現probe-only callerはaarch64 initのみ。次のauthoritative runtimeでqueueを保持する経路へ
接続した時点で、resetして終了するboot診断経路は原子的に置換する。古いresponse/別incarnation
をactivation receiptへ流用しない。現時点で全結果はdiagnostic/release非適格である。

## 2026-09-28: capability controlと実attachの接続slice

- Contract: installed initial-pair receipt → exact bootstrap execution identity
  → typed IOMMU root capability → endpoint/domain resource authority → bounded ATTACH
  → binding publication → exact DETACH → typed resource retirement。user DMAは未有効化。
- Kernel側ではservice選択をしない。OrchestratorOSがmetadataから入力endpointを選ぶ。
  domain番号はdeviceが広告した範囲内の独立counterで、PIDを入力にしない。
- Root identityの設定はactual installed pairをfirst dispatch前に再検証して行う。
  sealed BootInfoの書換えやPIDだけの特権判定を使わない。
- Resource class0x0FをIOMMU専用のroot/endpoint/domain/bindingに使用する。
  generic claimは既に禁止。grant/transfer/drop/mapもtyped lifecycle専用へ揃え、
  既存0x08との共通predicateをtyped_resource_generic_operation_denied_v2へ原子的に置換する。
  互換aliasやtype0x06/07転用なし。
- ABI: optional AArch64 feature bit24、syscall637、iommu_controlのversion2固定request/reply。
  callerはcapabilityのみを権限として渡し、hardware domain/PIDのscalar指定を受理しない。
- Lock/custody: input RES dependency pins → CAP_TABLES guard → IOMMU runtime。
  hidden output publicationは同じCAP guardを消費し、hardware effect後に再取得する隙間を作らない。
  user requestはowned copy、outputは既存MappingLeaseでprepareし、commit後はinfallible copyのみ。
- 未知attach/detachはendpoint/domain/bindingをquarantineし、bindingを新規公開しない。
  保持したRES依存とhardware identityを捨てず、同一要求を再送しない。
- 正負test: wrong holder/MAC/kind/generation/scope、generic mutator拒否、duplicate attach、
  busy release、missing reply、unknown outcome、実RES/Cap publication/retirement。
- 実観測: Orchestratorの入力endpoint選択→domain作成→attach/detach→資源退役のlocal診断。
  旧probe-only bootはretained runtimeへ置換し、旧response/別incarnationを流用しない。
- 範囲: ABI/cap/kernel IOMMU/bootstrap/syscall/Orchestrator。storage/inputのdevice policyをKernelへ移さない。
- unknown/new hang/authority不明で停止。
  regression一次証跡時のみgit revert、anchor c61542040。effect_class=owned local guest mechanism、
  authorization_mode=explicit user IOMMU goal。release_proof=false/direct_merge=falseを維持する。
- 残不足: delegation/owner-exit、positive/negative DMA、event fault queue、activation receipt、
  DMA consumerと実入力/GPU/storage、formal presentable-surface。新authorityをrelease proofとは扱わない。

実接続結果: aarch64の起動でOrchestratorからcapability取得、endpoint24/domain1の
attach/detach、資源退役を診断した。別の起動のQEMU traceも同じ操作を観測。
現callerは初期Orchestratorのdiagnostic attach-cycleであり、service delegation/activation導入時に
置換する。owner-exit/hotplugを受入済みとせず、全結果はdiagnostic/release非適格のまま。

## 2026-09-30: exact DMA input guardとMAP transport

- c0e90eafcで、aarch64 retained queueにMAP/UNMAP dispatchを実装。x86とexact
  route ledger/wireを共有する。hardware ACKがhealthyな時だけsoftware routeを更新し、
  MAP前にUNMAP枠を確保してDETACH予約とも合算する。unknownの自動再送/head再利用なし。
- このtransportにはまだaarch64 production DMA callerがなく、実guest MAP/UNMAP、
  event fault queue、negative isolation/activation receipt、service/device delegationは未完。
  transport/attach readinessだけでHardwareEnforcedを公開しない。
- DMAの現callerは両archでページごとのcontains_exactと出力reserveの間にCapTableを
  解放していた。exact RES pins→one CAP_TABLES guard→pending DMA claim/row→hidden
  output→bounded MAP→publication/rollbackに変更する。出力予約はinput guardを消費し、
  CAP_TABLESを取り直さない。execution publication frontierはguard取得前に確認する。
- pending DMAの権限は保持中のResClaimPublicationCustodyから取得する。公開済みRESを
  探すambient lookupや、PIDからhardware domainを作る代用はしない。page pinsはactual
  holder/MAC/ownerを検証し、unknown時のbacking custodyは既存quarantineへ保持する。
- unique resource集合はsort→conflicting incarnation拒否→dedupで構築し、保持pin集合の
  検証にはbinary searchを使う。caller operand順とpin acquisitionのcanonical順を分ける。
  16,384件の整理で旧二重scan34,711µs→63µsをhost診断観測。部分処理の比較であり、
  syscall全体やlive受入の速度・成功を意味しない。
- 新テストがguard保持中のgeneration関数再取得を再現した。該当owned testを終了し、
  確認をinput capture前へ移して恒久修正。偽MAC/holder欠落、同guardでのoutput予約、
  Disabled時の公開拒否、rollback後のRES/pin退役を実際のCapTableで検証する。
- anchor c0e90eafc。
  新hang/unknown/ownership不明で停止。rollbackは回帰一次情報時のみgit revert。
  Kernelはresource protection/multiplexingのみ。device policyはOrchestrator/libOSに維持。
  acceptance_eligible=false、release_proof=false、direct_merge=falseを維持する。

## 2026-09-30: 実binding/所有pageのMAP→UNMAP

ABI0x001B/optional aarch64 feature25、syscall637固定request64/reply80に
MAP_PAGE(8)/UNMAP_PAGE(9)/kind5を追加。initial-rootのみ。actual bindingとowner RAM
capabilityからidentity IOVAを導出し、type0x0Fのcontrol mappingをhidden予約する。
これはDMA region grantではなく、device access/HardwareEnforcedの条件を緩めない。

MAP完了後はactual page dependencyとcommand identityを保持、mapping中のparent detach
とreleaseを拒否。UNMAPは同じmapping identityのhealthy completionを要求する。
unknownはunpublished/quarantined mappingとpage/bindingを保持してruntimeを閉じる。
既存request queue/ledger/cleanup command予約を使い、別transport/再送/resetを作らない。
Orchestratorは既存636/CLAIMでscratch RAMを確保・観測し、map/unmap/control退役の
完了後だけ501でRAMを返却。malformed/unknownのledgerを保持し、再割当しない。

正負test: wrong holder/kind/MAC、busy detach/release、page reuse拒否、exact unmap identity、
duplicate unmap、unknown MAPの未公開/保持/no replay。RAM allocatorは既存機構のみ。
実guest: QEMU既設traceでdomain1、IOVA/physical
0x5be19000–0x5be19fffのMAP/UNMAP/unmap_doneを診断。Orchestratorはendpoint24/domain1/
binding generation32、control退役とscratch revoke0を診断。20.112秒/exit0/timeoutなし。
Dawn画像保存（visual timeline desktop7.3秒）。image/serial/host traceはformal proofではない。
run-metaはbase360b69272+dirtyのまま保持、後のcommitへ上書きしない。

範囲: ABI/cap/IOMMU authority/Orchestrator。Kernelはresource mechanismのみ。
rollback anchor360b69272。
unknown/new hang/authority/cleanup不明で停止。effect_class=owned local guest mechanism、
authorization_mode=explicit user IOMMU goal。acceptance_eligible=false/release_proof=false/
direct_merge=false。full-range binding DMA caller、fault/negative isolation/activation、
service/device delegation、actual input/GPU/block/formal presentable-surfaceは未完。

## 2026-09-30: aarch64 fault event queue

Controller queue1に32個/24-byteのdevice-written event bufferを配置し、queue0と同じ
coherent/owned allocationに保持する。両queueのsize/address/enable readback後だけ
controller BME/DriverOkを有効にする。reset/BME停止の両方を確認するまで全ページを保持。
別allocator/quarantine ownerやhead再利用、fault discard/reset/retryは作らない。

命令の前・待機中・正常completion後に実used ringを読む。coalesced completionは
bounded batchとして全actual entriesを保存。head/length/index/reuse/sentinelを検証し、
actual payload digest、incarnation、ordinal、endpoint/flags/address-validを保持。
reserved fieldsはVirtio受信規約に従い無視し、raw digestは維持。address-valid無しは
addressを捏造しない。malformed/rejected metadataも保持。unexpected faultはtransport
admissionを閉じる。要求前は未作用拒否、要求後はunknownまたはcommitted+invalidatedとし、
既存mapping/backing custodyを維持する。event queueだけでHardwareEnforcedを公開しない。

Host decoder/layout/duplicate/gap/short/overflow/unwritten/finite32bufferの正負4testがpass。
aarch64のlocal診断はfault queue ready、既存MAP/UNMAP/scratch revoke0、
Dawn表示。20.131秒/exit0/timeoutなし。実fault producer/negative windowはまだ無い。
画像のdesktop6.6秒はvisual diagnosticでformal presentable-surface/activationではない。

wire一次情報: [Linux UAPI](https://raw.githubusercontent.com/torvalds/linux/master/include/uapi/linux/virtio_iommu.h)、
[QEMU v11.0.1](https://raw.githubusercontent.com/qemu/qemu/v11.0.1/hw/virtio/virtio-iommu.c)。
anchor e9fe3135e。
Kernel hardware protection mechanismのみ。unknown/new hang/ownership/cleanup不明で停止。
release_proof=false/direct_merge=false/acceptance_eligible=falseを維持。actual device DMA、
exact negative fault window/activation、full-range binding DMAとservice/device delegationは未完。

## 2026-09-30: endpoint CPU BARのactual ownership

boot controllerのall-unassigned契約は維持し、共通BAR transactionにendpoint入口を追加。
actual retained AssignedFunctionのBAR words/COMMAND/identityをreadbackし、unknown
assigned peerを拒否。occupied rangesの外側へaligned first-fit、既存peerを書かない。
controllerのBME状態はboot owner roleからのみ許容し、targetはCPU MEM decodeだけで
BME/PIO無効。opaque endpoint device configは任意device固有minimumをKernelで決めない。
controller consumerの40byte minimumは別途保持する。

initial-root OPEN_ENDPOINTでactual claim/hidden Cap reservation後にPCI CPU資源を確保。
exact endpoint resource ResId/incarnationへrange ownerを結合し、user cap公開はknown success
の最後。binding active時のrelease禁止。releaseはBAR/COMMAND復元確認後にtyped Cap/RESを
退役。restore unknownはaperture registryとruntimeをquarantine、owner/failed keyを保持。
ユーザーMMIO projection/IRQ/DMA/BME/service PID policyの追加はまだない。

9host tests（new endpoint3）：controller preservation/disjoint range、peer/target drift拒否、
opaque windowsとevery write prefix before/after effectのexact target restoration。
aarch64の診断はendpoint24 BAR4=0x10008000/16384のCPU割当、既存
attach/map/unmap/retireとscratch revoke0を診断。release後QMPはkeyboard BAR未割当、
controller BAR0x10000000/16384を維持。20.141秒/exit0/timeoutなし、Dawn visual7.0秒。
image/serial/QMPはdiagnosticで、actual device DMA/isolation/activation/presentable-surfaceではない。

anchor82eed52c9。
Kernelはhardware range protection/resource multiplexingのみ。新hang/unknown/authority/
cleanup不明で停止、回帰一次情報時のみgit revert。release_proof=false/direct_merge=false/
acceptance_eligible=false。次はgeneration-bound MMIO/IRQ projectionとservice/device DMA。

## 2026-09-30 CPU BAR consumer lifetime / pre-effect Busy

actual AssignedFunctionの保持領域をBAR効果前に確保し、Kernel CPU common-register
readをmove-only windowへ結合した。consumerが残るrestoreはconfig read/write前に
ConsumerBusyで拒否する。restoreはexclusive ownerを要求し、PCI registry lockの下で
実行する。Arc参照数は物理的な保持の補助であり、PTE/TLBI退役証明ではない。

CPU検査失敗はwindow解放後に同じexact restoreを通す。known successだけ元の検査
errorを返し、unknownは公開せずregistry/failed keyをquarantineする。未公開local
assignmentの保存を主張しない。IOMMU adapter/Runtimeはpre-effect Busyを保全し、
endpointのRES incarnation/publication/cpu_activeとlane healthを変更しない。

closure fields: obtained=Kernel CPU range保持と無作用Busyの保全;
remaining=typed foreign MMIO provenance、target PTE/UNPROJECT/group-exit terminal、
status-only ABI/self QUERY、実service read、IRQ/DMA/input/GPU/block/presentable-surface;
files=pci_controller_core.rs/pci.rs/iommu/authority.rs/cap/table.rs;
failure=consumer中の早期BAR復元、Busyの誤quarantine、CPU検査失敗のrollback不足;
positive_negative=core12pass（既存9+新3）、実RES/CapTable case1pass、aarch64 production
binary compile pass; evidence=out/review/pci-cpu-retention-20260930;
stop=unknown/authority drift/timeout/unclean custody;
rollback=回帰一次情報時だけgit revert（base da8d84a9b）。

読み取り専用の設計・差分レビューを実施。
root F/endpoint F/target root Eの単一CAP batch、出力pointerなしmutationと別QUERY、
foreign provenance、known descriptor/TLBI terminalを推奨。新PTEの公開はunmapと
target exitを接続してから行う。最初はshared-root/fork/CLONE_VM継承を拒否する。
このCPU-only sliceは新ABI・user mapping・DMA enforcementを広告しない。

Kernel substrateのためhotloadは非適用。初回feedbackは正規入口を利用し、source
inventory driftを検出した。4ownerの実差分と追加fixtureだけ基準へ反映し、backflow
count/negative corpusは維持する。同scope work-queue/continuousの二重実行はしない。
release_proof=false/direct_merge=false。host検証と後続live受入を分ける。

## 2026-10-01: foreign endpoint MMIOとreceiverの縦接続

endpoint CPU BARのactual range/parent RESをforeign borrowとして保持し、target所有Frame
のPFN equality/RES censusとは分離した。syscall638/ABI0x001CはPROJECT/UNPROJECTを
status-onlyとし、QUERYはreceiver自身のexact address identity/generationだけを返す。
R/RWのDevice/NX、page完全包含、最大16page、canonical L1=12/13を要求する。
Kernelはrange/PTE保護・寿命・最小機構のみ。デバイス選択/receiver/admission/初期dispatch
とcleanup policyはlibOSに置く。Device/unknown MAIR属性を一般usercopyへ通さない。

generic munmap/mprotect/MapTx/replacement/fork/CLONE_VMは効果前に拒否する。
単一projection Arcと親pin/rangeを保持し、UNPROJECT/last-root/closed-image teardownの
known descriptor/TLBI suffixだけがleaf ledgerを消費する。RELEASEはこのprivate terminal
を独立に検査してから親pin/rangeを解放しBARを復元する。Arc数/Drop/PID不存在は証拠に
しない。peer wait後のstatus不在はreadiness候補だけであり、Kernel guardを省略しない。
known Busyは所有権を保全、unknownはquarantineして効果を再送しない。

receiverは独立endpoint_mmio_probe KEXのLinux EndpointBound。current buildのexact
bytes/digestとstrict stdout sinkに限定したprivate seq-bound admissionを保持し、permit付き
commit後/scheduler公開前にPROJECTする。実ProcCapから借用したtarget rootを使い、PID
からtokenを再構成しない。self QUERY→EL0 u32 read→88byte binary stdout→exitを既存
tracked response/cleanupとone-shot initial dispatchへ接続。Native exitのdemo停止stubは
このreceiverで使わず、既存Linux process lifecycle契約を使う。Root自身のreadで閉じない。

live07は35.22秒/exit0/timeoutなし。CPU read/output/exit0はserial
補助診断であり、QMPはkeyboard BAR1/BAR4未割当への復元/controller BAR4保持を観測。
新EL0例外は再発しなかった。前runの不正VA/dispatch欠落/Native番号誤用は保存し、
canonical rangeの全L1/alias/越境guardとresponse-bound one-shot検査を追加した。
CPU recordは新KLog2 diagnostic eventと専用token-free initial-export windowで同build
image/PID/trace/req_seq/actor/prod/postureとdurable ACK/guest cursorを照合する。
cpu-capture-02はsource17630d75...の同run PID4103/seq9/imageed3e64f0...の
88byte CPU readとexit0をKLog2で回収。10chunks/5,824bytes/events1–42、10ACKsと
post-ACK guest cursor960、QEMU正常終了/cleanup完了を検証した。payload digestは
2429e0ee3049f093885d4942efa0f3337b26bb899171bd46d5e32190141410c5。
stream_completed=falseの局所診断で、parent restoreの同run証跡やDMA受入ではない。
最終required gatesはpending。元surface-capture VM08/hello-hotload VM03は25参照digest
一致のread-backのみで、再実行/受入再発行や現HEAD/releaseへの範囲拡張はしていない。

evidence=out/review/endpoint-mmio-20260930; obtained=foreign PTE/receiver/known parent
restoreの実装とstructured CPU read局所診断; remaining=same-run UNPROJECT/final gates,
range DMA/IRQ/service delegation/negative fault/isolation/activation/input/GPU/block/presentable-surface;
files=abi/Kernel memory+PCI+IOMMU+syscall/libOS receiver/xtask capture;
failure=early restore, generic bypass, stale identity, missing dispatch, wrong runtime ABI,
peer status consumption; positive_negative=core/ABI/Orchestrator/DisplayOS/codec/window scoped
regressions at recorded sources; stop=unknown/authority/deadline/unclean cleanup;
rollback=primary regression確認時のみgit revert（anchor12acf3e37）。

Kernel/ABI変更のためhotloadは非適用。最初のfast feedbackはsource inventory driftを
fail-closedで検出。scope固定のためwork-queue/continuousを重複実行しない。Obsidian config
不在でmemory update skip。受入未完、acceptance_eligible=false/release_proof=false/
direct_merge=false、Goal1–4/A–G/GT1/Lean hold/old unknown no-replayを維持する。

凍結基準は実差分だけ追随する。Common公開面には純粋な152byte diagnostic decoder
1関数を追加し、権限やproof eligibilityを返さない。Linux personalityはforeign MMIOの
fork/CLONE_VM効果前拒否8行だけ増加し、baseline/targetとも48,463、余白0を維持。
ABI minor rollbackの負例を0x001Cへ追随させ、aarch64-only syscall638を分類した。
canonical cycle-02はxtask回帰4件でexit78として保全。修正後boundary244pass/6ignoredと
arch syscall1passを確認したが、失敗cycleを成功へ書換えず、最終cycleとstrict required
boundaryを別に保持する。required descendant-containedはchild起動前に
containerization_lifecycle_command_shape_invalid/exit78でblocked。診断classへdowngradeしない。

## 2026-10-01: same-run UNPROJECTと次のvirtio-gpu順序

ユーザーはMMIOの対応後にvirtio-gpuの完遂を次の重点とするよう指示した。DMA authorityを
迂回せず、実GPU deviceのqueue completion/合成/カーソル/差分presentを完了条件にする。
まずMMIO receiverからの世代番号返却と明示UNPROJECTを既存制御IPCへ接続する。

Contract: exact-build/strict-sink spawnを親が一度だけPROJECTする。receiverはself QUERY/
readの88byteを専用stdoutへ送り、既存Linux nanosleepの10秒park後にself QUERYで撤去を確認する。DisplayOSは
tracked spawnのPID/trace/seq/imageとlossless出力を照合し、固定CTL1 opcodeの144byte
reportを既存producer-isolated Spawn controlへ一度だけ送る。Orchestratorはprivate
consumer endpoint contextを消費し、held ownerのidentityと照合してUNPROJECTを要求する。
使用するtarget rootはactual ProcCapから借用した既存capabilityで、PID/世代番号/reportから
権限を再構成しない。Kernel syscall638のstatus-only契約とknown descriptor/TLBI guardは不変。

制御成功応答はUNPROJECT後のknown parent endpoint/root RELEASEまで完了した後に返す。
既存Kernelのprivate known-terminal/RES pin guardとPCI BAR/commandの実restore/readbackを
必須にし、child exitを待つだけではrestore成功にしない。既知Busyはcustodyを保持し、
未知releaseはquarantine。成功済endpointはphaseに記録し、root Busy後も再送しない。
成功応答とreceiverの撤去後self QUERY拒否/exit0を同run KLog2 diagnostic eventへ束縛する。
QUERY拒否だけをUNPROJECT/TLBI証拠にしない。missing context、wrong identity/image/seq、
duplicate、late/conflicting response、output loss、deadline、unknown statusはfail-closed。
Unknownでは効果を再送せずcapabilitiesをquarantine、known pre-effect Busyでは所有権を保持。
親のendpoint/root RELEASEは既存known terminal guardに従い、解放済endpointを再送しない。

scope=ABI service-control wire/libOS probe+control/xtask window。Kernelへのprotocol/policy追加なし。
positive/negative host corpusと
正規PCI profileのsame-run raw event/ACK/cursor/cleanupを回収する。CPU/DMA/GPU/releaseの受入は
区別し、diagnostic flagsを保持する。固定surface-capture/hello-hotloadは再実行/再発行しない。

capture-02/03のraw invalidation reason0x4d010010は実Kernel EBUSYを示した。
既存Linux101の10秒parkでも同じ拒否となり、EL0 readerだけが原因という仮説は未確認。
待機時間を延長せず、hint/yield/retryを足さない。2026-10-01の
読み取り専用レビューと一次コードで、UNPROJECTの複製メタデータがremove_overlapsにより
page_backingsを先に削除し、続く必須take_page_backingで必ず拒否される不具合を確認した。
libOSでは内部メタデータの順序を修正できないため、Kernelの最小機構修正を行う。

Contract/state: exact target writer/MappingLease/RES/cap custody→元recordのforeign receiptと
実PTEの照合→複製recordから各receiptを取得→VMA pruning→descriptor transaction/TLBI→
record publication→known leaf retirement。pruningを全leaf検査後かつapply前に移す。
既存の個別receipt、PTE一致、排他、cap revalidation、known terminal条件は削除しない。
失敗では複製recordを捨て、元recordを公開変更しない。失敗Dropの防御的TLBIがあり得るため、
「全effectゼロ」ではなくdescriptor mutation前の拒否と区別する。旧順序の再混入を拒否する
host regressionとsame-run raw event/ACK/cursorを確認する。新たなKernel診断経路は追加しない。

Kernel writer成功とknown descriptor/TLBI suffixを条件にし、待機時間だけで成功にしない。
復帰後EPERM単独ではなくexact control success/seq/trace/CPU record/exit0/ACKを要求する。
失敗はtyped invalidation、未知効果は再送なし、cap custodyは保持する。capture-03がこの
stageまで到達したかはraw EBUSYだけでは断定せず、修正後のsame-run結果で確認する。

結果: order修正後capture-04は明示UNPROJECT/receiver exitまで成功。parent releaseを
成功応答へ接続した新sourceのcapture-05は同runでCPU read/UNPROJECT/known parent
RELEASE/PCI restore readback/self QUERY拒否/exit0を回収した。source=f8b0f6709d132fa2c13340cbb2cceea24d0bc6aa082d176627c90b97501a79b0、
Kernel=23ec9c82ff16613cfac6d44b8216fd9cf529dbf8c40ea3ce6fccb112e27d9f19。
13chunks/7432bytes/ACK cursor1248、capture/QEMU/cleanup errors=null。
artifact=capture-05/initial-export-capture.json、digest=832cdc315e6d7663db2a6b536516ce344b63c2900c01a1fb74f2eb33a481824d。
新176byte pure diagnostic decoderのCommon surface追加は固定windowのコピー/照合のみ。
owner=this plan、removal=固定probe退役時、compatibility shimなし。host metadata2pass、
parent/private-context9pass、再レビューで承認。全てnon-proof diagnostic postureを保つ。
RELEASE Busyは実BAR close後のRES retirementでも起こり得るため、全てpre-effectとは
呼ばず「既知の進捗を保持するBusy」とする。Kernelのcpu_active=falseとlibOSの
EndpointRetiredが完了済効果の再送を防ぎ、未知結果はquarantine。旧failed captureと
固定surface-capture/hello-hotload受入は変更しない。MMIO local gate/commitを終えてからvirtio-gpuへ進む。

---
doc_id: ADR-EXECUTION-GENERATION-COHORT-V1-2026-07-25
type: architecture
title: Execution Generation Cohort V1
status: phase5_t0_t2_local_mechanism_complete_phase6_activation_pending
owner:
  - architecture
  - abi
  - kernel
  - orchestratoros
  - libos
  - proof
version: 2026-07-29
source_of_truth: docs/goal.md
depends_on:
  - docs/architecture/decisions/adr-flight-linearization-v1.md
  - docs/plans/address-space-mapping-transaction-v1.md
  - docs/plans/producer-isolated-spsc-transport-v1.md
  - docs/plans/linux-process-lifecycle-transport-v1.md
  - docs/plans/spawn-producer-isolated-transport-v3.md
applies_to:
  - abi/src/bootinfo.rs
  - abi/src/cap.rs
  - abi/src/execution_creation.rs
  - abi/src/spawn.rs
  - kernel/src/cap/**
  - kernel/src/event/**
  - kernel/src/memory/**
  - kernel/src/proc/**
  - libraryOS/common/src/**
  - libraryOS/linux_compat/src/**
  - libraryOS/orchestratoros/src/**
  - libraryOS/displayos/src/**
  - libraryOS/ioos/src/**
related_tests:
  - abi/src/bootinfo.rs
  - abi/src/spawn.rs
  - kernel/src/mapping_lease_core_lib.rs
  - libraryOS/orchestratoros/src/spawn_server/bootstrap_ring_transport.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: 7e118b89d1314a1ba46f8f3ce04339df27da20e4
  ci_job: local-build-flight-broker
  artifact_root: out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# Execution Generation Cohort V1

## 1. Status and decision

This ADR freezes the common construction contract for lifecycle and Spawn.
Phase 5 T0-T2 local mechanism work is complete at
`7e118b89d1314a1ba46f8f3ce04339df27da20e4`: bounded unpublished-generation
custody, exact paired BootInfo construction and read-only seal, retained
endpoint/local-projection verification, strict libOS parsing, frozen runtime
wire, and the private disconnected SPSC state machine. Its designated local
diagnostic bundle is
`out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json`; focused
`libos_common` is `20/20` and full `libos_common` is `233/233`. The exact clean
detached local-diagnostic snapshot is
`7411e49d102a59b959bb3c4ee6cfd8f97ee144f9` (tree
`bc4f18cf244494bdb6b0a5d80731903643ec6906`, source generation
`eac8c1c4fa50363b08720687f961af3fb73137b30c5f24b1dd1d4aae016a3943`).
The bundle records seven green authority-free local diagnostics, while the
canonical static gate remains open because snapshot `fmt` is non-green,
canonical `xtask test` is absent, and the `descendant-contained` boundary gate
is typed blocked before child start.

These mechanisms have production constructor, port implementation, and caller
counts of zero. They are not runtime/live evidence and remain ineligible for
acceptance and release proof. This ADR does not claim the production lifecycle
profile, product roundtrip, ABI activation, production-origin transition, or
service-generation selection. Both architecture target-binary compile checks
also remain diagnostic because debug missing-embed stubs do not prove actual
embedded user programs. The ignored rootfs digest is recorded but was not
bound into the broker action identity, so this ADR does not claim exact
external-input compile proof or exclude a cache hit for those historical
attempts.

Commit `5d0f3d588c5289770b094bc6ddee0ca55dbe294a` permanently closes that
external-input identity gap. Its clean detached tree
`3a339b423ba224d4ebf3d005a165d13e5e469422` and source generation
`5aa8f27af9bb4c8e065a5d77d31e1c13fb035e64a5f4bea1f31fb05f0534fb08`
bind the regular-file byte digest, bounded size, metadata fences, action
identity, Kernel build-script recheck, and xtask cache fingerprint for
`dist/compat/rootfs.cpio`. The review bundle is
`out/review/phase5-external-rootfs-flight-identity-v1/manifest.json`; it
records the direct-Cargo negative corpus, three focused Rust guards, and host,
x86_64, and AArch64 compile checks with rootfs SHA-256
`b44d5c4725f4b0730da725e3dd322c44de5b4e713052b552f6df3a0ac4a7f616`.
These are still authority-free local diagnostics. They do not repair the
repository-wide `fmt` baseline, supply canonical `xtask test`, activate a
descendant-contained domain, prove an embedded image, or change acceptance or
release authority.

The decision is:

> Build a complete execution generation while it is invisible, seal every
> authority, BootInfo range, endpoint, and receipt, prepare one opaque selector
> token and exact admission set, then publish both through one generic commit
> linearization point.

Lifecycle and Spawn V3 are profiles of one bounded cohort mechanism, not
independent page-grant, BootInfo, and service-publication projects. V1 supports
at most three participants:

- lifecycle initial-registration profile: two participants;
- Spawn V3 service profile: DisplayOS, IOOS, and OrchestratorOS.

A variably sized general-purpose transaction is a non-goal for V1.

The current implementation remains below activation. Type `0x08` is frozen as
the Kernel-minted protected endpoint class and generic/cross-kind paths are
denied; the exact target CapSlot/RES/EventTx/MappingLease, paired BootInfo seal,
retained verification, and libOS runtime mechanisms are present locally.
Production usage of `ProducerIsolatedSpscBootGrantV1` remains zero because no
production constructor, port, or caller exists. Construction origin therefore
remains zero, feature bit 15 stays off on both architectures, syscalls
625..631 remain explicit `ENOSYS`, and all proof flags remain false.

## 2. Exokernel boundary and ownership split

Kernel owns generic mechanism only:

- reserve unpublished full-PID and address-space generations;
- retain exact allocator, page, capability, and mapping custody;
- install fixed protected mappings and exact EventTx projections;
- seal an exact BootInfo leaf/page range read-only;
- keep runnable admission closed;
- mint a policy-free `PreparedOpaqueSelectorTokenV1` for one generic selector
  cell without interpreting its payload;
- prepare one exact bounded admission set;
- publish the opaque selector token and admission set through one
  `GenericCohortCommitV1` record/epoch;
- revoke, quarantine, and retire exact generations.

Kernel does not know DisplayOS, IOOS, LinuxCompat, Spawn, service roles, route
names, retry policy, payload schemas, or which service generation should win.

OrchestratorOS/libOS owns policy:

- choose the participant set and profile;
- assign producer/consumer roles and fixed virtual windows;
- encode one complete service-selector tuple as an opaque payload and request a
  prepared selector token;
- quiesce the previous generation;
- invoke the single generic cohort commit;
- decide response routing, retry/quarantine policy, and retirement ordering.

`ExecutionGenerationCohortV1` is therefore an OrchestratorOS/libOS policy owner
composed from generic Kernel move-only owners. The Kernel API may accept a
bounded opaque set of at most three generations and an opaque prepared selector
token, but it never parses a service selector, service name, role, or route.

The only observable commit is:

```text
all generations/endpoints/seals hidden
  -> PreparedOpaqueSelectorTokenV1
  +  PreparedAdmissionSetV1
  +  preallocated GenericCohortCommitV1 record
  -> Kernel validation with mutation-zero failure
  -> one commit-record CAS publishes one new cohort epoch
     [sole linearization point]
  -> route readers and scheduler admission readers resolve the same record/epoch
  -> digest-bound terminal receipt records the already-authoritative commit
```

Selector and admission are not separate mutable publications. Both views are
indirections through the same current commit record. Before the CAS, both
resolve the old epoch; after the CAS, both resolve the new epoch. There is no
observable `selector=new/admission=closed` or
`selector=old/admission=runnable` state.

All allocation, payload copy, validation, and receipt capacity are complete
before the CAS. After it, only receipt materialization is allowed; receipt I/O
failure cannot change the authoritative state and can be recovered by querying
the exact commit epoch. A hardware-integrity contradiction after the CAS enters
`Poisoned` while retaining all custody, but it is never classified as a partial
selector/admission commit.

## 3. Composed move-only owners

### 3.1 `UnpublishedProcessGenerationV1`

Owns one non-runnable process generation:

```text
full PID
address-space/root generation
staged ProcMem and allocator/RES custody
CapTable reservation and generation
exact BootInfo storage
closed runnable permit
AddressSpaceMappingTransactionV1
```

`AddressSpaceMappingTransactionV1` remains the exact descriptor owner. This ADR
does not move ProcMem, allocator, RES, Linux policy, or service policy into that
lower transaction.

### 3.2 `ProtectedEndpointConstructionV1`

Owns one complete endpoint before activation:

```text
retained endpoint owner
four SpscRegionProjection objects
four exact retained PHYS_PAGE extents
two split EventTx directions
two target four-range MappingLeases
exact target CapSlots
endpoint generation and digests
```

The canonical endpoint has exactly four disjoint regions and one sole writer
per region:

| Region | Producer | Consumer | Sole writer |
| --- | --- | --- | --- |
| request data + tail | `R|W|M` | `R|M` | producer |
| request ACK + head + invalidation | `R|M` | `R|W|M` | consumer |
| response data + tail | `R|M` | `R|W|M` | consumer |
| response ACK + head + invalidation | `R|W|M` | `R|M` | producer |

Request EventTx is producer exactly `W` to consumer exactly `R|S`. Response
EventTx is consumer exactly `W` to producer exactly `R|S`. No projection is
delegable. A role bit in shared memory, same-rights `exo_grant`, combined
`R|W|D|S` EventTx capability, target PHYS_PAGE token, or copied capability is
not this construction.

Each target receives exactly six CapSlots: four protected-region projections
and two EventTx projections. Each target mapping is one Kernel-owned
MappingLease with exactly four ordered ranges and four physical spans.

Generic claim, grant, transfer, drop, and page-map paths reject protected
endpoint resource type `0x08`. Mapping accepts only immutable object kind
`SpscRegionProjection`; the S-only `ExecutionLifecycleBinding` cannot be
mapped, and a region projection cannot be consumed by lifecycle BIND.

### 3.3 `BootInfoSealV1`

BootInfo is written once while the process generation is unpublished. The seal
receipt binds:

```text
full PID
root generation
exact BootInfo UVA and page count
content digest
mapping receipt digest
read-only permission transition
shootdown sequence
```

Each participant receives a dedicated collision-free exact leaf/page range.
The AArch64 current user-writable 2 MiB BootInfo block cannot be broadly
downgraded because adjacent mutable data may share it. Both AArch64 and x86_64
must provide an exact seal and readback receipt. Returning an existing mapping
without validating the exact range, permissions, content digest, and root
generation is not a seal.

BootInfo is delivery and correlation, not ambient authority. A local parser
verifies its target-local projection digest and obtains the common endpoint
digest from exact live CapSlot/RES generations plus a typed Kernel verification
receipt. Peer-provided token bytes are untrusted.

### 3.4 `ExecutionGenerationCohortV1`

The policy owner retains:

```text
1..=3 unpublished participant owners
fixed endpoint set
PreparedOpaqueSelectorTokenV1
PreparedAdmissionSetV1
preallocated GenericCohortCommitV1 record
all seal/projection/mapping/EventTx receipts
```

It cannot be cloned, partially committed, or decomposed after `CommitReady`.

The prepared selector token binds:

```text
generic selector-cell identity and owner generation
expected current commit epoch
opaque before-payload digest
opaque after-payload digest and retained immutable bytes
single-use token generation
```

The admission set binds every full PID/root/CapTable generation, endpoint
generation, sealed BootInfo digest, runnable epoch, and the same proposed commit
epoch. The token and admission set cannot be committed independently. A token
replay, payload substitution, epoch drift, or set substitution is
mutation-zero.

## 4. State machine

```text
Draft
  -> ParticipantsReserved
  -> ResourcesReserved
  -> AddressSpacesProjected
  -> BootInfoBuilt
  -> BootInfoSealed
  -> EndpointsReady
  -> OpaqueSelectorPrepared
  -> AdmissionSetPrepared
  -> CommitReady
  -> Published
  -> Retiring
  -> Retired

Draft .. CommitReady
  -> FullyRolledBack

Published
  -> Poisoned
```

Every transition before the commit-record CAS may fail only as mutation-zero or
after exact full rollback. There is no separate selector/admission frontier.
After the CAS, the exact commit epoch determines the outcome; a missing
terminal artifact is reconstructed from that record. Only an actual
post-commit integrity contradiction enters `Poisoned`, retaining page, cap,
mapping, selector-token, admission-set, and generation custody.

The cohort receipt binds:

```text
schema = kagiroi.execution_generation_cohort.receipt.v1
profile = lifecycle_initial_registration | spawn_v3_service
```

- the exact schema and bounded profile;
- cohort identity and participant count;
- every participant full PID and root generation;
- CapTable generation;
- BootInfo content and mapping-receipt digest;
- endpoint and target-local projection digest;
- MappingLease receipts and exact virtual ranges;
- EventTx generation and directional rights;
- opaque selector cell/token generation and before/after payload digests;
- admission-set digest, generation, and runnable epoch;
- shared generic commit-record identity and epoch;
- commit sequence and terminal disposition.

## 5. Invariants

```text
Runnable(g)
  => BootInfoSealed(g)
     AND CapProjectionComplete(g)
     AND EndpointAdmissionComplete(g)

ActiveEndpoint(e)
  => for every participant p in e: BootInfoSealed(p, e)

SelectedCohort(c)
  => CompleteSelectorTuple(c)
     AND every participant is admitted by the same GenericCohortCommitV1 epoch

Published(c)
  => RouteVisible(c, commit_epoch)
     AND AdmissionVisible(c, commit_epoch)

RouteVisible(c, epoch)
  <=> AdmissionVisible(c, epoch)
  <=> CurrentGenericCohortCommit(epoch, c)
```

Additional invariants:

- no selector-new/admission-closed or selector-old/admission-new state exists;
- no participant executes before the single commit-record CAS;
- one process generation never contains V2 and V3 mappings or parsers;
- no live BootInfo append or rewrite exists;
- no partial selector tuple or partial admission set is observable;
- an old generation is diagnostic/non-acceptance before a replacement is
  selected;
- a failed unpublished replacement leaves the old quiesced generation or no
  new route, never a half-new accepted route.

### Trust and proof boundary

Full PID, root generation, CapSlot/RES generation, immutable Kernel registry
state, typed mapping/seal/EventTx receipts, prepared opaque selector token,
admission-set digest, and current generic commit epoch are authoritative only
for the exact transition they attest. Kernel does not trust or interpret the
opaque selector payload as policy. Shared-memory role fields, BootInfo peer
bytes, copied tokens, PIDs without generation, libOS self-report, serial text,
screenshots, and host-only artifacts are untrusted.

A cohort receipt is a local mechanism receipt. It does not by itself prove a
production caller, product messaging, acceptance, or governed release. This
ADR never changes `docs/goal.md`, production-origin counters, feature bits, or
the `acceptance_eligible=false` / `release_proof=false` boundary.

## 6. ABI activation sequence

ABI minor `0x0011` is a freeze milestone, not activation. It may reserve and
source-guard:

- protected endpoint type `0x08` after all generic callers are zero;
- immutable object kinds and exact rights;
- extent descriptors and fixed budgets;
- BootInfo record layout and endpoint profiles;
- compile-time size/offset checks.

`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` remains off at `0x0011`.

ABI minor `0x0012` activates only in the same coherent cutover that has:

- exact x86_64 and AArch64 BootInfo read-only seals;
- retained protected endpoint owner;
- exact target CapSlot projections;
- internal four-range MappingLease;
- split EventTx projection;
- lifecycle small profile;
- structured QEMU roundtrip;
- production origin `0 -> 1` from a real sealed constructor callsite;
- caller-zero and no-legacy source guards.

The BootInfo record allocation and ABI minor are separate namespaces and use
unambiguous identifiers:

```text
BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1 = 0x0012
EXO_ABI_MINOR_PROTECTED_ENDPOINT_ACTIVATION_V1 = 0x0012
```

Neither numeric equality grants activation.

## 7. Lifecycle profiles

Lifecycle connects in stages:

```text
L0 initial registration
LinuxCompat offer
  -> Orchestrator plan
  -> one-shot permit
  -> Kernel admitted-creator receipt, admission still closed
  -> LinuxCompat prepares registry payload without publishing it
  -> prepared registry ACK becomes the opaque selector token input
  -> one GenericCohortCommitV1 publishes registry visibility and admission

L1 TaskSpawnExecV1
exact parent + executable/argv digests + backend authority
  -> stdout endpoint
  -> exit receipt
  -> wait/reap ACK

L2 general lifecycle
clone/process/thread/replacement/signal/fault/wait/reap/group drain
```

`LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1` is derived by a source
guard from the real sealed constructor origin. It is never changed manually.

## 8. Spawn V3 cutover and legacy removal

The current production inventory accepts `SpawnRequestV1`, `SpawnRequestV2`,
and `SpawnRequestV3`. Some producers still construct V1 or V2, and the current
V3 handling path converts to V2 before executing V2 logic. Therefore a V3
transport alone is not a single V3 request contract.

The cutover order is:

1. implement a native V3 parser and execution path with no V2 downgrade;
2. migrate every DisplayOS, IOOS, AgentWorkspaceOS, shell/import, bootstrap,
   and other production producer to `SpawnRequestV3`;
3. prove production caller count zero for `SpawnRequestV1` and
   `SpawnRequestV2` constructors, parsers, and dispatch branches;
4. quiesce the old shared-writer transport generation and mark it
   `acceptance_eligible=false`;
5. build the unpublished DisplayOS/IOOS/OrchestratorOS V3 cohort and both
   protected endpoints;
6. commit the opaque V3 selector token and exact three-generation admission set
   through one `GenericCohortCommitV1` CAS;
7. revoke and retire the old generation;
8. delete V1/V2 request parsers, builders, downgrade paths, V2 transport
   mappings, and `BOOTREC_SPAWN_RING_CAPS`;
9. add negative source guards against their return.

Deletion targets are the legacy spawn request contracts
`SpawnRequestV1` and `SpawnRequestV2`. The separately scoped
`SPAWN_CONTROL_REQUEST_ABI_V1` control-message ABI and the current
`SpawnResponseV2` response payload are not renamed or deleted merely because
their identifiers contain V1/V2. `SpawnRequestV3` remains the single request
wire contract.

There is no dual-read, shadow parser, compatibility fallback, or same-generation
V2/V3 coexistence. Old V2 may coexist only as a quiesced,
diagnostic/non-acceptance rollback generation while V3 is still unpublished.

## 9. Dependency DAG

```text
B0 linearizable BuildFlightBroker
 |
G0 type 0x08 generic caller-zero
 |
G1 ABI 0x0011 contract freeze, feature OFF
 |
G2 unpublished process generation owner
 |
G3 exact BootInfo seals on x86_64 and AArch64
 |
G4 protected endpoint + split EventTx + internal MappingLease
 |
G5 generic Kernel bounded publication + libOS cohort policy
 |
L0 lifecycle initial-registration profile
 |
G6 ABI 0x0012 activation + production origin 0 -> 1
 |
L1 task spawn/exit/wait/reap vertical
 |
S0 Spawn V1/V2 caller migration + native V3 path
 |
S1 atomic V3 triple cutover + legacy deletion
 |
L2 general lifecycle
```

RemoteOps Channel V2 may be implemented in parallel after B0, but product fact
derivation depends on L1 and the product data-plane receipts as well.

## 10. Rollback and removal conditions

The design floor is
`ae4b0187b0626fdc279fe81b7ac396173a8f6cbe`; each implementation slice creates
a reviewed commit anchor. Rollback uses `git revert`.

Before the generic commit-record CAS, a failed cohort must prove complete rollback of
descriptors, BootInfo staging, CapSlots, extents, EventTx, MappingLeases, and
generation reservations. After the CAS, the commit epoch is authoritative and
receipt loss is recoverable from it. A true integrity contradiction is poisoned
and retained. It is never converted to success or repaired by re-enabling V2.

Legacy removal requires, in the same cutover series:

- replacement implementation and native callsites;
- production caller count zero;
- exact negative source guards;
- no alternate parser, map, BootInfo, or direct create path;
- old route quiesced and non-acceptance;
- recorded pre-removal rollback anchor;
- structured successful generic commit receipt binding one selector token,
  admission set, and commit epoch.

Rollback after legacy deletion disables the new path or fixes it forward. It
does not restore shared-writer V2, V1/V2 request parsing, live BootInfo
mutation, generic type-`0x08` transfer, or target PHYS_PAGE projection.

## 11. Required negative corpus

- failure injection at every fallible construction transition;
- only five target CapSlots available: mutation-zero;
- 17th local endpoint or system endpoint-capacity overflow;
- page budget overflow and fragmented physical extent;
- wrong full PID, stale root generation, or stale CapTable generation;
- wrong protected object kind, type, rights, generation, digest, or window;
- writable peer region or two writers for one region;
- generic claim/grant/transfer/drop/map of type `0x08`;
- mapped lifecycle binding or lifecycle BIND using a region projection;
- target PHYS_PAGE authority or same-rights grant substitution;
- duplicate BootInfo record, wrong length, or local/common digest mismatch;
- BootInfo mutation after seal;
- broad AArch64 2 MiB permission downgrade;
- endpoint active before every participant BootInfo is sealed;
- participant runnable before the generic commit-record CAS;
- selector-new/admission-closed, selector-old/admission-new, partial
  participant, or partial selector visibility;
- stale/replayed opaque selector token or substituted admission set;
- commit-record CAS failure, terminal receipt loss, and post-commit integrity
  contradiction;
- poison resource reuse;
- lifecycle registry failure before ACK;
- manual production-origin counter promotion;
- V1/V2/V3 dual-read, native V3-to-V2 downgrade, or same-generation V2/V3;
- old transport, parser, or direct-create path restored as fallback;
- timeout, scheduler nudge, serial marker, screenshot, host artifact, or local
  receipt promoted to acceptance or release proof.

## 12. Explicit non-goals

- no service policy or Spawn/Lifecycle parsing in Kernel;
- no public PinnedMappingLease activation through this ADR;
- no live process BootInfo mutation;
- no general lifecycle before the bounded L0/L1 profiles;
- no product-truth, acceptance-eligibility, or release-proof promotion in this
  docs slice.

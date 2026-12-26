---
doc_id: PLAN-SPAWN-PRODUCER-ISOLATED-TRANSPORT-V3-2026-07-19
type: plan
title: Spawn producer-isolated transport V3
status: active_contract_frozen_phase5_shared_mechanism_complete_phase6_lifecycle_precedes_spawn
owner:
  - architecture
  - orchestratoros
  - libos
  - proof
version: 2026-07-29
source_of_truth: docs/goal.md
applies_to:
  - abi/src/spawn.rs
  - abi/src/bootinfo.rs
  - abi/src/cap.rs
  - libraryOS/kagiroi_rt/src/spawn.rs
  - libraryOS/ioos/src/proc/spawn_ring_client.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/orchestratoros/src/spawn_server/bootstrap_ring_transport.rs
  - docs/specs/spawn_kex.md
  - docs/plans/producer-isolated-spsc-transport-v1.md
  - docs/goal.md
related_tests:
  - libraryOS/displayos/tests/shell_input_batch_contract_tests.rs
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

# Spawn producer-isolated transport V3

## Status

- status: active contract frozen; Phase 5 T0-T2 shared local mechanism complete;
  Phase 6 lifecycle profile and atomic ABI activation precede Spawn V3
- owner: OrchestratorOS / libOS transport / ABI / proof
- release_proof: false
- acceptance_eligible: false until the V3 negative corpus and live artifact close
- rollback anchor: `7e118b89d1314a1ba46f8f3ce04339df27da20e4`
  for the shared T0-T2 local mechanism; the Spawn V3 cutover requires a new
  pre-cutover anchor

## Problem

Spawn Ring V2 separates DisplayOS and IOOS with even/odd logical lanes, but all
participants map the same request and response pages writable.  The lane owner
field is shared-memory data, not authority.  Either producer can therefore
overwrite the other producer's entry or cursor.  V2 fixes concurrent cursor
ownership and response custody, but it does not provide Exokernel protection or
isolation between libOS producers.

V2 must not become release acceptance evidence. It is an implementation
milestone whose old service generation is quiesced as diagnostic/non-acceptance
while V3 is built in unpublished replacement generations, then removed only
after atomic V3 service-generation selection. V2 and V3 never coexist in one
process generation or as simultaneously accepted mappings, parsers, or wires.

## Replacement contract

The sole protection substrate is
[`ProducerIsolatedSpscTransportV1`](producer-isolated-spsc-transport-v1.md).
This plan owns only the Spawn payload/profile and cutover policy; it does not
define a second page-grant ABI, EventTx split, mapping constructor, BootInfo
record, or state machine. The shared contract reserves
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1=0x0012` and requires the exact
160-byte dual-digest, four-region/two-EventTx target projections.

The immutable kind registry names are exact:
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1=1` /
`SpscRegionProjection` and
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1=2` /
`ExecutionLifecycleBinding`. The stale
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion` pair is not an
alias and is rejected by source guards and parsers.

Kernel mechanism is limited to:

- four immutable kind-1 `SpscRegionProjection` objects of
  `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1=0x08` per endpoint, with opaque
  allocator IDs;
- one exact retained contiguous PHYS_PAGE extent per region, never projected
  as a target page capability;
- exactly four protected-region and two EventTx CapSlots per target;
- one exact four-range/four-span Kernel-owned MappingLease per target;
- exact EventTx capabilities for doorbells;
- mapping, ownership, generation, revocation, BootInfo sealing, and isolation
  enforcement;
- typed resource exhaustion and invalidation.

Generic claim, grant, transfer, drop, and page-map paths reject type `0x08`.
Region mapping accepts only immutable object kind 1
`SpscRegionProjection`; the kind-2 S-only `ExecutionLifecycleBinding` cannot be
mapped, and a projection cannot be consumed by BIND. Public
PinnedMappingLeaseV1 M0 remains feature-off and `ENOSYS`; it is not the Spawn
mapping owner.

Kernel must not select DisplayOS/IOOS routing policy, interpret spawn payloads,
or infer a producer role from a PID or shared-memory label.

OrchestratorOS/libOS policy owns:

- assignment of one disjoint request/response SPSC pair per producer endpoint;
- the endpoint-to-service routing table and response destination;
- bounded response backlog and retry/quarantine policy;
- producer-specific BootInfo authority projection and KEX correlation metadata;
- transport replacement and rollback policy.

Each endpoint is split by both producer identity and write authority. A
producer receives writable capability only for its request data/tail page and
its response ACK/head/invalidation page.  OrchestratorOS receives writable
capability only for the matching request ACK/head/invalidation page and
response data/tail page.  The opposite side may receive an exact read-only
projection, but no page has two writers and no participant can write another
producer's endpoint state.

```text
request data + tail       producer R|W|M    Orchestrator R|M
request ACK + head + inv  producer R|M      Orchestrator R|W|M
response data + tail      producer R|M      Orchestrator R|W|M
response ACK + head + inv producer R|W|M    Orchestrator R|M
```

Protected-region projections have no `D`, `T`, `S`, `X`, `A`, unknown, or
ambient rights.
Request EventTx is exactly producer `W` to Orchestrator `R|S`; response EventTx
is exactly Orchestrator `W` to producer `R|S`. Neither projection is
delegable. Current same-rights `exo_grant` cannot construct this result and is
not an implementation substitute.

The four protected regions, four retained extents, two target MappingLeases,
two EventTx directions, endpoint generation, and producer/Orchestrator
identities are one non-forgeable endpoint grant. A whole-ring RW grant, target
PHYS_PAGE token, role bit in shared memory, or even/odd lane label is never
authority.

KEX `type_tag=0` is both the PHYS_PAGE value and a current wildcard, so it
cannot authorize any V3 region. The strict BootInfo `0x0012` parser validates
four kind-1 type-`0x08` ranges and two EventTx ranges, every range `count=1`,
exact rights, full-generation principals, local UVA, endpoint generation,
common endpoint digest, and target-local projection digest. BootInfo is
delivery/correlation only. A local parser recomputes only its local digest and
verifies the common digest through exact target CapSlot/RES generation plus a
typed Kernel endpoint-verification receipt; ambient peer entry/token bytes are
not trusted. Each target uses a dedicated collision-free exact BootInfo
leaf/page range sealed read-only before activation. Broadly downgrading the
current AArch64 2 MiB block is forbidden because adjacent mutable boot data may
share it. KEX version 1 does not change because V3 adds no KEX wire field.

### Immutable BootInfo and service-generation cutover

BootInfo is written exactly once during process-generation construction and is
immutable after runnable publication. V3 never appends endpoint records to the
live V2 DisplayOS, IOOS, or OrchestratorOS generations. A constructor presented
with any already-runnable target fails before mutation with
`protected_endpoint_live_bootinfo_mutation_forbidden`.

The boot-order transaction reserves the replacement DisplayOS, IOOS, and
OrchestratorOS full PIDs, address-space/root generations, initial CapSlots,
BootInfo ranges, both endpoint owners, eight `SpscRegionProjection` objects,
eight extents, four EventTx objects, and all three targets' projections and
MappingLeases while the replacement triple remains unpublished. It then
projects both sides of both endpoints, writes complete BootInfo for all three
participants, seals every dedicated exact BootInfo leaf/page range, validates
both common digests and all local projection digests, and commits endpoint
`Active` plus runnable/service-generation selection visibility-last. No new
participant executes between endpoint activation and generation selection.

For V2 replacement, libOS policy first quiesces the old V2 generation and marks
it diagnostic-only and `acceptance_eligible=false`; it does not destroy that
rollback anchor. The replacement triple is built in separate unpublished
address spaces, so the same numeric UVA may be staged without touching old
BootInfo or creating an alias inside one process generation. One atomic
service-generation route switch selects the complete V3 triple. Only after the
switch does teardown revoke/unmap and retire old V2. A failed prefix discards
the unpublished V3 triple and keeps the old quiesced V2 diagnostic/
non-acceptance generation (or leaves no V3). V2 and V3 may coexist only as old
non-acceptance versus new unpublished generations; they are never both
acceptance-eligible, never share one process generation, and never use a dual
parser.

Quiesce and route selection are libOS policy. Kernel scope remains unpublished
generation reservation, exact protection publication, rollback, and retirement
mechanism.

## Exact endpoint geometry and capacity

V3 has exactly one outstanding slot per producer endpoint. The current direct
producer inventory is exactly DisplayOS and IOOS. DiagnosticsOS and dynamic
AgentWorkspaceOS creation enter through IOOS policy and do not receive a third
direct Spawn ring.

```text
slot count                          1
request data bytes                  0x0080_0000 (8 MiB / 2048 pages)
request control bytes               0x0000_1000
response data bytes                 0x0000_1000
response control bytes              0x0000_1000
endpoint window bytes               0x0100_0000 (16 MiB)
producer-local window UVA           0x0000_0003_0400_0000
Orchestrator Display endpoint UVA   0x0000_0003_0400_0000
Orchestrator IOOS endpoint UVA      0x0000_0003_0500_0000
```

Region offsets within each endpoint window are exactly:

| Offset | Size | Region |
| ---: | ---: | --- |
| `0x0000_0000` | `0x0080_0000` | request data |
| `0x0080_0000` | `0x0000_1000` | request control |
| `0x0080_1000` | `0x0000_1000` | response data |
| `0x0080_2000` | `0x0000_1000` | response control |
| `0x0080_3000` | through `0x0100_0000` | unmapped reserved-zero window |

The 8 MiB request data region preserves the existing V2 per-producer payload
ceiling. The one-page response data region carries exactly one current
`SpawnResponseV2`; the V3 transport cutover does not rename or add a
compatibility variant of that payload schema. An oversize response is rejected
before publication. DisplayOS and IOOS reuse the producer-local numeric UVA only
because their page-table roots differ. OrchestratorOS maps their complementary
views in disjoint 16 MiB windows ending at `0x0000_0003_0600_0000`.

The current V2 request/response arena overlaps these ranges and ends at
`0x0000_0003_0600_2000`. The overlap forbids V2/V3 coexistence inside one
process generation; it does not justify live BootInfo mutation or revoke-first
cutover. Old V2 is quiesced in its retained generation while V3 is staged in
separate unpublished replacement address spaces. After the atomic
service-generation switch, old `BOOTREC_SPAWN_RING_CAPS`, parser, and mappings
are revoked and retired. There is no same-generation dual mapping, dual
parser, shadow read, or fallback. The bootstrap scratch begins at
`0x0000_0003_0800_0000` and is not available for endpoint growth.

A third direct producer is typed blocker
`producer_isolated_spsc_orchestrator_uva_window_unallocated` until a new
collision-free OrchestratorOS window is normatively allocated and guarded in
the same atomic ABI slice. Arithmetic window assignment and compatibility
capacity are forbidden.

Static budgets are inherited from the shared transport and asserted at compile
time:

```rust
pub const SPAWN_PRODUCER_ENDPOINT_CAPACITY_V3: usize = 2;
pub const SPAWN_PRODUCER_SLOT_COUNT_V3: usize = 1;
pub const PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1: usize = 64;
pub const PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1: usize = 6;
pub const PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1: usize = 256;
pub const PROTECTED_ENDPOINT_OBJECT_CAPACITY_V1: usize = 257;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1: usize = 2051;
pub const PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1: usize = 4352;
pub const PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINTS_PER_ADDRESS_SPACE_V1: usize = 16;
pub const PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1: usize = 96;
pub const PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1: usize = 32;
pub const PRODUCER_ISOLATED_SPSC_CORE_MAX_BYTES_V1: usize = 512 * 1024;
pub const PRODUCER_ISOLATED_SPSC_SYSCALL_SCRATCH_MAX_BYTES_V1: usize = 2 * 1024;
```

The shared capacity is a mechanism ceiling, not permission to admit more Spawn
producers. Spawn V3 policy admits exactly the two allocated endpoint windows.
Each endpoint consumes exactly 2051 retained pages and four contiguous extents,
so both Spawn endpoints consume 4102 of the 4352-page mechanism budget. Each
target consumes six resident CapSlots, not 2053 per-page slots. Orchestrator's
two Spawn endpoints therefore consume 12 slots and two four-range leases.
The shared local ceiling is 16 endpoints: 96 endpoint slots plus 32 mandatory
non-endpoint slots exactly preserve the existing 128-slot CapTable, and 16
leases remain below the MappingLease limit of 32. V1 does not raise CapTable.
Every stated object/page/extent/lease/CapSlot and BootInfo reservation occurs
before visible mutation; capacity failure is mutation-zero.

## State transition

The Kernel endpoint owner must first complete the shared atomic construction
FSM:

```text
Empty -> Reserved -> Projected -> BootInfoSealed -> Active
                                                    |
                                                    v
                              Invalidating -> Retired
                                      \------> Poisoned
```

`Reserved` owns all fixed budgets; `Projected` retains four contiguous
PHYS_PAGE extents, four kind-1 `SpscRegionProjection` objects, both target MappingLeases,
eight region CapSlots, both EventTx resources, and four EventTx projections.
`BootInfoSealed` requires both exact 160-byte local entries to be
dual-digest-valid and read-only in unpublished targets. The final transition
to `Active` and runnable/service-generation selection form the only
visibility-last frontier. Any pre-active failure rolls back the complete prefix.
Post-active teardown closes operations, emits invalidation, unmaps and
invalidates both leases, removes all target CapSlots, terminalizes EventTx, and
only then releases page-group custody. A failed terminal suffix stays
`Poisoned`; no page reuse or V2 fallback is allowed.

```text
Granted -> Empty -> Reserved -> Ready -> Consuming
                                      |           |
                                      |           +-> sink-owned response -> Empty
                                      +--------------> typed invalidation -> Empty
```

- `Reserved` without `Ready` is a typed producer-stalled condition.
- `Consuming` without a terminal transition is a typed consumer-stalled
  condition.
- response custody is published into a pre-reserved fixed-capacity sink before
  request clear/head advance.
- sequence and cursor exhaustion retire the endpoint; neither wraps.
- every reset or resource loss emits structured invalidation.  Timeout,
  scheduler nudge, serial text, and owner-label matching cannot advance state.

## Artifact path

The primary artifact is an XChan2/KLog2 episode bound to:

- exact endpoint identity and generation;
- common endpoint and both local projection digests;
- protected region/contiguous extent and both mapping-receipt digests;
- producer and Orchestrator run identity;
- request sequence and response custody sequence;
- invalidation or completeness verdict.

RemoteOps and serial output are diagnostic-only and
`acceptance_eligible=false`.

The shared Phase 5 T0-T2 local diagnostic evidence root is
`out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json`, with focused
`libos_common` `20/20` and full `233/233`. Its exact tracked clean detached
local-diagnostic review snapshot is
`7411e49d102a59b959bb3c4ee6cfd8f97ee144f9`. The bundle records seven green
authority-free local diagnostics, but the canonical static gate remains open:
snapshot `fmt` is non-green, canonical `xtask test` is absent, and the
`descendant-contained` boundary is typed blocked before child start. It is not
Spawn V3 runtime/live, embedded
image, acceptance, or release evidence; the ignored rootfs digest is recorded
but was not bound into the broker action identity for those historical
attempts. Commit `5d0f3d588c5289770b094bc6ddee0ca55dbe294a` permanently
binds that input; its clean detached local-diagnostic evidence is
`out/review/phase5-external-rootfs-flight-identity-v1/manifest.json`. This
does not activate Spawn V3, close the canonical static gate, or provide
acceptance/release proof.

## Migration

1. Shared transport T0 through T2 is complete as a local mechanism at
   `7e118b89d1314a1ba46f8f3ce04339df27da20e4`: immutable type-`0x08` kind-1
   `SpscRegionProjection` objects, exactly six target CapSlots,
   EventTx source/receiver projections,
   160-byte dual-digest BootInfo `0x0012`, retained contiguous page-group owner,
   target-local four-range Kernel-owned MappingLeases, AArch64 read-only
   BootInfo seal, strict parser, atomic construction FSM, negative guards, and
   typed activation receipt, strict parser, and private disconnected runtime.
   Production constructor, port, and caller counts remain zero; same-rights
   delegation, per-page target caps, public MappingLease M0, or a parser copy
   cannot activate this step.
2. Add the exact Spawn V3 profile, compile-time geometry/budget assertions, and
   two endpoint descriptors without connecting a production caller.
3. Quiesce the old V2 DisplayOS/IOOS/OrchestratorOS generation as
   diagnostic-only without revoking it. Reserve replacement full PIDs, roots,
   CapSlots, BootInfo storage, contiguous extents,
   `SpscRegionProjection` objects, target MappingLeases, and EventTx endpoints
   under reversible owners while all replacement participants are unpublished.
4. Validate both complete complementary endpoint projections, common/local
   digests, and all three read-only BootInfo images. Commit both endpoints
   active and atomically switch the complete runnable service-generation triple
   plus OrchestratorOS polling/response routes. A failed prefix discards the
   unpublished V3 triple and preserves only the old non-acceptance V2
   generation or no V3; it never appends live BootInfo.
5. After the successful generation switch, revoke/unmap every old V2 grant and
   retire `BOOTREC_SPAWN_RING_CAPS` plus the V2 parser/runtime. Switch
   DisplayOS and the single IOOS direct producer endpoint. DiagnosticsOS
   and dynamic AgentWorkspaceOS brokers continue to enter through IOOS policy;
   they do not receive direct endpoint grants. Delete
   direct DisplayOS/app calls to `ioos::proc::{create,
   create_with_namespace,create_with_plan}`: process-image policy and request
   identity must enter through the producer endpoint, never through a local
   unkeyed Kernel-create facade.  `fork`/`clone` move to their distinct A4.2
   lifecycle transaction instead of being disguised as initial-image create.
6. Delete `SpawnRingHeaderV2`, `SpawnRingEntryV2`, `SpawnRingLaneV2`, owner
   flags/masks, global sequence and shared doorbell fields, combined ring
   cap pack/unpack, `BootSpawnRingCapsV1`, combined request/response UVA
   arithmetic, V2 runtime
   facades, the unconditional-error legacy create stubs and their dead feature
   branches, tests, and documentation.  Payload `SpawnRequestV3` and
   initial-image `SpawnEndpointLeaseV1` are separate contracts and are not
   renamed or deleted by this transport cutover.
7. Run the negative corpus, source guards, and both-architecture gates.
8. Produce a same-run structured live artifact. Only then may the V3 transport
   contribute to local acceptance; governed release proof remains a separate
   strict gate.

## Deletion conditions for V2

- all production callers use endpoint-specific V3 grants;
- production references and public symbols for
  `ioos::proc::{create,create_with_namespace,create_with_plan}` are zero;
- no app or DisplayOS path performs direct initial-image creation; clone/thread
  creation uses A4.2 and initial-image creation uses an exact producer endpoint;
- source references to combined ring/lane authority are zero, except explicit
  negative regression fixtures;
- OrchestratorOS maps exactly DisplayOS at `0x0000_0003_0400_0000` and IOOS at
  `0x0000_0003_0500_0000`, with exact region offsets and one slot;
- every transport state page has exactly one writable principal and all
  opposite-side projections are read-only;
- every target has exactly four kind-1 `SpscRegionProjection` and two EventTx
  resident CapSlots; no target has an underlying PHYS_PAGE capability;
- each endpoint has exactly four contiguous extents, two four-range/four-span
  Kernel-owned MappingLeases, one common endpoint digest, and two local
  projection digests;
- a producer cannot map, mutate, signal, or consume another producer endpoint;
- a third direct producer fails with the typed unallocated-window blocker;
- missing, duplicate, stale, overlapping, or wrong-owner grants fail closed;
- old V2 remains quiesced and non-acceptance until the complete unpublished V3
  triple is sealed/active and atomically selected; no live BootInfo was
  appended and no partial replacement participant became runnable;
- V3 response custody survives backlog pressure without duplicate execution;
- both architectures pass build/test/boundary gates;
- the V3 structured live artifact is complete and digest-bound.

Current inventory (2026-07-24): direct transport producers are DisplayOS and
IOOS only. DiagnosticsOS and dynamic AgentWorkspaceOS creation are IOOS policy
clients, not ring writers. The caller-zero IOOS proc creation `start`
facade and its local prelude `host::exo_yield_to` shims are deleted and guarded
against reintroduction. This does not affect the separate IOOS scheduler's
Exokernel scheduling mechanism. The three unconditional-error create facades
are not a working fallback and remain acceptance-ineligible, but
`fork_local_cow` still references `create` and `create_with_namespace`; their
deletion is deliberately deferred to the atomic A4.2 lifecycle cutover rather
than hidden behind a shim or initial-image-spawn compatibility path.

## Required tests

- positive DisplayOS and IOOS round trips on disjoint resources;
- compile-time assertions for one slot, exact four offsets, 8 MiB request,
  one-page controls/response, two 16 MiB Orchestrator windows, six target
  CapSlots, 2051 pages/endpoint, 4352 total pages, four extents/endpoint,
  per-address-space 16 endpoints, 96 endpoint CapSlots, 32 non-endpoint slot
  headroom, and static core/scratch budgets;
- target PHYS_PAGE absence, generic type-`0x08` operation denial, kind-2 BIND
  substitution denial, cross-producer region mapping denial, opposite-side write denial, and
  cursor/invalidation mutation denial;
- exact kind-name guards accept only
  `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1` /
  `SpscRegionProjection` and
  `PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` /
  `ExecutionLifecycleBinding`; stale
  `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion` fails source,
  schema, fixture, and parser checks;
- wrong region/EventTx rights or kind, same-rights `exo_grant`, KEX wildcard
  authority, and copied token without a matching target CapSlot rejection;
- fragmented or overlapping extent, fifth extent, wrong four-range lease,
  public MappingLease M0, writable/post-seal-mutated BootInfo, activation
  before seal, wrong shared/local digest, wrong endpoint/generation/resource,
  duplicate/overlapping/stale/missing grant, and every capacity overflow;
- a 17th endpoint, fewer than six free target CapSlots, more than 16 local
  BootInfo entries, a system-wide 64-entry registry payload projected into one
  process, a broad AArch64 2 MiB permission downgrade, ambient peer bytes, or
  BootInfo/common digest/verification receipt used as standalone authority;
- V2/V3 mapping/parser in one process generation, dual acceptance across old
  and new generations, V2 parser after cutover, live BootInfo append, partial
  replacement runnable publication, old-generation revoke before successful
  new selection, third direct producer, arithmetic window assignment, and
  bootstrap-scratch reuse rejection;
- producer crash in `Reserved`, consumer crash in `Consuming`, sequence/cursor
  exhaustion, duplicate request, duplicate response, and reordered response;
- full response sink does not invoke the handler or consume the request;
- handler unwind preserves request custody and never promotes a partial effect;
- diagnostic fallback cannot change the acceptance verdict;
- source guard forbids combined ring compatibility, unkeyed/direct create
  facades, and scheduler nudges.

## Verification and proof posture

All cargo/xtask gates use the explicit build-broker execution class:

```bash
scripts/kagiroi_build_broker.sh --scope spawn-v3-fmt --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo fmt --check
scripts/kagiroi_build_broker.sh --scope spawn-v3-test --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test
scripts/kagiroi_build_broker.sh --scope spawn-v3-boundary --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
```

An unavailable descendant-contained domain is a typed blocked strict gate, not
permission to downgrade. Host mapping inspection, unit tests, serial output,
screenshots, and Codex self-report remain `acceptance_eligible=false` and
`release_proof=false`. Live closure requires a same-run structured endpoint
episode for both producers with exact grant/region/EventTx digests, sequences,
terminal ACKs, and proof that cross-producer and cross-kind negatives were
enforced.

## Root-cause closure

```text
Contract: SpawnProducerEndpointV3 profile over ProducerIsolatedSpscTransportV1
State before: Spawn Ring V2 separated logical lanes but mapped the combined request/response arenas writable into multiple producers
Missing transition: reserve replacement DisplayOS/IOOS/OrchestratorOS full PID/root/cap generations unpublished, exact four-SpscRegionProjection/six-CapSlot projection, four retained contiguous extents, two four-range MappingLeases, read-only dual-digest BootInfo sealing, visibility-last V3 service-generation selection, then old V2 retirement
Structured event added or consumed: endpoint grant published, request ready/consumed, response ready/consumed, invalidated, complete
Artifact path: digest-bound XChan2/KLog2 endpoint episode and strict Contract VM verdict
Completeness condition: exactly DisplayOS and IOOS endpoints, exact windows/offsets/rights, one slot, six CapSlots per target, four retained extents, both MappingLease receipts, shared/local digests, both EventTx directions, terminal response ACK
Invalidation condition: producer/consumer/resource/CapSlot/mapping/EventTx/generation/sequence loss or drift
Legacy/fallback excluded: combined shared-writer V2 acceptance, live BootInfo append, partial replacement runnable publication, same-generation V2/V3 mapping/parser, cross-generation dual acceptance, revoke-first cutover, stale SpscRegion identifier, target PHYS_PAGE caps, generic/cross-kind type-0x08 operation, public MappingLease M0, mutable BootInfo, BootSpawnRingCapsV1 after cutover, lane labels as authority, same-rights grant, KEX wildcard, third ambient window, retry-as-success
Tests added: required test matrix above
Live artifact expected: same-run two-producer V3 episode after atomic cutover
Resident session: not applicable
Evidence root: pending implementation artifact
Effect class: protection, isolation, resource multiplexing, minimal notification mechanism
Authorization mode: immutable kind-1 SpscRegionProjection objects, retained contiguous extent authority, target-specific non-delegable region/EventTx CapSlots, Kernel-owned MappingLease, and visibility-last process-generation selection
Rollback anchor: commit immediately preceding V2 revocation/V3 publication
Preference/trust/memory mutation: none
Negative corpus: cross-producer access, wrong rights/type/generation/digest/window, V2/V3 coexistence, third producer, sequence/replay/loss, diagnostic proof promotion
```

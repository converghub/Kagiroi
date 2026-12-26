---
doc_id: PLAN-PRODUCER-ISOLATED-SPSC-TRANSPORT-V1-2026-07-24
type: plan
title: Producer-Isolated SPSC Transport V1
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
applies_to:
  - abi/src/bootinfo.rs
  - abi/src/cap.rs
  - abi/src/version.rs
  - kernel/src/cap/**
  - kernel/src/event/tx.rs
  - kernel/src/memory/**
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
  - libraryOS/orchestratoros/src/bootinfo_lite.rs
  - libraryOS/orchestratoros/src/spawn_server/**
  - libraryOS/linux_compat/src/**
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/ioos/src/proc/spawn_ring_client.rs
  - docs/specs/abi.md
  - docs/specs/spawn_kex.md
  - docs/plans/linux-process-lifecycle-transport-v1.md
  - docs/plans/spawn-producer-isolated-transport-v3.md
  - docs/goal.md
related_tests:
  - abi/src/bootinfo.rs
  - kernel/src/cap/**
  - kernel/src/event/tx.rs
  - libraryOS/common/src/bootinfo.rs
  - libraryOS/orchestratoros/src/bootinfo_lite.rs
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

# Producer-Isolated SPSC Transport V1

## 1. Status and purpose

This document freezes the shared protection mechanism needed by both:

- the one-shot LinuxCompat-to-Orchestrator execution-lifecycle endpoint
  descriptor handoff; and
- Spawn transport V3's per-producer request/response endpoint.

It removes the circular dependency in which execution lifecycle required an
undefined service-admission channel while the only planned producer-isolated
channel was scheduled after lifecycle cutover.

Phase 5 T0-T2 now provides the contract as a disconnected local mechanism:
paired unpublished-generation construction, exact target projections,
Kernel-owned mapping/seal custody, retained local-projection verification,
strict BootInfo parsing, frozen runtime wire, and a private four-region/
two-EventTx libOS state machine. This does **not** provide a production
transport. The runtime constructor is test-only, its sealed fallible port has
only a test implementation, and production constructor, port implementation,
and caller counts are zero. Ordinary `exo_grant`, public PinnedMappingLeaseV1,
or a copied receipt remain invalid substitutes. Until the Phase 6 lifecycle
profile and atomic ABI activation:

```text
producer_isolated_spsc_transport_v1=false
initial_process_lifecycle_transport=false
spawn_producer_isolated_transport_v3=false
acceptance_eligible=false
release_proof=false
```

This is an implementation blocker, not permission to use the V2 shared-writer
ring, a shared static, RemoteOps, `linux_forward`, timeout, retry-as-success, or
a Kernel policy directory.

## 2. Exokernel boundary

### Kernel mechanism

The Kernel may provide only:

- one Kernel-minted protected endpoint object class with an immutable typed
  object registry;
- exact contiguous page-extent validation retained behind protected region
  objects, without projecting underlying page capabilities to either target;
- exact per-principal protected-region CapSlot and mapping permissions,
  generation, revocation, and invalidation;
- exact EventTx source/target identity and non-delegable signal/receive
  projections;
- a fixed-capacity endpoint-grant owner that pins the underlying page extents,
  protected objects, mapping leases, and EventTx resource generations until
  terminal release;
- typed `ENOSPC`, stale-generation, owner-loss, and mapping-conflict results.

The Kernel does not parse spawn requests, lifecycle descriptors, ACKs,
directory roles, Linux policy, routing policy, retry policy, or response
meaning.

### OrchestratorOS/libOS policy

OrchestratorOS selects the producer, consumer, transport profile, exact mapping
window, service role, and endpoint lifetime. Each protocol owns its payload
state machine and replay policy:

- LinuxCompat/OrchestratorOS own lifecycle descriptor handoff and directory
  ACK policy.
- Spawn producers/OrchestratorOS own spawn routing, request validation,
  response custody, and backpressure policy.

Copied grant records, shared-memory role fields, labels, PIDs without an exact
generation, and KEX names are correlation data only.

### Protected object class

Type `0x08` is evacuated before reservation and then has exactly one canonical
meaning:

```rust
pub const PROTECTED_ENDPOINT_RESOURCE_TYPE_V1: u8 = 0x08;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1: u16 = 2;
pub const EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1: u64 = 1 << 15;

#[repr(u16)]
pub enum ProtectedEndpointObjectKindV1 {
    SpscRegionProjection = 1,
    ExecutionLifecycleBinding = 2,
}
```

ABI/source guards assert each `#[repr(u16)]` variant equals its paired constant
and reject aliases or alternate spellings.
`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` is the only feature-bit-15 identifier.
The stale `EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1` must reach caller zero and
be deleted before the freeze; it is forbidden as an alias, compatibility
constant, re-export, generated spelling, or dual feature interpretation.

Its 28-bit ResID payload is an opaque, nonzero, nonwrapping Kernel allocator
identity. It does not encode a PID, region role, policy label, or object kind.
The exact RES generation/incarnation and immutable Kernel registry entry bind
that identity to one `object_kind`, endpoint generation, owning authority,
producer/consumer full PIDs, fixed region role, physical-extent digest,
mapping-receipt digests, and terminal state.

Generic `exo_claim`, `exo_grant`, transfer, `SYS_EXO_REVOKE lease_id=0`
(the generic drop path), and page-map paths reject type `0x08`
before mutation. Only the typed SPSC projection constructor and
typed execution-lifecycle terminal operations may consume it. Every operation
must check the expected immutable `object_kind`; rights or type alone never
dispatch a protected object. Kind 1 is named exactly
`SpscRegionProjection`, and kind 2 is named exactly
`ExecutionLifecycleBinding`. A kind-2 S-only `ExecutionLifecycleBinding` is
unusable as a kind-1 mapped `SpscRegionProjection`, and the projection is
unusable by lifecycle BIND or terminal syscalls. The stale identifier
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` and stale variant
`SpscRegion` are invalid and source-guarded against reintroduction.

## 3. Canonical four-region endpoint

Every endpoint has exactly four disjoint page regions and two EventTx
directions:

| Region | Producer mapping | Consumer mapping | Sole writer |
| --- | --- | --- | --- |
| request data + tail | `R|W|M` | `R|M` | producer |
| request ACK + head + invalidation | `R|M` | `R|W|M` | consumer |
| response data + tail | `R|M` | `R|W|M` | consumer |
| response ACK + head + invalidation | `R|W|M` | `R|M` | producer |

Each row is represented by one distinct kind-1 type-`0x08`
`SpscRegionProjection` object. The same projection receives one exact target
CapSlot in the producer and one in the consumer, with the complementary rights
above. Region projections carry no `D`, `T`, `S`, `X`, `A`, or unknown right.

The underlying pages remain exact `PHYS_PAGE` ResIDs of type `0x0`, but are
never copied into target BootInfo, never installed in target CapTables, and
never accepted by the endpoint mapping path. The retained endpoint owner alone
holds one exact contiguous PHYS_PAGE extent per region. Its fixed descriptor
binds base PFN, nonzero page count, exact ordered resource membership,
group authority generation/incarnation digest, and region role. V1 has no
scatter list: physical fragmentation fails before publication with typed
`protected_endpoint_contiguous_extent_unavailable`.

The retained descriptor is exactly:

```rust
#[repr(u16)]
pub enum ProtectedEndpointRegionRoleV1 {
    RequestData = 1,
    RequestControl = 2,
    ResponseData = 3,
    ResponseControl = 4,
}

#[repr(C)]
pub struct ProtectedEndpointContiguousExtentV1 {
    pub version: u16,             // offset 0, = 1
    pub size: u16,                // offset 2, = 64
    pub region_role: u16,         // offset 4, exact enum above
    pub flags: u16,               // offset 6, = 0
    pub base_pfn: u32,            // offset 8
    pub page_count: u32,          // offset 12, 1..=2048
    pub extent_generation: u64,   // offset 16, nonzero/nonwrapping
    pub extent_digest: [u8; 32],  // offset 24
    pub reserved0: [u8; 8],       // offset 56, all zero
}
```

Its exact size is 64 bytes and alignment is 8. Compile-time assertions freeze
every stated offset, size, alignment, and enum value. `base_pfn` has no
standalone nonzero rule; instead `base_pfn + page_count - 1` must not overflow
and every ordered member must match the corresponding live PHYS_PAGE
authority tuple.

The extent digest is SHA-256 over this one byte stream:

```text
"kagiroi.protected_endpoint.contiguous_extent.v1\0"
|| descriptor_with_extent_digest_and_reserved0_zeroed
|| authority_tuple[0]
|| ...
|| authority_tuple[page_count - 1]
```

Each authority tuple is exactly 24 little-endian bytes in this order:

```text
raw_res_id:u32
exact_owner_full_pid:u32
res_generation:u16
key_id:u8
tuple_reserved0:u8=0
expiry:u32
incarnation:u64
```

For member `i`, `raw_res_id` has type PHYS_PAGE and payload
`base_pfn + i`. Owner, generation, and incarnation are live and nonzero.
`key_id` and `expiry` bind their exact opaque ResTable values; zero is not
rejected merely for being zero. Overflow, fragmentation, duplicate authority,
order gap, stale authority, or nonzero reserved bytes reject before
publication.

The request EventTx is signalled by the producer and targets the consumer. The
response EventTx is signalled by the consumer and targets the producer:

| EventTx | Signaller rights | Receiver/terminal-owner rights |
| --- | --- | --- |
| request | exactly `W` | exactly `R|S` |
| response | exactly `W` | exactly `R|S` |

EventTx uses the existing Kernel-minted ResID type `0x0D`. Neither projection
has `D`, `T`, `M`, `X`, `A`, or unknown rights. The signaller cannot delegate
or destroy the event; the receiver cannot signal it.

The endpoint constructor must mint exactly six target CapSlots per principal:
four kind-1 `SpscRegionProjection` capabilities and two EventTx projections.
It must not route
them through the current same-rights `exo_grant` path. A copied CapToken is
unusable without the matching live target CapSlot, namespace, resource
generation/incarnation, immutable object kind, endpoint generation,
Kernel-owned MappingLease, and endpoint-grant owner.

For each target, the constructor installs all four fixed virtual regions as one
Kernel-owned MappingLease with exactly four ordered ranges, exactly four
physical spans, and at most 2051 pages. This is an internal typed path, not
public syscall 605 and not permission to advertise feature bit 11. Until an
exact internal `bind_kernel_owned_exact` equivalent and its invalidation path
are connected, construction returns a typed blocker and publishes nothing.
Ordinary page-map syscalls cannot consume type `0x08`, create an alias, change
the fixed UVA/length, or increase the exact projected permissions.

## 4. BootInfo allocation and exact record

Repository-wide BootInfo inventory on 2026-07-24 has live allocations
`0x0001..=0x0011` with retired hole `0x0005`; no code or normative document
allocates `0x0012`. The opaque RemoteOps grant plan names a future record but
does not allocate a numeric value. Therefore this contract reserves:

```rust
pub const BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1: u16 = 0x0012;
pub const PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1: u16 = 1;
pub const PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1: u16 = 160;
pub const PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1: usize = 64;
pub const PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1: usize = 16;
```

The shortened `BOOTREC_PRODUCER_ISOLATED_SPSC_V1` spelling is forbidden. It is
not an alias, compatibility constant, parser input, generated name, or
documentation synonym for the canonical
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1`.

`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1` occurs at most once. Its payload is
an exact nonempty array of 160-byte
`ProducerIsolatedSpscBootGrantV1` entries. Payload length must be a multiple of
160 and one target's entry count must be `1..=16`. The 64-entry capacity is
the system-wide Kernel endpoint registry ceiling, not a payload allowance for
one process.

The entry layout is:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version = 1` |
| 2 | 2 | `size = 160` |
| 4 | 2 | `local_role`: `1=Producer`, `2=Consumer` |
| 6 | 2 | zero `flags` |
| 8 | 8 | nonzero, nonwrapping `endpoint_generation` |
| 16 | 4 | exact full-generation `local_pid` |
| 20 | 4 | exact full-generation `peer_pid` |
| 24 | 8 | exact page-aligned `local_window_uva` |
| 32 | 8 | exact page-aligned `window_bytes` |
| 40 | 8 | request-data protected-region `BootCapRangeV1` (`count=1`) |
| 48 | 8 | request-control protected-region `BootCapRangeV1` (`count=1`) |
| 56 | 8 | response-data protected-region `BootCapRangeV1` (`count=1`) |
| 64 | 8 | response-control protected-region `BootCapRangeV1` (`count=1`) |
| 72 | 8 | request-EventTx `BootCapRangeV1` (`count=1`) |
| 80 | 8 | response-EventTx `BootCapRangeV1` (`count=1`) |
| 88 | 32 | common `endpoint_digest` |
| 120 | 32 | target-local `local_projection_digest` |
| 152 | 8 | zero `reserved0` |

The common endpoint digest domain is the exact ASCII byte sequence
`kagiroi.producer_isolated_spsc.endpoint.v1\0`, including its terminating NUL.
It is computed first over the exact 160-byte producer entry followed by the
exact 160-byte consumer entry, with bytes `88..152` (both digest fields) zero
in both entries. Every following component uses this unambiguous frame:

```text
tag:u16_le || reserved:u16_le=0 || len:u32_le || payload[len]
```

Frames are appended in this fixed order:

| Tag | Exact payload |
| ---: | --- |
| `0x0001..=0x0004` | RequestData, RequestControl, ResponseData, ResponseControl `ProtectedEndpointContiguousExtentV1` bytes, each exactly 64 bytes with its computed extent digest installed |
| `0x0005` | producer four-range/four-span MappingLease canonical typed receipt digest, exactly 32 bytes |
| `0x0006` | consumer four-range/four-span MappingLease canonical typed receipt digest, exactly 32 bytes |
| `0x0007` | request EventTx exact identity/projection canonical typed receipt digest, exactly 32 bytes |
| `0x0008` | response EventTx exact identity/projection canonical typed receipt digest, exactly 32 bytes |
| `0x0009` | `producer_full_pid:u32_le || consumer_full_pid:u32_le || producer_local_uva:u64_le || consumer_local_uva:u64_le || endpoint_generation:u64_le`, exactly 32 bytes |

Thus the canonical stream is domain including NUL, producer entry, consumer
entry, then frames `0x0001` through `0x0009` without omission, duplication, or
reordering. A referenced component that lacks a separately frozen exact wire
is represented by its canonical 32-byte typed receipt digest, never ambient
bytes, host observation, a variable-length encoding, or self-described input.
The resulting 32-byte endpoint digest is identical in the producer and
consumer entries.

The local projection digest domain is the exact ASCII byte sequence
`kagiroi.producer_isolated_spsc.local_projection.v1\0`, including its
terminating NUL. It is computed after the common endpoint digest is installed.
The input is the exact 160-byte local entry with only bytes `120..152` zeroed,
followed by six exact 16-byte CapToken encodings in BootCapRange field order:
request data, request control, response data, response control, request
EventTx, response EventTx. No length prefix, ambient CapTable order, or token
sorting is added. This gives each parser a locally recomputable digest without
treating two necessarily different target projections as one byte sequence.
All six ranges have `count=1`, are ordered, non-overlapping, inside the single
exact `BOOTREC_CAP_ARRAY`, and have the exact type, immutable object kind, and
rights from section 3.

Because one local BootInfo does not contain the peer's token set, a local parser
must never recompute or self-assert the common endpoint digest from ambient peer
bytes. The Kernel retained registry alone mints and verifies that digest. The
parser recomputes only `local_projection_digest`, then presents the exact
target CapSlot/RES generation and a typed Kernel endpoint-verification receipt
to confirm that its copied `endpoint_digest` names the live shared endpoint.
The receipt is correlation evidence, not transferable authority.

ABI minor `0x0011` reserves
`SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY=631`
(`MAX_SYSCALL_NR=631`) for that correlation boundary. The exact little-endian
request is 264 bytes: `version:u16@0=1`, `size:u16@2=264`,
`local_pid:u32@4`, the complete 160-byte local grant at `8`, and six exact
16-byte `CapToken`s at `168` in grant-range field order. The exact 120-byte
receipt is `version:u16@0=1`, `size:u16@2=120`,
`acceptance_eligible:u8@4=0`, `release_proof:u8@5=0`,
`reserved0:u16@6=0`, `local_pid:u32@8`, `reserved1:u32@12=0`,
`endpoint_generation:u64@16`, `normative_endpoint_digest:[u8;32]@24`,
`local_projection_digest:[u8;32]@56`, and nonzero private-evidence
`verification_digest:[u8;32]@88`. Shared ABI validation is the sole wire
meaning check: it rejects noncanonical PIDs/generations, roles, flags,
reserved/window/range fields, token types/rights/zero payloads or MACs,
structurally wrong token positions, duplicate token identity, and
digest/correlation drift. A same-rights token permutation paired with a
recomputed local digest is structurally valid to the ABI-only validator and is
rejected only by the Kernel's retained-owner exact six-token comparison.
Shared validation does not authenticate authority or select policy.

Throughout minor `0x0011`, both architecture dispatch tables return explicit
mutation-zero `ENOSYS` for 631, the protected-endpoint feature remains off on
both architectures, and handler, libOS wrapper, and production caller counts
remain zero. Freezing this wire is not activation, acceptance eligibility, or
release proof.

KEX `type_tag=0` is currently both the PHYS_PAGE value and a wildcard. It is
therefore forbidden as transport-grant authority. The transport parser checks
four actual type-`0x08` protected-region tokens, two type-`0x0D` EventTx
tokens, exact rights, both digests, and the fixed field roles from this
BootInfo record; KEX names and wildcard type tags cannot substitute for it.
`KEX_VERSION_V1` does not change because no KEX wire field changes.

Unknown, duplicate, wrong-record-version, stale, overlapping, wrong-role,
wrong-rights, wrong-type, wrong-object-kind, wrong-PID, wrong-UVA,
wrong-window, wrong-extent, wrong-lease, or wrong local/common digest entries
reject the complete record before activation.

BootInfo, peer entry bytes, either copied digest, and the typed verification
receipt are immutable delivery/correlation data, never the authority store.
Both architectures must write and validate the complete record while the
target is unpublished, then map or downgrade only a dedicated exact BootInfo
leaf/page range read-only before the target becomes runnable or the endpoint
can become `Active`. AArch64's current user-writable 2 MiB BootInfo block is
therefore an explicit T0 blocker. Broadly downgrading that whole block is
forbidden because adjacent mutable boot data may share it; implementation must
split a collision-free exact BootInfo page range or provide an equivalent
exact leaf mapping. A parser snapshot alone is not a substitute for that seal.

### 4.1 Immutable BootInfo and visibility-last process generations

BootInfo is an immutable process-generation construction artifact. No syscall,
runtime parser, service restart, endpoint constructor, or cutover may append,
replace, or rewrite a record in a runnable process. Finding a required
participant already runnable without the exact endpoint record returns typed
`protected_endpoint_live_bootinfo_mutation_forbidden` before mutation.

The constructor breaks the boot-order cycle with this exact order:

1. reserve every participant's full PID, address-space/root generation,
   initial CapTable slots, BootInfo storage, and service-generation identity
   while every participant remains unpublished and non-runnable;
2. reserve all endpoint-owner slots, four
   `SpscRegionProjection` objects/extents, both EventTx resources, both
   four-range MappingLeases, six target CapSlots per participant, and complete
   failure rollback custody;
3. project both sides, write the complete initial BootInfo records, compute and
   verify both digest classes, and seal each dedicated exact BootInfo leaf/page
   range read-only while all participants are still unpublished;
4. commit `BootInfoSealed -> Active` and the participant runnable/service-
   generation publication as one visibility-last transaction. No participant
   executes between endpoint activation and generation visibility.

Lifecycle service admission is therefore part of constructing the affected
LinuxCompat/OrchestratorOS process generations, not a live-process update. If
a required peer or service is already runnable, libOS policy stages replacement
generation(s) with all full PIDs and reservations unpublished, retains the old
generation and its immutable BootInfo, seals and activates the new endpoint,
atomically switches the service-generation route, and only then retires the
old generation. The kind-2 `ExecutionLifecycleBinding` BIND may run only from
the selected new generation after this prepublished admission substrate becomes
runnable; BIND never amends BootInfo, and its fixed capacity/reservation is
staged before the service-generation visibility frontier.

Spawn V3 replacement follows the same rule. LibOS first quiesces the old V2
DisplayOS/IOOS/OrchestratorOS generation and marks it diagnostic-only and
`acceptance_eligible=false`. It then constructs replacement generations with
both V3 endpoints fully projected, sealed, and internally active before any new
participant is runnable. One atomic service-generation cutover selects the new
triple; only after that selection does teardown revoke and retire the old V2
generation. A failed prefix discards the unpublished V3 generations and keeps
the quiesced old V2 generation as diagnostic/non-acceptance service (or leaves
no V3). Separate old/new address spaces may coexist during staging, but no
snapshot has V2 and V3 both acceptance-eligible, no one process generation has
both mappings/parsers, and no live BootInfo is ever appended.

Restart selection, quiesce, and service routing are libOS policy. The Kernel
provides only unpublished generation reservations, atomic protection
publication, rollback, and retirement mechanism.

## 5. State machine and completeness

Each direction has one SPSC slot:

```text
Empty -> Reserved -> Ready -> Consuming -> Empty
                         \-> Invalidating -> Invalidated
```

- sequence, endpoint generation, request generation, and response generation
  start at one, advance by exactly one, and never wrap or reuse zero;
- only the sole writer changes `Empty -> Reserved -> Ready`;
- only the sole reader changes `Ready -> Consuming`, publishes terminal custody,
  and advances its ACK/head;
- data publication is release-before-EventTx; observation is
  EventTx/wait-before-acquire;
- full, incomplete, sequence-gap, or invalidated state is typed and
  mutation-zero before consumption;
- resource, process, mapping, EventTx, or endpoint-owner loss emits structured
  invalidation before any slot or CapSlot is reused;
- timeout and scheduler nudges cannot advance state.

### 5.1 Frozen shared-page wire

The data/control pages are exact little-endian wire. They use one naturally
aligned atomic publication word. Bits `0..=7` are
`ProducerIsolatedSpscSlotStateV1`, bits `8..=15` are
`ProducerIsolatedSpscDirectionV1`, and bits `16..=63` are zero. Zero is never
a valid publication word. Direction values are `Request=1` and `Response=2`;
state values are `Empty=1`, `Reserved=2`, `Ready=3`, `Consuming=4`,
`Invalidating=5`, and `Invalidated=6`. Live code accesses publication only
through a raw, aligned `AtomicU64` overlay. It never forms a Rust reference to
a writer-mutable shared header. After the required Acquire observation it
copies an immutable snapshot, and only the snapshot validators consume
`&ProducerIsolatedSpsc*HeaderV1`.

Each writer-owned data region begins with one 128-byte, 64-byte-aligned
`ProducerIsolatedSpscDataPageHeaderV1`:

| Offset | Field |
| ---: | --- |
| 0 | `magic:u32 = "PISD"` |
| 4 | `version:u16 = 1` |
| 6 | `size:u16 = 128` |
| 8 | `publication:u64` |
| 16 | `endpoint_generation:u64` |
| 24 | `tail_sequence:u64` |
| 32 | `direction_generation:u64` |
| 40 | `payload_len:u32` |
| 44 | `reserved0:u32 = 0` |
| 48 | `payload_digest:Digest256` |
| 80 | `reserved1:[u8;48] = 0` |
| 128 | payload bytes |

Each reader-owned control region begins with one 64-byte, 64-byte-aligned
`ProducerIsolatedSpscControlPageHeaderV1`:

| Offset | Field |
| ---: | --- |
| 0 | `magic:u32 = "PISC"` |
| 4 | `version:u16 = 1` |
| 6 | `size:u16 = 64` |
| 8 | `publication:u64` |
| 16 | `endpoint_generation:u64` |
| 24 | `head_sequence:u64` |
| 32 | `ack_sequence:u64` |
| 40 | `ack_direction_generation:u64` |
| 48 | `event_sequence:u64` |
| 56 | `runtime_reason:u16` |
| 58 | `reserved0:u16 = 0` |
| 60 | `reserved1:u32 = 0` |

The initial data header is `Empty` with the first nonzero
`tail_sequence=1` and `direction_generation=1`. The initial control header is
`Empty` with zero head/ACK/event fields. All increments are checked; zero and
`u64::MAX` are never published or reused.

The exact cache visibility ranges are:

- data publish: initialize metadata and payload while `Reserved`,
  Release-publish `Ready`, clean `[data, 0, 128 + payload_len]` including the
  published word, then signal the direction EventTx;
- data observe: after the direction EventTx wake, invalidate
  `[data, 0, 128]`, Acquire-observe `Ready`, validate the bounded length, then
  invalidate `[data, 128, payload_len]` before reading payload bytes;
- control publish: Release-publish the ACK/state, clean `[control, 0, 64]`
  including the publication word, then signal the opposite EventTx;
- control observe: invalidate `[control, 0, 64]` before the writer accepts an
  ACK.

The ACK publication signals the opposite-direction EventTx. A request consumer
signals the response EventTx after publishing RequestControl; a response
consumer signals the request EventTx after publishing ResponseControl. A wake
is only a notification: the receiver must validate both data state and control
ACK. Cache or EventTx failure invalidates the endpoint; polling, timeout,
retry-as-success, and cache-maintenance fallback are absent.

### 5.2 Frozen structured runtime event

`ProducerIsolatedSpscRuntimeEventV1` is exactly 256 bytes. It binds event kind,
direction, local role, before/after state, both full PIDs, endpoint/direction/
slot/event generations, payload length and digest, shared/local projection
digests, the correlation-only Kernel verification digest, and its own digest.
The event digest domain is the exact NUL-terminated ASCII byte sequence
`kagiroi.producer_isolated_spsc.runtime_event.v1\0`.

Event kinds are `ProjectionPrepared=1`, `LocalParserReady=2`,
`SlotReserved=3`, `SlotReady=4`, `SlotConsuming=5`, `SlotConsumed=6`,
`Invalidated=7`, and `Complete=8`. Every event fixes
`acceptance_eligible=0` and `release_proof=0`; no event or copied verification
receipt is authority. In ABI minor `0x0011`, production can emit only a typed
unavailable/invalid result because syscall 631 and the feature bit remain off.
That pre-candidate result is not a runtime event and carries no fabricated
endpoint/PID/digest identity. `SubstrateUnavailable`, `ProjectionInvalid`, and
`RetainedOwnerRejected` are blocker reasons until an exact verified candidate
exists.
`LocalParserReady` becomes reachable only during the atomic minor `0x0012`
cutover, after exact retained-owner verification.

The endpoint owner has a separate construction and terminal state machine:

```text
Empty -> Reserved -> Projected -> BootInfoSealed -> Active
                                                    |
                                                    v
                              Invalidating -> Retired
                                      \------> Poisoned
```

- `Reserved` owns every required fixed-capacity slot and total page/extent
  budget before any target-visible mutation;
- `Projected` owns four protected objects, two four-range MappingLeases, eight
  region CapSlots, two EventTx resources, and four EventTx CapSlots, while the
  endpoint remains unusable;
- `BootInfoSealed` means both exact 160-byte local records are complete,
  digest-validated, and read-only in unpublished target address spaces;
- `BootInfoSealed -> Active` and runnable/service-generation selection form one
  visibility-last transaction; no target executes in between;
- any failure before `Active` rolls back the complete staged prefix;
- after `Active`, teardown closes operation admission, emits structured
  invalidation, invalidates and unmaps both MappingLeases, removes every target
  CapSlot, terminalizes both EventTx objects, and only then releases protected
  region objects and page extents;
- a post-visibility invariant or cleanup failure retains custody in
  `Poisoned`; it never releases/reuses pages or falls back to V2.

Kernel publication and libOS readiness are distinct. `Active` proves the
Kernel mechanism and immutable delivery. Each local parser separately emits a
typed ready or invalid event after validating its local projection; payload
protocol code cannot run until both local-ready events are bound into the
endpoint episode.

Complete endpoint activation requires:

1. exact full-generation producer and consumer PIDs;
2. four disjoint ordered contiguous page extents retained only by the Kernel
   owner;
3. four immutable kind-1 protected objects, eight exact complementary region
   CapSlots, and two exact four-range MappingLeases;
4. two exact EventTx resources and projections;
5. one endpoint generation, one shared endpoint digest, and two local
   projection digests;
6. both read-only BootInfo seals and Kernel retained-owner validation;
7. a structured activation receipt after every mapping and CapSlot becomes
   live, followed by both typed local-parser readiness events before payload
   use.

## 6. Fixed profiles and collision-free UVA allocation

The address inventory covers both current architecture constants and every
fixed `0x0000_0003_xxxx_xxxx` runtime arena. Numeric reuse across different
page-table roots is allowed; overlap inside OrchestratorOS is not.

### 6.1 Lifecycle service-admission profile

```text
profile                         LifecycleServiceAdmissionV1
producer/consumer slot count    1 / 1
request data bytes              4096 (256-byte message maximum)
request control bytes           4096
response data bytes             4096 (192-byte ACK maximum)
response control bytes          4096
local window UVA                0x0000_0003_0700_0000
window bytes                    0x0000_0000_0001_0000 (64 KiB)
```

The first four pages have offsets `0x0000`, `0x1000`, `0x2000`, and `0x3000`;
the remaining 48 KiB is unmapped and reserved-zero. LinuxCompat and
OrchestratorOS may use the same numerical local UVA because they have distinct
page-table roots. In OrchestratorOS the window is disjoint from:

- the current V2 spawn request/response mapping, whose exact rounded end is
  `0x0000_0003_0600_2000`;
- the V3 spawn endpoint windows ending at `0x0000_0003_0600_0000`; and
- the bootstrap scratch beginning at `0x0000_0003_0800_0000`.

The endpoint directory has exactly one live
`linux_process_lifecycle.v1` entry, one pending entry, and one terminal
tombstone. A second live role returns typed `ENOSPC`; V1 does not reserve
future-role compatibility capacity.

### 6.2 Spawn V3 profile

Each current producer has one endpoint and one outstanding request:

```text
profile                         SpawnProducerEndpointV3
slot count                      1
request data bytes              0x0080_0000 (8 MiB / 2048 pages)
request control bytes           0x0000_1000
response data bytes             0x0000_1000
response control bytes          0x0000_1000
endpoint window bytes           0x0100_0000 (16 MiB)
producer local window UVA       0x0000_0003_0400_0000
Orchestrator Display endpoint   0x0000_0003_0400_0000
Orchestrator IOOS endpoint      0x0000_0003_0500_0000
```

Region offsets are `0x0000_0000`, `0x0080_0000`, `0x0080_1000`, and
`0x0080_2000`; `0x0080_3000..0x0100_0000` is unmapped and reserved-zero.
The 8 MiB request region preserves the current V2 per-producer payload ceiling;
S0 does not silently shrink it. The response region is one page because the
only response payload is exactly one current `SpawnResponseV2`; the V3
transport cutover does not rename or add a compatibility variant of that
payload schema.

DisplayOS and IOOS may both use the producer-local UVA because their roots are
different. OrchestratorOS maps their complementary views in two disjoint
16 MiB windows. Because these V3 windows overlap the current V2 arena, no one
process generation may carry both. Old V2 stays quiesced in its retained
non-acceptance generation while V3 is sealed in separate unpublished
replacement address spaces; after atomic service-generation selection, V2
mappings and `BOOTREC_SPAWN_RING_CAPS` are removed. There is no live BootInfo
append, same-generation dual mapping/parser, or cross-generation dual
acceptance.

The current production caller inventory has exactly two direct producers:
DisplayOS and IOOS. DiagnosticsOS and dynamic AgentWorkspaceOS creation enters
through IOOS policy rather than writing the ring directly. A third direct
producer is blocked with
`producer_isolated_spsc_orchestrator_uva_window_unallocated` until a new
collision-free window is normatively allocated and guarded in the same atomic
ABI slice. Ambient arithmetic allocation and reuse of bootstrap scratch are
forbidden.

## 7. Static budgets

```rust
pub const PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1: usize = 64;
pub const PRODUCER_ISOLATED_SPSC_SLOT_COUNT_V1: usize = 1;
pub const PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1: usize = 6;
pub const PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1: usize = 256;
pub const PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1: usize = 1;
pub const PROTECTED_ENDPOINT_INITIAL_EXPORT_CAPACITY_V1: usize = 1;
pub const PROTECTED_ENDPOINT_OBJECT_CAPACITY_V1: usize = 258;
pub const PRODUCER_ISOLATED_SPSC_MAX_REGION_PAGES_V1: usize = 2048;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1: usize = 2051;
pub const PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1: usize = 4352;
pub const PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_REGION_V1: usize = 1;
pub const PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_TOTAL_EXTENT_CAPACITY_V1: usize = 256;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINTS_PER_ADDRESS_SPACE_V1: usize = 16;
pub const PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1: usize = 96;
pub const PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1: usize = 32;
pub const PRODUCER_ISOLATED_SPSC_CORE_MAX_BYTES_V1: usize = 512 * 1024;
pub const PRODUCER_ISOLATED_SPSC_SYSCALL_SCRATCH_MAX_BYTES_V1: usize = 2 * 1024;
```

The extra kind-3 registry slot belongs to the separate initial-image export
contract in [the ABI specification](../specs/abi.md#initial-image-completed-bootinfo-and-export-input--abi-0x0018).
It permits one bundle of at most 134 pages and three CapSlots, without changing
this endpoint constructor's four-region geometry or its 4352-page budget.
Feature bit 22 advertises the AArch64 initial-export mechanism. The sealed grant
selects the connected Display adapter; the existing direct Kernel Display lane
has no export. The token-free fixed reader/ACK diagnostic remains separate from
this endpoint constructor and from strict completeness acceptance.

The 4352-page mechanism budget admits the complete fixed-profile worst case of
two 2051-page Spawn endpoints plus 62 four-page lifecycle-sized endpoints
(`4350` pages) while leaving two pages of arithmetic guard. It is a mechanism
ceiling, not permission for Spawn to exceed its two allocated producer windows.
Each target consumes six of the existing 128 CapSlots and one four-range
MappingLease per endpoint. The per-address-space limit is therefore 16:
`16 * 6 = 96` endpoint slots, leaving exactly 32 slots as mandatory
non-endpoint headroom while remaining below the current
`MAPPING_LEASE_MAX_LIVE_LEASES=32`. The constructor reserves all six free slots
atomically; fewer than six free slots or a 17th endpoint is mutation-zero
`ENOSPC`. A future increase must revise CapTable, MappingLease, headroom, and
negative-corpus budgets in one atomic change; V1 does not raise
`MAX_CAPS_PER_PROC`.

Implementation must add compile-time assertions for the 64 endpoint owners,
256 `SpscRegionProjection` objects, one `ExecutionLifecycleBinding` object, fixed extent descriptors,
and the complete core size. Page-group custody is represented by one exact
base/count/generation/digest descriptor per contiguous extent, not a
per-target or retained 2048-token array. No syscall keeps more than one
largest wire record plus bounded hash state on its stack. Every object,
CapSlot, EventTx, MappingLease, page, extent, and BootInfo reservation is made
before target-visible mutation; exhaustion is mutation-zero `ENOSPC`.

## 8. Atomic implementation slices

The implementation truth is ABI minor `0x0011`. Every legacy type-`0x08` and
stale feature-name caller reached zero before the canonical protected endpoint
type/kind/rights/budget/wire contract was frozen.
`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` stays off on x86_64 and aarch64. The
exact syscall names `exo_execution_lifecycle_bind` (625),
`exo_execution_lifecycle_offer_submit` (626),
`exo_execution_lifecycle_endpoint_dequeue` (627),
`exo_execution_lifecycle_endpoint_ack` (628),
`exo_execution_lifecycle_creator_dequeue` (629), and
`exo_execution_lifecycle_creator_ack` (630) all return explicit `ENOSYS` on
both architectures in minor `0x0011`. The reserved local-projection
verification syscall 631 follows the same explicit-`ENOSYS`, feature-off,
handler-zero, wrapper-zero, and caller-zero boundary until the atomic minor
`0x0012` cutover.

Minor `0x0012` may advertise the protected endpoint feature on both
architectures only when both architectures simultaneously have dedicated
exact BootInfo read-only sealing, the retained protected endpoint owner, exact
six-CapSlot projections, internal four-range MappingLease custody, split
EventTx projections, the lifecycle small profile, structured QEMU roundtrip,
caller-zero guards, syscall 608 V2, and the production lifecycle origin
transition from zero to exactly one. No per-architecture early advertisement,
old feature-name alias, or partial cutover is valid.

1. **T0 — ABI and projection freeze:** add BootInfo `0x0012`, the exact
   160-byte dual-digest entry, type-`0x08` protected object class and immutable
   `SpscRegionProjection` / `ExecutionLifecycleBinding` kinds, contiguous
   extent descriptors, budgets, endpoint profiles,
   fixed rights, exact six-CapSlot target constructor, EventTx source/receiver
   split, both-architecture dedicated exact BootInfo read-only seal, and
   normalized source guards. Generic claim/grant/transfer,
   `SYS_EXO_REVOKE lease_id=0`, and page-map paths reject `0x08`.
2. **T1 — Kernel endpoint owner:** add the 64-slot retained resource/mapping
   owner, 256 region-object registry, one lifecycle binding-object slot, exact
   page-group custody, target-local four-range Kernel-owned MappingLeases,
   atomic state machine, publication/rollback, invalidation, revocation, and
   both-arch mapping enforcement. Public MappingLease M0 remains off. No
   payload parser or service callsite is connected.
3. **T2 — runtime and BootInfo:** add strict parser, four-region SPSC runtime,
   exact cache-maintenance ranges, structured event schema, and
   lifecycle-profile roundtrip tests. Invalid or unavailable substrate returns
   a typed blocker; no fallback.
4. **T3 — lifecycle launch-control cutover:** reserve full PIDs/root/caps and
   project the lifecycle profile into unpublished replacement LinuxCompat /
   OrchestratorOS generation(s), seal BootInfo, atomically select the new
   runnable generation, connect exactly one descriptor handoff and ACK, and
   only then retire the old generation. Keep lifecycle production origin zero
   until the full execution-lifecycle Slice D cutover.
5. **T4 — Spawn V3 cutover:** quiesce the old diagnostic-only V2 generation;
   build unpublished replacement DisplayOS/IOOS/OrchestratorOS generations with
   both exact Spawn profiles sealed and active; atomically select the new
   service-generation triple; then revoke and delete old V2 mapping, record,
   runtime, role flags, and parser. Failure preserves only the old
   non-acceptance V2 generation or no V3.

Phase 5 closes T0-T2 as local mechanism work at
`7e118b89d1314a1ba46f8f3ce04339df27da20e4`. The closeout includes the exact
projection/mapping/seal owner, paired BootInfo construction and retained
correlation, strict parser, cache-range contract, bounded SPSC state machine,
structured proof-false events, and terminal invalidation. The
`libos_common` focused suite is `20/20` and the full suite is `233/233` in
local diagnostic runs. The designated evidence root is
`out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json`.

The exact tracked clean detached local-diagnostic review snapshot is recorded at
`7411e49d102a59b959bb3c4ee6cfd8f97ee144f9` (tree
`bc4f18cf244494bdb6b0a5d80731903643ec6906`, source generation
`eac8c1c4fa50363b08720687f961af3fb73137b30c5f24b1dd1d4aae016a3943`).
Its review bundle records seven green authority-free local diagnostics. It
does not close the canonical static gate: snapshot `fmt` is non-green,
canonical `xtask test` is absent, and the `descendant-contained` boundary gate
is typed blocked before child start and is not promoted. T0-T2 closure does not
activate a production endpoint, change the production-origin count, turn on a
feature bit, provide product messaging, or prove an embedded runtime image.
Commit `5d0f3d588c5289770b094bc6ddee0ca55dbe294a` separately
permanently binds the ignored rootfs through broker action identity, Kernel
build-script recheck, and xtask cache fingerprint. Its clean detached
local-diagnostic bundle is
`out/review/phase5-external-rootfs-flight-identity-v1/manifest.json`; it does
not close workspace `fmt`, canonical `xtask test`, descendant containment,
embedded runtime, acceptance, or release proof.
The next minimum slice is `ExecutionLifecycleCoreV1` Slice A, caller-zero
adapter B, disconnected transaction C, and only then one atomic Slice D ABI `0x0012`
cutover.

## 9. Required negative corpus

- producer write or writable remap of consumer-owned regions;
- consumer write or writable remap of producer-owned regions;
- cross-producer CapSlot, mapping, EventTx, sequence, or window use;
- copied CapToken without exact target CapSlot;
- ordinary claim/grant/transfer/`SYS_EXO_REVOKE lease_id=0`/page-map, a target
  PHYS_PAGE cap, or KEX `type_tag=0` wildcard used as endpoint authority;
- kind-2 `ExecutionLifecycleBinding` used as a mapped region or kind-1
  `SpscRegionProjection` used by a lifecycle operation;
- stale `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` or `SpscRegion`
  identifier/variant accepted by source, schema, parser, fixture, or generated
  input;
- stale `EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1` or shortened
  `BOOTREC_PRODUCER_ISOLATED_SPSC_V1` accepted as an alias, re-export, parser
  input, generated identifier, or documentation synonym;
- `D`/`T`/`S` on region projections or `D`/`T` on EventTx projections;
- wrong EventTx source/target, role, full PID, object kind, opaque object id,
  generation, extent, lease, endpoint digest, or local projection digest;
- missing/duplicate/overlapping/out-of-range BootInfo cap ranges;
- duplicate BootInfo `0x0012`, bad entry size/count, or unknown reserved bits;
- any region or EventTx BootInfo range whose count is not exactly one;
- a 17th local endpoint, a target with fewer than six free CapSlots, a local
  BootInfo with more than 16 entries, or a system-wide 64-entry payload
  projected into one process;
- fragmented or overlapping physical extent, more than four extents per
  endpoint, more than 2051 endpoint pages, more than 4352 active pages, or
  core/scratch budget overflow;
- user-writable or post-seal-mutated BootInfo, activation before both seals, or
  payload use before both local parser-ready events;
- append/rewrite of any live BootInfo, endpoint projection into a runnable
  process, runnable visibility before all participant full PID/root/cap/object
  reservations and both sealed projections, or a partial participant
  generation publication;
- broad AArch64 2 MiB permission downgrade that can capture adjacent mutable
  boot data instead of a dedicated exact read-only BootInfo leaf/page range;
- BootInfo alone, ambient peer bytes, a copied common digest, or a typed Kernel
  verification receipt used as authority without the exact resident
  CapSlot/RES generation and live retained endpoint;
- public MappingLease M0, disconnected registry code, timeout, or local parser
  self-report substituted for the Kernel-owned mapping receipt;
- V2/V3 mapping/parser in one process generation, dual acceptance across
  generations, old-generation retirement before the replacement triple is
  sealed and selected, or V3 runnable publication before both endpoints are
  prepublished;
- third direct spawn producer without an allocated Orchestrator window;
- slot sequence wrap, reorder, duplicate, stalled reservation, full sink,
  producer exit, consumer exit, endpoint loss, or mapping loss;
- timeout, scheduler nudge, serial marker, screenshot, host output, or
  diagnostic fallback changing the acceptance verdict.

## 10. Verification and proof posture

All cargo/xtask gates use the explicit broker execution class. Canonical static
gates after implementation are:

```bash
scripts/kagiroi_build_broker.sh --scope producer-isolated-spsc-fmt --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo fmt --check
scripts/kagiroi_build_broker.sh --scope producer-isolated-spsc-test --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test
scripts/kagiroi_build_broker.sh --scope producer-isolated-spsc-boundary --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
```

The strict boundary gate remains typed blocked if a descendant-contained
execution domain is unavailable; it is never downgraded to a diagnostic class.

The Phase 5 T0-T2 local diagnostic evidence root is
`out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json`; it digest-binds
seven authority-free local diagnostics: the focused `20/20` and full `233/233`
`libos_common` suites, ABI `196/196`,
Kernel host `586/586`, both-architecture target-binary compile checks, and
`xtask --all-targets` to the exact clean detached snapshot. It also retains the
missing-rootfs and disk-full attempts as non-promoted failures and records the
`descendant-contained` pre-exec block. Snapshot `fmt` is non-green and
canonical `xtask test` is absent, so this bundle is not a completed canonical
static gate. Target compile remains a local
diagnostic because debug missing-embed stubs do not prove actual embedded user
programs, and the ignored rootfs digest was not bound into the broker action
identity for these attempts. The later permanent fix at
`5d0f3d588c5289770b094bc6ddee0ca55dbe294a` is recorded separately in
`out/review/phase5-external-rootfs-flight-identity-v1/manifest.json`, with the
direct-Cargo negative corpus, three focused guards, host build-script guard,
and rootfs-bound x86_64/AArch64 production-target compile. It remains local
diagnostic evidence only.

Local tests, host-only mapping inspection, and generated records remain
`acceptance_eligible=false` and `release_proof=false`. Acceptance additionally
requires a same-run structured endpoint episode binding exact producer and
consumer run identities, common endpoint digest, both local projection
digests, region/extent and mapping-receipt digests, EventTx generations,
request/response sequences, invalidation/completeness, and consumer ACK.
Serial text, screenshots, and self-report are never proof.

## 11. Root-cause closure

```text
Contract: producer_isolated_spsc_transport.v1
State before: shared-writable Spawn V2 existed and lifecycle descriptor handoff named a transport that had no immutable process-generation construction contract or implementation
Missing transition: reserve every participant full PID/root/cap generation unpublished, exact SpscRegionProjection objects, six target CapSlots, four-range MappingLeases, read-only BootInfo seals, visibility-last runnable/service-generation selection, and two-EventTx endpoint activation before any payload protocol starts
Structured event added or consumed: endpoint grant published, request ready/consumed, response ready/consumed, invalidated, complete
Artifact path: digest-bound XChan2/KLog2 episode and strict Contract VM verdict
Completeness condition: exact principals, four contiguous retained extents and SpscRegionProjection objects, two EventTx directions, shared/local immutable BootInfo digests, mapping receipts, endpoint generation, atomic replacement-generation selection, terminal ACK
Invalidation condition: resource/CapSlot/mapping/EventTx/process/generation/sequence loss or drift
Legacy/fallback excluded: stale SpscRegion identifier, live BootInfo append, partial runnable generation, revoke-first cutover, cross-generation dual acceptance, per-page target caps, generic 0x08 operations, same-rights exo_grant, shared-writer V2 acceptance, public MappingLease M0, mutable BootInfo, role label authority, KEX wildcard authority, timeout, retry-as-success, text proof
Tests added: snapshot 7411e49d review bundle records seven authority-free local diagnostics; snapshot 5d0f3d588 adds the direct-Cargo negative corpus, contract/cache/projection focused guards, Kernel host build-script guard, and rootfs-bound x86_64/AArch64 production-target compile; canonical static gate remains open because fmt is non-green, canonical xtask test is absent, and descendant-contained is typed blocked before child start; T3-T4 remain pending
Live artifact expected: lifecycle handoff first, Spawn V3 after atomic cutover
Resident session: not applicable
Evidence root: out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json and out/review/phase5-external-rootfs-flight-identity-v1/manifest.json for local diagnostics only
Effect class: protection, isolation, resource multiplexing, minimal notification mechanism
Authorization mode: exact SpscRegionProjection/ExecutionLifecycleBinding kind registry plus retained extent authority, target-specific non-delegable CapSlot projection, Kernel-owned MappingLease, and visibility-last process-generation selection
Rollback anchor: 7e118b89d1314a1ba46f8f3ce04339df27da20e4 for the T0-T2 local mechanism and 5d0f3d588c5289770b094bc6ddee0ca55dbe294a for external-input identity; later activation uses its own pre-cutover anchor
Preference/trust/memory mutation: none
Negative corpus: section 9
```

### AArch64 protected-region cache mechanism correction (2026-09-07)

A fresh diagnostic guest bound to `540e9031f` traps at EL0 `DC CVAC` during
SPSC publication. `DC IVAC` is also unavailable at EL0. The implementation
correction uses existing syscall 582 with the installed protected-region token,
region-relative offset, byte length and `CacheMaintOp::Flush` or `Invalidate`.
No physical-page token is synthesized from a PFN. The Kernel retains both exact
participant operation guards, revalidates the active capability/mapping/RES
projection and bounds the operation to that region. Clean requires the exact
writer projection; invalidate requires the exact read-only projection. Combined
flush/invalidate and truncated opcodes are rejected for this protected route.
The final byte may be unaligned: protocol payload length is not a multiple-of-eight
contract. Existing privileged cache-line rounding remains inside the page-aligned
region. The endpoint retirement frontier requires drained operation guards.
This correction adds no protocol policy or retry to the Kernel. Failure remains
the T2 sticky invalidation path. Host tests and a diagnostic boot do not close T2
fresh structured evidence, surface-capture, hello-hotload, or release acceptance.

### Initial service bridge admission order (2026-09-07)

The current `LifecycleServiceAdmissionV1` consumer is the initial Orchestrator
control owner. Before its descriptor ACK is published, it validates the full
peer PID, directory generation and common endpoint digest and completes the
existing forwarding bind, process-image bind, IPC mask and `ForwardOnly` controls.
The LinuxCompat sender must finish the exact request/ACK protocol before entering
either bridge receive API. A copied ACK, timer wakeup or successful bind alone
does not make the directory live. Existing ACK completion requirements still apply.

`BindingBridge` / `BridgeBound` are libOS directory states. Reentry into either,
failure at any control step, or failed ACK publication quarantines the directory;
earlier effects are not retried or treated as rolled back. Service admission
failure is sticky without dropping its retained lifecycle owner. No Kernel owner
allowlist, PID-slot matching, new syscall, fallback or protocol policy is added.
The removed LinuxCompat self-bind/health wrappers have no remaining production
caller; Orchestrator and the existing DisplayOS controllers retain the canonical
control APIs in `kagiroi_rt`. Runtime acceptance still requires the structured
same-run evidence described above; host corpus and capsule build do not supply it.

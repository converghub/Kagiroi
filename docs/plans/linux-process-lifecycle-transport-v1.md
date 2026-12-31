---
doc_id: PLAN-LINUX-PROCESS-LIFECYCLE-TRANSPORT-V1-2026-07-19
type: plan
title: Execution Lifecycle Transport V1 and LinuxCompat Adapter
status: active_phase6_lifecycle_profile_atomic_activation_pending
owner:
  - architecture
  - abi
  - kernel
  - linux_compat
  - orchestratoros
version: 2026-07-29
source_of_truth: docs/goal.md
applies_to:
  - abi/src/bootinfo.rs
  - abi/src/cap.rs
  - abi/src/syscall.rs
  - abi/src/version.rs
  - abi/src/waitset.rs
  - kernel/src/sched/execution_retirement_core.rs
  - kernel/src/proc/**
  - kernel/src/cap/res_table.rs
  - kernel/src/cap/resid.rs
  - kernel/src/arch/*/syscall/**
  - libraryOS/ioos/src/proc/**
  - libraryOS/linux_compat/src/**
  - libraryOS/displayos/src/trace/klog2.rs
  - libraryOS/networkos/src/trace.rs
  - libraryOS/orchestratoros/src/spawn_server/initial_image_cleanup.rs
  - libraryOS/orchestratoros/src/**
  - xtask/src/cmd/boundary_policy.rs
  - docs/README.md
  - docs/goal.md
  - docs/specs/abi.md
  - docs/plans/producer-isolated-spsc-transport-v1.md
related_tests:
  - abi/src/cap.rs
  - kernel/src/sched/execution_retirement_core.rs
  - libraryOS/linux_compat/src/process_lifecycle.rs
  - libraryOS/linux_compat/tests/server_fail_closed.rs
  - kernel/src/proc/initial_image.rs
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

# Execution Lifecycle Transport V1 and LinuxCompat Adapter

Status: active implementation contract
Acceptance: local implementation only; `acceptance_eligible=false`; `release_proof=false`
Owners: LinuxCompatOS, OrchestratorOS, Kernel mechanism, ABI, tests
Replaces: disconnected B2.3A4.1 handoff label and Kernel-side Linux clone policy

## 1. Problem statement

The current initial-image commit path consumes the Kernel-local
`ExecutionCreationCommittedDormantOwnerV1` and marks
`InitialImageProcCommitSuffixV1.lifecycle_handoff_complete`, but it does not
reach the separately running `linux_compat_server` and cannot publish
`LinuxProcessLifecycleStateV1::LiveOwned`. The current
`LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1=0` is the authoritative
implementation truth. Therefore the repository must not describe B2.3A4.1 as
production lifecycle registration complete.

This is a missing cross-process contract, not a scheduler timing bug. The
Kernel contract is the runtime-neutral `execution_lifecycle.v1`; LinuxCompat
is its first production policy adapter, not a Kernel personality. It must
not be repaired by another marker, serial observation, retry loop, timeout,
same-process static call, or compatibility fallback.

## 2. Boundary ownership

### LinuxCompatOS owns policy

- Linux parent, process-group, thread-group, clone, clear-child-tid, wait, reap,
  and terminal lifecycle policy.
- The fixed `LinuxProcessLifecycleRegistryV1` and its non-Copy
  `PreSubmit -> Submitted -> LiveOwnedPendingAck -> LiveOwned/Quarantined`
  owners.
- Translation of Linux clone flags into a policy-free mechanism plan.
- Exact lifecycle invalidation and retirement after Kernel mechanism failure.

### OrchestratorOS owns product creation policy

- Image resolution, namespace/capability policy, resource budgets, QoS, and
  staged task publication.
- Selection of `EndpointBound` for dynamic `RuntimeId::LINUX` targets. The
  Kernel never infers image/runtime type.
- Parent custody for initial-image and clone/thread creation until an exact
  lifecycle run permit is consumed.
- Bounded cleanup owners for target, namespace, ACL, lifecycle offer, and
  invalidation delivery.
- Deferred response publication: an endpoint-bound create request cannot
  become a success response before an admitted receipt is dequeued.

### Kernel owns minimal mechanism

- Protection/isolation and exact full-generation PID, root, address-space
  incarnation, address revision,
  endpoint binding generation, sequence, and digest validation.
- A fixed-capacity, one-shot lifecycle mailbox and run-permit inventory.
- Closed creation admission and atomic permit consumption before runnable
  admission.
- Typed invalidation on endpoint loss, creator loss, identity drift, partial
  transition, or target teardown.
- A separate typed boot-service admission mechanism for reserved/bootstrap
  services, independent of the execution-lifecycle endpoint.

The Kernel must not interpret Linux parentage, process groups, clone flags,
signal policy, retry policy, runtime type, endpoint role, or protocol meaning.
Policy fields and the endpoint role are opaque digest-bound transport payload
from the Kernel's point of view. The fixed mechanism-plan envelope is parsed
only for policy-free protection/isolation/resource operations.

## 3. Dedicated endpoint

Execution lifecycle registration uses a dedicated endpoint resource. It must
not alias the Linux syscall-forward endpoint, the AgentWorkspaceOS
process-image broker, RemoteOps, or a text-log channel.

An endpoint binding contains:

- exact full-generation `server_pid`;
- nonzero, nonwrapping `binding_generation`;
- endpoint resource authority and owner-operation pin;
- domain-separated `binding_digest`;
- opaque endpoint-role digest selected by Orchestrator policy. The first
  production role is `linux_process_lifecycle.v1`, but the Kernel binds only
  the digest.

Rebinding is rejected while any pre-admission offer, delivery, policy ACK, run
permit, or invalidation remains bound to the old generation. Server exit
terminalizes those slots before replacement. A post-admission per-PID mirror
becomes `EndpointLostPostAdmission`; it cannot be adopted by the new endpoint
generation, but it does not block rebinding and the Kernel does not kill the
existing execution.

This endpoint uses a new runtime-neutral identity core based on
`exact_pid_identity_is_valid_v1`; it does not reuse the dynamic-PID-only Linux
terminal endpoint. Reserved service PIDs are valid endpoint identities when
the exact resource grant allows them, while bootstrap admission remains
independent of this endpoint.

ABI allocation is fixed at protected resource type `0x08`, immutable object
kind 2, `WaitSetFlags` bit 9, and
`WaitObjectClassV1::ExecutionLifecycle = 11`. The object is Kernel-minted,
S-only, and added to the architecture-neutral generic-operation deny set.

`PROTECTED_ENDPOINT_RESOURCE_TYPE_V1=0x08` is the single canonical resource
class shared with Producer-Isolated SPSC kind-1
`SpscRegionProjection` objects.
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1=1` /
`SpscRegionProjection` and
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1=2` /
`ExecutionLifecycleBinding` are the only immutable registry identifier/name
pairs; the latter is BIND's exact kind. Syscall 625 `BIND`, with the split
request/result records defined below, is the only kind-2 minting origin. Its
`ResId` payload is an opaque, nonzero, nonwrapping Kernel allocator identity;
it does not encode the server PID, object kind, role, or policy. Its `CapToken`
has exactly `Rights::S`; `R`, `W`, `X`, `M`, `T`, `D`, `A`, and every unknown
bit are rejected. The token is usable only with the matching live ResTable
authority generation/incarnation, immutable kind-2 registry entry, hidden
CapSlot, endpoint binding generation, exact server PID, and binding digest.

The ABI freeze removes `0x08` from the current `0x06..=0x08` `GenericFs`
classification rather than adding a second interpretation. The resulting
generic range is exactly `0x06..=0x07`; `0x08` is inserted in sorted order in
`KERNEL_MINTED_RESOURCE_TYPES_V1`, is classified `NotObservable`, and is denied
by generic claim, grant, transfer, `SYS_EXO_REVOKE` with `lease_id=0` (the
generic drop operation), and page-map policy. This deletion is allowed only
after an exhaustive authority-origin inventory proves there is no
production use of generic type `0x08`. The inventory is not limited to
`ResId::make` or `ResId::try_make`: it includes `ResId::new`, raw `u32`
`res_id`, shifts/ORs that construct the high type nibble, `CapToken`,
`CapSpecV1`, KEX capability lists, service manifests and whitelists, generated
Rust/includes, JSON/TOML inputs, and executable test fixtures. After the
shared ABI freeze, only the typed kind-1 `SpscRegionProjection` constructor and
kind-2 `ExecutionLifecycleBinding` BIND constructor may mint type `0x08`;
BIND remains the sole kind-2 origin. Negative tests must prove every generic
architecture adapter rejects `0x08` and that cross-kind substitution cannot
authorize either path. The stale
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion` pair is never
an alias and must be rejected by source guards, parsers, fixtures, and
generated inputs.

### Exhaustive pre-evacuation `0x08` baseline ledger (historical evidence)

The pre-evacuation snapshot was **not** clear for allocation. The following
ledger is the exhaustive known type-`0x08` baseline for that frozen snapshot,
including production descriptor fallback values, test-only mints, one raw
fixture, and the ABI documentation/classification that authorized generic use.
It records the evidence used to perform caller-zero evacuation; it is not a
current-source inventory and does not by itself prove ABI reclassification.
Every row was an ABI-freeze prerequisite, not follow-up cleanup:

| Pre-evacuation location and exact baseline | Pre-evacuation role | Required evacuation/freeze action | Required post-freeze assertion |
| --- | --- | --- | --- |
| `abi/src/cap.rs`: the `0x06..=0x08` prose and `claim_scope_class_v1` match arm | production generic-claim classification | shrink both to exactly `0x06..=0x07`, add `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1` to the sorted Kernel-minted registry, classify it `NotObservable`, and deny all generic mutation adapters | no generic operation can mint, observe, grant, transfer, use `SYS_EXO_REVOKE lease_id=0` to drop, or map type `0x08` |
| `docs/specs/abi.md`: both `GENERIC_EXTENSION` rows and the `claim_scope_class_v1` explanation | normative ABI text still grants generic type `0x08` | change both tables and the explanatory range to `0x06..=0x07`; add one `0x08 PROTECTED_ENDPOINT` row with opaque allocator payload and immutable kind registry | code and both normative ResID tables describe one interpretation only |
| `libraryOS/displayos/src/trace/klog2.rs`: `0x8002_0001`, `0x8002_0002`, `0x8002_0003` | production descriptor ring identity, test synthetic doorbells, and production `.unwrap_or(...)` fake-doorbell fallback | migrate only the owner-defined ring identity to typed generic-extension type `0x06`; confine synthetic doorbell IDs to `#[cfg(test)]` and exact `EVENT_TX` type `0x0D` fixtures with nonzero payload and exact rights/stats/owner/target validation; delete the production doorbell fallback and return typed stream-unavailable before descriptor publication unless both Kernel-minted EventTx capabilities are present and validated | no production descriptor can contain a fabricated doorbell or any type-`0x08` field |
| `libraryOS/networkos/src/trace.rs`: `0x8004_0001`, `0x8004_0002`, `0x8004_0003` | production descriptor ring identity, test synthetic doorbells, and production `.unwrap_or(...)` fake-doorbell fallback | migrate only the owner-defined ring identity to typed generic-extension type `0x07`; confine synthetic doorbell IDs to `#[cfg(test)]` and exact `EVENT_TX` type `0x0D` fixtures with nonzero payload and exact rights/stats/owner/target validation; delete the production doorbell fallback and return typed stream-unavailable before descriptor publication unless both Kernel-minted EventTx capabilities are present and validated | no production descriptor can contain a fabricated doorbell or any type-`0x08` field |
| `kernel/src/cap/res_table.rs`: exactly 11 `ResId::make(8, ...)` calls across `group_exit_transfers_exact_generation_to_canonical_external_owner` (3), `group_exit_transfer_rejects_wrong_identity_and_drop_restores_original` (1), `group_exit_rotate_keeps_release_transfer_and_retain_semantics_disjoint` (3), `group_exit_mixed_terminal_journal_releases_owner_and_restores_retained_exactly` (2), and `group_exit_retains_exact_external_owner_without_transferring_authority` (2) | test-only generic identities; none tests type-`0x08` semantics | use type `0x06` in the transfer and journal cases and type `0x07` in the mixed/external-owner cases; both are surviving generic-extension classes and preserve cross-class generic coverage without reserving `0x08` | constructor inventory has zero legacy/generic type-`0x08` mints |
| `libraryOS/orchestratoros/src/spawn_server/initial_image_cleanup.rs`: exactly one `0x8800_0000 | pid` | test-only malformed raw root receipt fixture | replace it with `ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0`; this fixture is an ENV_ROOT identity, not a generic extension | raw-literal inventory cannot hide a second type-`0x08` origin |

### Phase4 source-frozen disposition (2026-07-25)

The source-frozen Phase4 review records the old `0x8002_0001..0003`,
`0x8004_0001..0003`, 11 `ResId::make(8, ...)` test mints, and
`0x8800_0000 | pid` executable fixture as evacuated from production/test
origins. A deliberate boundary-policy negative-corpus string is not an
authority origin. This establishes caller-zero for those pre-evacuation
origins only.

The checked-in ABI/classification now reserves type `0x08` exclusively for
protected endpoints. `abi/src/cap.rs` classifies only `0x06..=0x07` as
`GenericFs`, includes `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1` in the sorted
Kernel-minted registry, and classifies it `NotObservable`. Both normative
ResID tables in `docs/specs/abi.md` describe the same single interpretation.
This is a source/wire freeze; it does not create a runtime minting origin.

Therefore the Phase4 disposition is:

```text
pre_evacuation_origin_callers=0
abi_0x08_reclassification=complete
protected_endpoint_runtime_allocation=unavailable
EXO_ABI_MINOR=0x0011
EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1=off_both_arch
syscalls_625_630=explicit_enosys_both_arch
acceptance_eligible=false
release_proof=false
```

This disposition claims only the ABI `0x0011` type/kind/rights/budget/wire
freeze. It does not claim protected-endpoint runtime implementation, product
progress, acceptance, or release proof. Runtime allocation remains unavailable
until the retained owner, exact projections, MappingLease custody, BootInfo
seal, and typed lifecycle origin are implemented.

### Prior Phase5 shared-generation substrate disposition (2026-07-26)

The bounded unpublished-generation owner, exact allocator/CapTable/RES/EventTx/
MappingLease custody, selector frontier, rollback/quarantine, and both
architecture descriptor journals are implemented as local mechanisms. Clean
detached tree `ff714c980861323a46b5d91f957e4387f89909ae` from implementation
commit `62d8994896efeffcf9afd04466ae98af781bf52f` passed the Phase 5 host
tests and x86_64/AArch64 production-target compile checks under source
generation
`15b24804bbae67ff7ae2c3981de6f4c71d27827546b68c22323a64477ef99b90`;
the local diagnostic bundle is
`out/review/phase5-execution-generation-substrate-v1/manifest.json`. The exact
snapshot workspace xtask compile and full fmt remain non-green due to
pre-existing HEAD baselines outside the implementation index, and governed
`boundary-policy` typed-blocked before child start because the required native
execution domain was unavailable. Internal protected-endpoint construction
mechanisms are present, but production construction callers remain zero. None
of these local diagnostics is runtime/live, acceptance, or release proof.

This does not complete shared T1 or begin libOS T2. Kernel production usage of
`ProducerIsolatedSpscBootGrantV1` remains zero. The two exact 160-byte grants,
normative common/local digest construction, both unpublished BootInfo writes
and exact read-only seals, retained `BootInfoSealed -> Active` receipt, and
typed Kernel verification of one local entry against six exact resident
CapSlots/RES generations are still absent. `SYS_CAP_QUERY` and the kind-2 BIND
result are not verification substitutes. Slice B/C and ABI `0x0012` activation
remain blocked until this exact boundary is implemented and source-guarded.

### Phase5 T0-T2 local mechanism closeout (2026-07-29)

The preceding disposition is historical. Phase 5 T0-T2 local mechanism work
is now closed at `7e118b89d1314a1ba46f8f3ce04339df27da20e4`. Exact paired
unpublished-generation/BootInfo construction, read-only seal, retained
local-projection correlation, strict libOS parsing, runtime wire, and the
private disconnected four-region/two-EventTx state machine are implemented.
The runtime constructor is test-only, its sealed fallible port has only a test
implementation, and production constructor, port implementation, and caller
counts remain zero.

Local diagnostic verification records focused `libos_common` `20/20` and full
`libos_common` `233/233` under
`out/review/phase5-producer-isolated-spsc-t2-v1/manifest.json`. The exact clean
detached local-diagnostic snapshot is
`7411e49d102a59b959bb3c4ee6cfd8f97ee144f9` (tree
`bc4f18cf244494bdb6b0a5d80731903643ec6906`, source generation
`eac8c1c4fa50363b08720687f961af3fb73137b30c5f24b1dd1d4aae016a3943`).
The bundle records seven green authority-free local diagnostics, failed
attempts remain non-promoted, and the canonical static gate remains open:
snapshot `fmt` is non-green, canonical `xtask test` is absent, and the
`descendant-contained` boundary gate is typed blocked before child start. This
is not runtime/live, embedded image, acceptance, or release proof. ABI minor
is still `0x0011`; the ignored rootfs digest is recorded but not bound into the
broker action identity, so exact external-input compile proof is not claimed.
Protected-endpoint feature bit 15 is off on both
architectures, syscalls 625..631 are explicit `ENOSYS`, lifecycle production
origin is `0`, and `initial_process_lifecycle_transport=false`.

The historical external-input gap is permanently closed by commit
`5d0f3d588c5289770b094bc6ddee0ca55dbe294a`. Its clean detached source
generation
`5aa8f27af9bb4c8e065a5d77d31e1c13fb035e64a5f4bea1f31fb05f0534fb08`
and bundle
`out/review/phase5-external-rootfs-flight-identity-v1/manifest.json` record the
broker/build-script/cache guards, direct-Cargo negative corpus, and rootfs-bound
x86_64/AArch64 production-target compile. These remain local diagnostics and
do not change the open canonical static gate, ABI minor, feature bit, origin,
acceptance, or release status.

Phase 6 proceeds in the minimum order `ExecutionLifecycleCoreV1` Slice A,
caller-zero adapter B, disconnected transaction C, then one atomic Slice D ABI
`0x0012` cutover. Slices A-C cannot publish product messaging or raise the
origin/proof flags. Only the final coherent both-architecture cutover may
change origin `0 -> 1`.

The historical DisplayOS/NetworkOS ring values were not doorbell authority.
Their evacuation to `0x06`/`0x07` was justified only because the ring
descriptors are libOS-owned generic-extension identities. Synthetic doorbells are
`#[cfg(test)]`-only type-`0x0D` EventTx-shaped fixtures so the hardened
descriptor validator exercises exact type, nonzero payload, rights, stats,
owner, target, and distinct-identity checks. They remain non-authoritative and
must never be substituted in production. Failure to create or validate either
live Kernel-minted EventTx capability fails closed, emits no usable descriptor,
and cannot be converted to acceptance by a cached descriptor, fake nonzero
`res_id`, diagnostic artifact, or host observation.

The source guard must parse integer tokens after removing Rust digit
separators and suffixes and must cover constructors, raw literals,
`ResId::new`, `CapToken`/`CapSpecV1`, shifts/ORs, generated includes,
manifests, JSON/TOML, and executable fixtures. A substring-only grep is not an
exhaustive guard. The post-cutover allowlist contains the canonical numeric
declaration, ABI/documentation references, deliberate negative-corpus inputs,
the typed kind-1 `SpscRegionProjection` constructor, and the single kind-2
`ExecutionLifecycleBinding` BIND mint implementation. No other reference may
publish authority. If any additional
production caller, manifest entry, or raw descriptor field is found, the ABI
slice stops until it is deleted or migrated. No alias, compatibility token,
dual classification, fabricated doorbell, or fallback resource type is
permitted.

### ABI minor and feature staging

The checked-in implementation truth is `EXO_ABI_MINOR=0x0011`. The completed
control-surface freeze evacuated type `0x08`, reserved the lifecycle records
and syscalls, and defined
`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1 = 1 << 15`, but advertises that bit on
neither architecture. The stale
`EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1` is caller-zero and deleted; an alias,
re-export, generated synonym, or compatibility constant is forbidden. In minor
`0x0011`, the exact syscall names
`exo_execution_lifecycle_bind` (625),
`exo_execution_lifecycle_offer_submit` (626),
`exo_execution_lifecycle_endpoint_dequeue` (627),
`exo_execution_lifecycle_endpoint_ack` (628),
`exo_execution_lifecycle_creator_dequeue` (629), and
`exo_execution_lifecycle_creator_ack` (630) return explicit `-ENOSYS` on both
x86_64 and AArch64. Correlation syscall 631 is also reserved as explicit
`-ENOSYS` on both architectures. At the historical D0 contract-freeze
snapshot, `MAX_SYSCALL_NR` remained 631 and syscall 632 was absent. D1 is now
implemented at `ebf8c8bc7`: `MAX_SYSCALL_NR=632`, the exact 64-byte record is
frozen, and syscall 632 is explicit `-ENOSYS` on both architectures with zero
handler, wrapper, import, export, or caller.

The Slice D production cutover is a distinct atomic `0x0012` slice. On
AArch64, it removes the scalar syscall 608 V1 contract, makes syscall 608 the
single EndpointBound V2 wire, and activates the separately tagged
direct-admission wire defined below. It also connects exactly one lifecycle
production origin and turns feature bit 15 on for both architectures only
when both architectures simultaneously provide the dedicated exact BootInfo
read-only seal, retained protected endpoint owner, exact target CapSlot
projection, internal four-range MappingLease, split EventTx projection,
lifecycle small profile, structured roundtrip, caller-zero guard, and
production origin transition from zero to exactly one. No snapshot may
advertise bit 15 while retaining the old syscall 608 ABI, a zero production
origin, an incomplete BIND/service-admission path, an architecture-local
partial activation, or a compatibility parser.

### Admission-class binding and direct initial-image commit

The Slice D audit found that scalar syscall 608 currently commits three
different owner classes: dynamic Linux, reserved/bootstrap services, and
non-Linux dynamic targets. Replacing it with an EndpointBound-only record
without another typed transition would either strand the latter two classes or
force a forbidden dual parser. This is a missing mechanism contract, not a
reason to keep the scalar ABI.

Every dynamic create therefore binds exactly one policy-free run-admission
class before the Kernel allocates the target:

- `EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1 = 1`;
- `EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1 = 2`.

The replacement digest identifier and bytes are exact:
`INITIAL_IMAGE_REGISTRATION_ADMISSION_BOUND_DOMAIN_V1` =
`b"kagiroi.initial_image.registration.admission_bound.v1\0"`. The tagged local
commit kind constants are exact:
`EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1 = 1` and
`EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1 = 2`.

At the atomic `0x0012` cutover, `EnvCreateRequestV3.flags` accepts exactly one
of those values. Zero, combined bits, and unknown bits are invalid.
`EnvCreateResultV3.flags` and `ExecutionCreationBindingV1.flags` must equal the
request value. The canonical registration digest includes the exact class
once under one new admission-bound digest domain; the old class-free digest
profile is deleted in the same atomic cutover, with no dual digest. The Kernel
stores and compares the class as mechanism identity but never infers
`RuntimeId` or interprets Linux policy. OrchestratorOS alone chooses
`EndpointBound` for dynamic Linux and `LocalDirect` for other dynamic
products.

The D1 reservation assigns syscall 632 as
`SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE`. It accepts one exact 64-byte
`ExecutionLocalInitialImageCommitRequestV1` and no other shape:

| Offset | Bytes | Field | Exact rule |
| ---: | ---: | --- | --- |
| 0 | 2 | `version` | `EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_VERSION_V1 = 1` |
| 2 | 2 | `size` | `64` |
| 4 | 2 | `kind` | `BootstrapService=1` or `DynamicLocalDirect=2` |
| 6 | 2 | `reserved0` | zero |
| 8 | 1 | `acceptance_eligible` | zero |
| 9 | 1 | `release_proof` | zero |
| 10 | 6 | `reserved1` | all zero |
| 16 | 40 | `abort_capability` | exact retained creator/target/root/RES generation |
| 56 | 8 | `admission_generation` | exact nonzero syscall-623 delivery epoch for bootstrap or exact nonzero execution-creation transaction generation for dynamic local |

The fixed tag selects one of two disjoint retained owner variants; it is not a
length heuristic or fallback:

- `BootstrapService` interprets `admission_generation` only as the delivered
  bootstrap epoch, must match a delivered
  `BootstrapInitialImageCommittedOwnerV1` and its exact delivery epoch, then
  consumes only `BootServiceAdmissionOwnerV1`;
- `DynamicLocalDirect` interprets `admission_generation` only as the execution
  creation transaction generation, must match a dynamic
  `ExecutionCreationBindingV1` whose class is exactly `LocalDirect` and whose
  transaction generation is exact, then consumes only
  `DynamicLocalInitialImageCommittedOwnerV1` plus a typed local-direct
  run-admission owner; it never reuses `BootServiceAdmissionOwnerV1`;
- an `EndpointBound` creation is rejected by syscall 632 before any mutation
  and can run only through syscall 608 plus the matching non-Copy permit claim;
- an internal boot PID uses the existing typed bootstrap chain directly and
  never fabricates a delivery epoch or enters a userspace syscall.

Both argument registers and records are fixed: syscall 632 uses
`arg0=request`, `arg1=64`, and `arg2..arg5=0`; it has no success copyout.
Minor `0x0011` may reserve the name and explicit `ENOSYS` dispatch while all
callers/wrappers remain zero. The `0x0012` activation must migrate every old
scalar caller, delete the old `exo_commit_env` wrapper and
`handoff_before_run_admission` path, reject dynamic-to-bootstrap and
EndpointBound-to-direct crossovers, and expose no compatibility parser.

D4 also freezes a structured `initial_image.run_admission.v1` episode. Its
`InitialImageAdmissionReadyV1` event binds the same-run identity, exact target
full PID/root, dynamic admission class or bootstrap kind, admission generation,
creation registration digest when dynamic, abort-authority identity digest,
and the consumed typed Ready transition.
`InitialImageAdmissionInvalidatedV1` binds the same identity plus the exact
typed reason and last complete transition for any post-reservation failure.
The digest-bound KLog2/Contract VM episode is the runtime artifact path;
syscall return value, host stdout, serial text, or the copied 64-byte request
alone is never acceptance evidence.

This episode has its own completeness rule and is not judged by the
EndpointBound lifecycle complete set in section 9. A bootstrap or LocalDirect
episode is complete only after the exact branch-specific non-Copy committed
owner and matching run-admission owner are consumed into one typed Ready
composite, the bounded infallible runnable publication succeeds, and exactly
one matching `InitialImageAdmissionReadyV1` is present. Any failure after the
reservation frontier is invalid only after the exact target remains closed or
quarantined and exactly one matching
`InitialImageAdmissionInvalidatedV1` records its last complete transition; it
must have no Ready event. A malformed kind, wrong owner/class/generation,
wrong capability, or other pre-reservation input failure is mutation-zero
rejection and creates neither event. Section 9 remains the separate
EndpointBound lifecycle completeness/invalidation contract.

## 4. ABI records

All authority-path ABI records have fixed size, explicit version/size, zero
reserved fields, domain-separated SHA-256 binding,
`acceptance_eligible=0`, and `release_proof=0`. Delivery and ACK records carry
their exact digest. The token-free endpoint descriptor defined below is a
non-authoritative projection: its exact bytes are bound by its typed handoff
envelope and its Kernel-minted binding digest, not by a second authority digest.
An input
record whose canonical digest is Kernel-minted, such as
`ExecutionLifecycleOfferSubmitV1`, never accepts a caller-supplied self-digest;
the Kernel computes it only after validating the complete fixed record. The
mailbox has 64 fixed slots. Every copied descriptor is non-authoritative; only
the matching Kernel slot and non-Copy owner can advance state.

### Canonical V1 numeric allocation

All enum fields are `u16` little-endian values. Zero is invalid except for
`ExecutionLifecycleReasonV1::None`, which is valid only on a successful permit
or admitted receipt. Unknown values, values allocated to another lane, and
reserved values reject before mutation. These assignments are final for V1:

```rust
pub const EXECUTION_LIFECYCLE_ABI_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1: u16 = 1;
pub const EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_VERSION_V2: u16 = 2;
pub const EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1: u64 = 1 << 15;
pub const PROTECTED_ENDPOINT_RESOURCE_TYPE_V1: u8 = 0x08;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1: u16 = 2;

#[repr(u16)]
pub enum ProtectedEndpointObjectKindV1 {
    SpscRegionProjection = 1,
    ExecutionLifecycleBinding = 2,
}
pub const EXECUTION_LIFECYCLE_WAITSET_BIT_V1: u64 = 1 << 9;
pub const EXECUTION_LIFECYCLE_WAIT_OBJECT_CLASS_V1: u16 = 11;
pub const EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1: usize = 64;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1: u16 = 256;
pub const EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1: u16 = 192;

pub const EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1: u16 = 0x0101;
pub const EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1: u16 = 0x0102;
pub const EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1: u16 = 0x0201;
pub const EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1: u16 = 0x0202;

#[repr(u16)]
pub enum ExecutionLifecycleOperationV1 {
    Invalid = 0,
    InitialProcess = 1,
    ThreadClone = 2,
}

#[repr(u16)]
pub enum ExecutionLifecycleEventKindV1 {
    Invalid = 0,
    Offer = 1,
    Permit = 2,
    AdmittedReceipt = 3,
    Invalidation = 4,
}

#[repr(u16)]
pub enum ExecutionLifecycleDecisionKindV1 {
    Invalid = 0,
    Permit = 1,
    Reject = 2,
    InvalidationAck = 3,
}

#[repr(u16)]
pub enum ExecutionLifecycleCreatorAckKindV1 {
    Invalid = 0,
    AdmittedReceipt = 1,
    Invalidation = 2,
}

#[repr(u16)]
pub enum ExecutionLifecycleReasonV1 {
    None = 0,
    PolicyRejected = 1,
    EndpointLost = 2,
    CreatorLost = 3,
    TargetTeardown = 4,
    IdentityDrift = 5,
    ReorderedTransition = 6,
    DuplicateOrReplay = 7,
    WrongDigest = 8,
    OwnerCustodyLost = 9,
    CopyFault = 10,
    CapacityExhausted = 11,
    MappingCustodyLost = 12,
    RegistryConflict = 13,
    MechanismRejected = 14,
    TargetQuarantined = 15,
    EndpointGenerationRetired = 16,
    CreatorGenerationRetired = 17,
    OutcomeUnknown = 18,
    PayloadInvalid = 19,
    UnsupportedOperation = 20,
    SequenceExhausted = 21,
    ResourcePublicationFailed = 22,
    TargetAbsent = 23,
    CommitRejected = 24,
}

#[repr(u16)]
pub enum ExecutionLifecycleTargetDispositionV1 {
    Invalid = 0,
    ClosedPresent = 1,
    TargetAbsent = 2,
    OutcomeUnknown = 3,
    AdmittedPresent = 4,
}

#[repr(u16)]
pub enum ExecutionLifecycleLastTransitionV1 {
    Invalid = 0,
    OfferReserved = 1,
    OfferAvailable = 2,
    OfferDelivered = 3,
    PolicyDecisionApplied = 4,
    PermitAvailable = 5,
    PermitDelivered = 6,
    CommitConsumed = 7,
    AdmittedReceiptAvailable = 8,
    AdmittedReceiptDelivered = 9,
    CreatorAcked = 10,
}

#[repr(u16)]
pub enum ExecutionLifecycleObservedClosedPhaseV1 {
    Invalid = 0,
    PreparedClosed = 2,
    CommittingClosed = 3,
    CommittedDormant = 4,
    ThreadParentCapturedClosed = 0x0101,
}

pub const EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1: u16 = 1 << 0;
pub const EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1: u16 = 1 << 1;
pub const EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1: u16 = 1;
```

The endpoint lane accepts only `Offer` and `Invalidation` events. The creator
lane accepts only `Permit`, `AdmittedReceipt`, and `Invalidation`. A `Permit`
decision requires reason `None`, disposition `ClosedPresent`, and one exact
mechanism-plan envelope. `Reject` requires a nonzero reason, one of
`ClosedPresent`, `TargetAbsent`, or `OutcomeUnknown`, and a zero plan body.
`InvalidationAck` must repeat the delivered invalidation reason/disposition and
also has a zero plan body. An admitted receipt has reason `None` and disposition
`AdmittedPresent`. Creator ACK kind must match the delivered creator event;
`Permit` has no creator-ACK kind and is consumed only by syscall 608.
LinuxCompat may originate only `PolicyRejected`, `RegistryConflict`,
`MechanismRejected`, `TargetQuarantined`, `PayloadInvalid`, or `TargetAbsent`
on a `Reject` decision. Every other nonzero reason is Kernel-minted from exact
retained mechanism state; copied input cannot select an invalidation reason.
Wire invalidations accept only audience masks `1`, `2`, or `3`; unknown bits
reject. If exact retirement leaves no audience, the internal terminal owner
uses mask zero only to finalize the slot and never exposes a zero-mask record.

The ThreadClone operation and its two schema numbers are numeric reservations
only. Slice A/B validators do not accept a ThreadClone record in any lane: they
return mutation-zero `-EOPNOTSUPP` with typed diagnostic reason
`UnsupportedOperation` before slot reservation, digest-ledger mutation, or
owner creation. ThreadClone becomes accepted only after the A4.2 payload
contract for those already allocated schema numbers is frozen and its atomic
cutover lands. A different operation must allocate a new number and schema; it
cannot overload an InitialProcess payload by length, flags, or heuristic
parsing.

### Distinct policy and mechanism-plan envelopes

```rust
const EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1: u16 = 512;
const EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1: usize = 432;

#[repr(C)]
struct ExecutionLifecyclePolicyEnvelopeV1 {
    version: u16,
    size: u16,
    schema: u16,
    operation: u16,
    payload_len: u16,
    acceptance_eligible: u8,
    release_proof: u8,
    reserved0: [u8; 4],
    payload: [u8; 432],
    envelope_digest: Digest256,
    reserved1: [u8; 32],
}

#[repr(C)]
struct ExecutionLifecycleMechanismPlanEnvelopeV1 {
    version: u16,
    size: u16,
    schema: u16,
    operation: u16,
    payload_len: u16,
    acceptance_eligible: u8,
    release_proof: u8,
    reserved0: [u8; 4],
    payload: [u8; 432],
    envelope_digest: Digest256,
    reserved1: [u8; 32],
}
```

The two records have an identical 512-byte wire layout but are distinct
newtypes, never aliases or a shared semantic wrapper. The policy envelope is
opaque to the Kernel; only the mechanism-plan envelope may be parsed as fixed,
policy-free resource operations.

`payload_len <= 432`; `acceptance_eligible=0`, `release_proof=0`, the unused
payload tail, and every reserved byte are mandatory. The policy envelope digest domain is
`kagiroi.execution_lifecycle.policy_envelope.v1`; the mechanism-plan domain is
`kagiroi.execution_lifecycle.mechanism_plan_envelope.v1`. Each digest binds
version, size, schema, operation, payload length, proof-boundary bytes, the
exact outer correlation identity, and all 432 payload bytes. Validators must
accept that outer identity as an explicit argument; no context-free digest
validator is public. The offer binds the policy digest; the plan binds the
exact offer digest. Cyclic digests are forbidden. `payload_len > 432` is an ABI
validation error and every syscall maps it to mutation-zero `-EINVAL`. A
private validator may name its internal branch `PayloadTooLarge`, but that name
is not a distinct wire/syscall verdict and must be converted to `-EINVAL`
before any owner, slot, resource, CapSlot, or watermark mutation. No shared
static, hidden channel, RemoteOps, `linux_forward`, or fallback may carry the
omitted bytes. Compile-time size and alignment assertions freeze both records
at exactly 512 bytes.

### InitialProcess policy payload freeze

`ExecutionLifecycleInitialProcessPolicyPayloadV1` is exactly 128 bytes,
8-byte aligned, and is the only payload accepted when the policy envelope has
schema `0x0101`, operation `InitialProcess`, and `payload_len=128`. All integer
fields are little-endian. The remaining envelope payload bytes 128..432 are
zero and are included in the envelope digest.

| Offset | Bytes | Field | Exact rule |
| ---: | ---: | --- | --- |
| 0 | 2 | `version` | `EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1 = 1` |
| 2 | 2 | `size` | `128` |
| 4 | 4 | `flags` | zero; V1 has no optional policy mode |
| 8 | 4 | `leader_pid` | nonzero full-generation PID; equals creation target PID |
| 12 | 4 | `parent_pid` | PID 1 reaper placeholder or exact live full-generation parent; not `leader_pid` |
| 16 | 4 | `process_group` | `leader_pid` or exact live Linux process-group leader |
| 20 | 4 | `reserved0` | zero |
| 24 | 8 | `execution_root` | nonzero, 4-KiB aligned, equals creation binding root |
| 32 | 8 | `execution_address_space_incarnation` | nonzero exact MappingLease/address-space incarnation |
| 40 | 8 | `target_address_revision` | nonzero, equals creation binding address revision |
| 48 | 80 | `reserved1` | all zero |

The Orchestrator constructs this complete policy payload from retained product
creation custody. The Kernel validates only the envelope framing, schema,
length, digest, zero tail, and equality to the outer operation; it transports
the policy bytes opaquely. LinuxCompat alone interprets `parent_pid` and
`process_group`, revalidates their live registry referents, requires the leader
and execution identity to match the Kernel mechanism receipt, and rejects the
payload before `Installing` if any field drifts. No omitted policy byte may be
supplied through Proc statistics, a shared static, `linux_forward`, RemoteOps,
or a second record.

### InitialProcess mechanism-plan payload freeze

`ExecutionLifecycleInitialProcessMechanismPlanPayloadV1` is exactly 192 bytes,
8-byte aligned, and is the only payload accepted when the mechanism-plan
envelope has schema `0x0201`, operation `InitialProcess`, and
`payload_len=192`. All integer fields are little-endian. The remaining envelope
payload bytes 192..432 are zero and are included in the envelope digest.

| Offset | Bytes | Field | Exact rule |
| ---: | ---: | --- | --- |
| 0 | 2 | `version` | `EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1 = 1` |
| 2 | 2 | `size` | `192` |
| 4 | 4 | `flags` | zero |
| 8 | 4 | `target_pid` | exact full-generation creation target |
| 12 | 2 | `run_admission_mode` | `EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1 = 1` |
| 14 | 2 | `resource_operation_count` | zero for InitialProcess V1 |
| 16 | 8 | `target_root` | exact execution root |
| 24 | 8 | `execution_address_space_incarnation` | exact nonzero incarnation from the policy and Kernel receipt |
| 32 | 8 | `target_address_revision` | exact nonzero execution-address revision |
| 40 | 8 | `registry_generation` | exact nonzero `LiveOwnedPendingAck` generation; equals decision header |
| 48 | 8 | `topology_sequence` | exact nonzero LinuxCompat topology sequence; equals decision header |
| 56 | 8 | `transaction_generation` | exact Kernel creation transaction generation from mechanism receipt |
| 64 | 8 | `endpoint_binding_generation` | exact live endpoint generation |
| 72 | 32 | `mechanism_receipt_digest` | exact nonzero receipt digest delivered with the offer |
| 104 | 32 | `policy_envelope_digest` | exact digest stored in the submitted offer |
| 136 | 32 | `offer_digest` | exact Kernel-minted offer digest |
| 168 | 24 | `reserved0` | all zero |

The Kernel parses only this policy-free payload. It requires every duplicated
identity/generation/digest to equal the retained slot, creation binding,
mechanism receipt, endpoint decision header, and exact execution-address
identity. `resource_operation_count=0` is intentional: initial-image memory,
namespace, and capability preparation already belongs to the retained creation
transaction. A nonzero count, another admission mode, a nonzero flag/reserved
byte, or a mismatched payload/tail rejects before `PolicyDecisionApplying` and
cannot mint a permit. New resource operations require a new schema number; V1
does not encode a variable operation array or pointer.

`registry_generation` and `topology_sequence` are opaque endpoint-authenticated
correlation values at the Kernel boundary. The Kernel checks only their
nonzero form, exact equality between the decision header and mechanism payload,
digest binding, and replay consistency with its retained lifecycle slot. It
does not inspect, mirror, or reconstruct a LinuxCompat registry or pending
owner. LinuxCompat alone validates those values against its private non-Copy
`LiveOwnedPendingAck` owner before issuing ENDPOINT_ACK; after Kernel ACK success
it performs an allocation-free, infallible owner transition to `LiveOwned`.
Failure before syscall success leaves the Kernel slot unchanged and quarantines
the private owner. Server loss after Kernel success is handled by exact endpoint
generation invalidation, not by importing Linux policy state into the Kernel.

### Exact V1 byte layouts

All integers are little-endian and every table below is an exact `repr(C)` byte
contract. `Digest256`, `Correlation128`, `CapToken`,
`EnvAbortCapabilityV1`, and `ExecutionCreationBindingV1` remain fixed at 32,
16, 16, 40, and 104 bytes respectively. ABI tests use compile-time size,
alignment, and `offset_of!` assertions for every row. A variant validator must
also reject any nonzero byte in an unused tagged-body tail.

The two 512-byte envelopes share these offsets while remaining distinct
newtypes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 512` |
| 4 | 2 | `schema` |
| 6 | 2 | `operation` |
| 8 | 2 | `payload_len` |
| 10 | 1 | `acceptance_eligible = 0` |
| 11 | 1 | `release_proof = 0` |
| 12 | 4 | zero `reserved0` |
| 16 | 432 | complete payload including zero unused tail |
| 448 | 32 | `envelope_digest` |
| 480 | 32 | zero `reserved1` |

`BIND` uses distinct, non-overlapping request and result ranges. The request is
copied exactly once before validation. `ExecutionLifecycleEndpointBindRequestV1`
is exactly 40 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 40` |
| 4 | 1 | `acceptance_eligible = 0` |
| 5 | 1 | `release_proof = 0` |
| 6 | 2 | zero `reserved0` |
| 8 | 32 | nonzero opaque `endpoint_role_digest` input |

`ExecutionLifecycleEndpointBindResultV1` is exactly 72 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 72` |
| 4 | 1 | `acceptance_eligible = 0` |
| 5 | 1 | `release_proof = 0` |
| 6 | 2 | zero `reserved0` |
| 8 | 4 | exact full-generation Kernel-derived `endpoint_pid` |
| 12 | 2 | `object_kind = PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` |
| 14 | 2 | zero `reserved1` |
| 16 | 8 | nonzero Kernel-minted `binding_generation` |
| 24 | 16 | exact S-only `CapToken` |
| 40 | 32 | exact `binding_digest` |

The Kernel derives `endpoint_pid` from the current execution; it is not a
caller-selected field. The token ResId has exact protected resource type
`0x08` and an opaque allocator payload unrelated to the PID. Its immutable
registry entry has exact kind 2, the token has exactly `Rights::S`, and it is
valid only with the matching live ResTable generation/incarnation and CapSlot.
The binding digest domain is
`kagiroi.execution_lifecycle.endpoint_binding.v1` and binds the exact server
PID, execution root/address-space incarnation/address revision, role digest,
opaque resource identity, immutable object kind, authority
generation/incarnation, binding generation, and all proof-boundary bytes.

The S-only token never leaves the bound server. Product creation instead uses
one copyable, non-authoritative `ExecutionLifecycleEndpointDescriptorV1`. This
record is exactly 88 bytes and contains no token, MAC, CapSlot identity, hidden
resource generation, or authority FD:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version = 1` |
| 2 | 2 | `size = 88` |
| 4 | 1 | `acceptance_eligible = 0` |
| 5 | 1 | `release_proof = 0` |
| 6 | 2 | zero `reserved0` |
| 8 | 4 | exact full-generation `endpoint_pid` |
| 12 | 2 | `object_kind = PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` |
| 14 | 2 | zero `reserved1` |
| 16 | 8 | exact nonzero `binding_generation` |
| 24 | 32 | exact nonzero `endpoint_role_digest` |
| 56 | 32 | exact Kernel-minted `binding_digest` |

After successful BIND, LinuxCompat derives this descriptor from the exact
72-byte result while retaining the S-only token privately. It sends the
descriptor exactly once through the typed, bounded
`LifecycleEndpointDescriptorHandoffV1` service-admission control message to an
Orchestrator-owned endpoint directory. The message envelope binds the complete
88 descriptor bytes, exact sender/recipient full PIDs, one nonwrapping handoff
generation, directory generation, and an exact ACK under the separate request
and ACK domains frozen below. It is not
RemoteOps, `linux_forward`, the process-
image broker, a shared static, or an acceptance artifact. Missing ACK leaves the
directory unbound and prevents product creation; it does not retry into a
fallback path.

The directory accepts only the descriptor for the exact server instance that
Orchestrator launched and the role digest selected by product policy. Its
private `lookup_execution_lifecycle_endpoint_descriptor(role_digest)` returns a
copy only while that server custody and handoff generation remain live.
Orchestrator copies the descriptor's PID, generation, and role digest into
`ExecutionLifecycleOfferSubmitV1`; the Kernel then revalidates them against the
current non-Copy binding slot and binding digest. Possessing or forging a
descriptor cannot bind, offer, dequeue, ACK, mint a token, or consume a permit.
Server exit/rebind retires the directory entry; a raced stale descriptor fails
`-ESTALE` at OFFER_SUBMIT. There is no generic Kernel query syscall and no S-token
delegation. Slice C remains disconnected and production-origin-zero. Slice D
cannot raise production origin count until the sole BIND callsite, descriptor
handoff/ACK, directory lookup, and OFFER_SUBMIT revalidation are source-guarded
in the same snapshot.

#### Canonical descriptor handoff request and ACK

The descriptor handoff is a libOS-private control-plane protocol, not a Kernel
endpoint, generic query ABI, or authority delegation. Its sole transport is
`LifecycleServiceAdmissionV1`, the four-region, two-EventTx profile frozen by
[`Producer-Isolated SPSC Transport V1`](producer-isolated-spsc-transport-v1.md).
It has one slot, four one-page regions at local UVA
`0x0000_0003_0700_0000`, a 256-byte maximum request, and a 192-byte maximum
ACK. Its grants use the exact BootInfo record
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1=0x0012`; the shared T0 through T3
projection/runtime slices must exist before this callsite is enabled. Each
target receives one exact 160-byte dual-digest BootInfo entry with four
kind-1 protected-region ranges and two EventTx ranges, every range
`count=1`. Underlying PHYS_PAGE extents remain solely in the Kernel retained
owner; neither LinuxCompat nor Orchestrator receives a page token. Each side's
four fixed regions are covered by one four-range Kernel-owned MappingLease.
The local parser recomputes only its local projection digest and verifies the
common endpoint digest through the exact target CapSlot/RES generation and a
typed Kernel endpoint-verification receipt; it never trusts ambient peer
entry/token bytes. Both BootInfo entries must occupy dedicated collision-free
exact leaf/page ranges sealed read-only before activation. Broadly downgrading
the current AArch64 2 MiB block is forbidden because adjacent mutable boot data
may share it. Public PinnedMappingLeaseV1 M0, BootInfo or verification receipt
alone, a writable BootInfo mapping, per-page target caps, or an unsealed parser
copy cannot satisfy this prerequisite.

The shared correlation wire is frozen in ABI minor `0x0011` at
`SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY=631`
(`MAX_SYSCALL_NR=631`). Its exact little-endian 264-byte request is
`version:u16@0=1`, `size:u16@2=264`, exact `local_pid:u32@4`, the complete
160-byte grant at `8`, and the six 16-byte tokens at `168` in grant-range
order. Its exact 120-byte correlation-only receipt is `version:u16@0=1`,
`size:u16@2=120`, zero `acceptance_eligible:u8@4`,
`release_proof:u8@5`, `reserved0:u16@6`, exact `local_pid:u32@8`, zero
`reserved1:u32@12`, nonzero/nonwrapping `endpoint_generation:u64@16`,
`normative_endpoint_digest:[u8;32]@24`,
`local_projection_digest:[u8;32]@56`, and nonzero
`verification_digest:[u8;32]@88`. The shared ABI validator is the sole wire
meaning origin and rejects PID/generation, role/flag/reserved/window/range,
type/rights/payload/MAC, structurally wrong token positions, duplicate token
identity, and digest/correlation drift. A same-rights reorder with an
attacker-recomputed local digest is rejected only when the Kernel compares the
six field-ordered tokens with its retained endpoint owner; the ABI-only
validator does not authenticate that semantic equality or select lifecycle
policy.

Both architectures explicitly return mutation-zero `ENOSYS` for 631 during
minor `0x0011`; `EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` remains off and the
handler, libOS wrapper, and production caller counts remain zero. The frozen
request/receipt is therefore neither an active lifecycle path nor acceptance
or release evidence.

The shortened `BOOTREC_PRODUCER_ISOLATED_SPSC_V1` spelling is forbidden and is
not an alias. Each region uses the shared exact 64-byte, align-8
`ProtectedEndpointContiguousExtentV1`: `version:u16@0=1`, `size:u16@2=64`,
`region_role:u16@4` (`1..=4` in request-data, request-control, response-data,
response-control order), `flags:u16@6=0`, `base_pfn:u32@8`,
`page_count:u32@12=1..=2048`, nonzero/nonwrapping
`extent_generation:u64@16`, `extent_digest:[u8;32]@24`, and zero
`reserved0:[u8;8]@56`. Its SHA-256 input starts with exact ASCII
`kagiroi.protected_endpoint.contiguous_extent.v1\0`, then the descriptor with
digest/reserved bytes zeroed, then `page_count` ordered 24-byte tuples
`raw_res_id:u32_le || exact_owner_full_pid:u32_le ||
res_generation:u16_le || key_id:u8 || tuple_reserved0:u8=0 || expiry:u32_le ||
incarnation:u64_le`. `base_pfn` itself need not be nonzero; its checked range
must not overflow, each raw ResID must be the consecutive PHYS_PAGE identity,
owner/generation/incarnation must be live nonzero, and key_id/expiry bind exact
opaque values without a blanket nonzero rule.

The common BootInfo digest starts with exact ASCII
`kagiroi.producer_isolated_spsc.endpoint.v1\0`, exact producer then consumer
160-byte entries with both digest fields zeroed, then
`tag:u16_le || reserved:u16_le=0 || len:u32_le || payload` frames in exact tag order:
four 64-byte extent descriptors (`0x0001..=0x0004`), producer and consumer
MappingLease 32-byte typed receipt digests (`0x0005..=0x0006`), request and
response EventTx identity/projection 32-byte typed receipt digests
(`0x0007..=0x0008`), and the exact 32-byte
producer-PID/consumer-PID/producer-UVA/consumer-UVA/endpoint-generation tuple
(`0x0009`). The local digest starts with exact ASCII
`kagiroi.producer_isolated_spsc.local_projection.v1\0`, the exact local
160-byte entry with only bytes `120..152` zeroed and common digest installed,
then the six exact 16-byte CapTokens in the record's range order. A referenced
wire not yet fixed is represented by its canonical 32-byte typed receipt
digest, never ambient bytes.

`LifecycleServiceAdmissionV1` is installed only as part of target
process-generation construction. BootInfo is immutable after runnable
publication: BIND, descriptor handoff, restart, and endpoint creation never
append or rewrite a live record. The boot-order transaction first reserves the
new LinuxCompat and OrchestratorOS full PIDs, address-space/root generations,
initial CapSlots, BootInfo storage, endpoint objects/extents/EventTx,
MappingLeases, and kind-2 BIND capacity while both generations are unpublished.
It then projects both endpoint sides, writes and seals both complete BootInfo
images, verifies the dual digests and exact target receipts, and commits
endpoint `Active` plus runnable/service-generation selection visibility-last.
Neither participant executes between seal/activation and selection.

If either required participant is already runnable without this exact record,
the constructor fails closed with
`protected_endpoint_live_bootinfo_mutation_forbidden`. OrchestratorOS/libOS
policy must create replacement affected service generation(s), retain the old
generation and its immutable BootInfo until the replacement endpoint is sealed
and active, atomically switch the service-generation route, and only then
retire the old generation. Failure discards the unpublished replacement and
leaves the old generation unchanged; it never patches the old BootInfo or
publishes a partial new peer.

The kind-2 `ExecutionLifecycleBinding` remains the sole BIND result and does
not live in BootInfo. BIND may execute only from the selected replacement
LinuxCompat generation after its prepublished
`LifecycleServiceAdmissionV1` substrate is runnable; the fixed BIND
slot/object reservation is staged before generation visibility, and BIND
cannot repair or bypass a missing BootInfo endpoint.

The two handoff records may use shared ABI byte types for canonical
serialization, but Kernel source must not import, parse, route, or retain
either record. The non-Copy request/ACK claims, directory owner, completion
receipt, replay ledger, and facades remain private to LinuxCompatOS and
OrchestratorOS. No public libOS wrapper, re-export, alias, alternate transport,
RemoteOps method, `linux_forward` operation, shared static, or process-image
message may expose or substitute this protocol. Missing transport substrate is
typed blocker `producer_isolated_spsc_transport_v1_unavailable`; it does not
enable a fallback.

Before BIND handoff, Orchestrator creates one nonzero, nonwrapping
`directory_generation` under the exact full-generation directory-owner PID and
passes that PID/generation selector to the server through its retained typed
service-launch custody. The selector is correlation data, not authority. It
cannot create, query, or mutate a directory entry without the matching live
Orchestrator directory owner and exact request claim. `handoff_generation` is
nonzero, nonwrapping, and advances by exactly one for the tuple
`(request_sender_pid, directory_owner_pid, directory_generation,
endpoint_role_digest)`.

`LifecycleEndpointDescriptorHandoffV1` is exactly 256 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version = EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1` |
| 2 | 2 | `size = 256` |
| 4 | 1 | `acceptance_eligible = 0` |
| 5 | 1 | `release_proof = 0` |
| 6 | 2 | zero `reserved0` |
| 8 | 4 | exact full-generation `request_sender_pid`; equals descriptor `endpoint_pid` |
| 12 | 4 | exact full-generation `directory_owner_pid` |
| 16 | 8 | exact nonzero `handoff_generation` |
| 24 | 8 | exact nonzero `directory_generation` |
| 32 | 88 | complete token-free `ExecutionLifecycleEndpointDescriptorV1` |
| 120 | 32 | `handoff_digest` |
| 152 | 104 | zero `reserved1` |

The request digest domain is
`kagiroi.execution_lifecycle.endpoint_descriptor_handoff.v1`. Its own bytes
120..152 are zero for hashing; the complete descriptor, including its retained
Kernel-minted binding digest, is otherwise hashed unchanged. A request is valid
only from the exact live BIND server execution and to the exact live directory
owner/generation selected by Orchestrator launch custody. The record contains
no S token, CapSlot, resource authority generation/incarnation, MAC, authority
FD, or hidden lookup capability.

`LifecycleEndpointDescriptorHandoffAckV1` is exactly 192 bytes and represents
success only. A rejection produces no ACK record:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version = EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1` |
| 2 | 2 | `size = 192` |
| 4 | 1 | `acceptance_eligible = 0` |
| 5 | 1 | `release_proof = 0` |
| 6 | 2 | zero `reserved0` |
| 8 | 4 | exact request `request_sender_pid` |
| 12 | 4 | exact ACK-author/directory `directory_owner_pid` |
| 16 | 8 | exact `handoff_generation` |
| 24 | 8 | exact `directory_generation` |
| 32 | 32 | exact request `handoff_digest` |
| 64 | 32 | exact descriptor `binding_digest` |
| 96 | 32 | `ack_digest` |
| 128 | 64 | zero `reserved1` |

The ACK digest domain is
`kagiroi.execution_lifecycle.endpoint_descriptor_handoff_ack.v1`. Its own bytes
96..128 are zero for hashing; the request and descriptor binding digests remain
present. The ACK is authored only while the Orchestrator directory owner holds
the exact `EntryPendingAckDelivery` owner for the same role, descriptor,
generations, and request digest. LinuxCompat accepts it only under the original
non-Copy request owner. A copied request, descriptor, ACK, PID/generation
selector, or digest cannot create an owner or advance either state machine.

The handoff state machines are exact:

```text
LinuxCompat descriptor custody:
  DescriptorLocal
    -> RequestSubmitted
    -> AckDelivering
    -> HandoffComplete
  any pre-complete owner loss -> Retired

Orchestrator directory custody:
  GenerationLiveUnbound
    -> RequestApplying
    -> EntryPendingAckDelivery
    -> EntryLive
  any pre-live owner loss -> GenerationLiveUnbound | Quarantined
  endpoint/directory retirement -> Retired
```

Request copyin/validation failure is mutation-zero. ACK copyout failure or
pre-effect claim Drop restores the exact ACK record and
`EntryPendingAckDelivery`; it does not reapply the request, allocate another
entry, or mint another generation. Successful ACK delivery consumes the exact
transport claim into a non-Copy completion receipt; only Orchestrator may
consume that receipt to publish `EntryLive`. Lookup cannot observe a pending
entry. There is no third wire ACK: exact completion of the ACK claim is the
typed final handoff event. If completion becomes ambiguous, the pending entry
is quarantined and product creation remains closed.

The directory retains a fixed replay entry and one authority-free terminal
tombstone per role and directory generation. They bind sender/owner full PIDs,
directory/handoff/binding generations, role digest, descriptor bytes,
handoff digest, and the ACK digest when minted (otherwise canonical zero). An
exact retained request or ACK replay is
`-EALREADY`; the same retained generation with different canonical bytes or
digest is `-EBADMSG`; a generation older than the retained live entry/tombstone
horizon is `-ESTALE`. Replay verdicts are mutation-zero and never recreate an
ACK claim or live entry. Sender, endpoint, or directory-owner exit and endpoint
rebind retire pending/live entries under the exact owner, preserve only the
authority-free tombstone until directory-generation retirement, and require a
fresh directory/handoff generation for a new server. No timeout, automatic
resubmit, scalar fallback, or descriptor-only adoption is allowed.

`ExecutionLifecycleOfferSubmitV1` is exactly 704 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 704` |
| 4 | 2 | `operation` |
| 6 | 2 | `policy_schema` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 6 | zero `reserved0` |
| 16 | 8 | nonzero `operation_sequence` |
| 24 | 16 | nonzero `correlation_nonce` |
| 40 | 4 | exact lifecycle `endpoint_pid` |
| 44 | 4 | zero `reserved1` |
| 48 | 8 | exact lifecycle `binding_generation` |
| 56 | 32 | exact lifecycle `endpoint_role_digest` |
| 88 | 104 | `ExecutionCreationBindingV1` |
| 192 | 512 | `ExecutionLifecyclePolicyEnvelopeV1` |

For InitialProcess, outer `operation=1`, `policy_schema=0x0101`, policy-envelope
`version=1`, `size=512`, `schema=0x0101`, `operation=1`, and `payload_len=128`
must all agree. Any disagreement is `-EINVAL`; no validator selects a schema
from payload length or attempts another parser.

After full validation the Kernel computes, stores, and later delivers the
canonical offer digest in domain `kagiroi.execution_lifecycle.offer.v1` over
all 704 bytes plus the exact current creator and endpoint binding identities.
There is no input field from which the caller can mint this digest.

`ExecutionLifecycleMechanismReceiptV1` is exactly 192 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 192` |
| 4 | 2 | `operation` |
| 6 | 2 | `observed_closed_phase` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 6 | zero `reserved0` |
| 16 | 4 | `slot_index` |
| 20 | 4 | exact `target_pid` |
| 24 | 4 | exact `endpoint_pid` |
| 28 | 4 | exact `creator_pid` |
| 32 | 8 | `slot_generation` |
| 40 | 8 | `binding_generation` |
| 48 | 8 | `endpoint_delivery_generation` |
| 56 | 8 | Kernel creation `transaction_generation` |
| 64 | 8 | exact `target_root` |
| 72 | 8 | exact `target_address_revision` |
| 80 | 32 | `offer_digest` |
| 112 | 32 | `endpoint_binding_digest` |
| 144 | 32 | `receipt_digest` |
| 176 | 8 | exact nonzero `target_address_space_incarnation` |
| 184 | 8 | zero `reserved1` |

`ExecutionLifecycleEndpointEventV1` is exactly 1024 bytes. Its 128-byte
header is followed by one exact 896-byte tagged body.

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 1024` |
| 4 | 2 | `event_kind` |
| 6 | 2 | `operation` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 6 | zero `reserved0` |
| 16 | 4 | `slot_index` |
| 20 | 4 | exact `target_pid` |
| 24 | 4 | exact `endpoint_pid` |
| 28 | 4 | exact `creator_pid` |
| 32 | 8 | `slot_generation` |
| 40 | 8 | `binding_generation` |
| 48 | 8 | `endpoint_delivery_generation` |
| 56 | 8 | `event_sequence` |
| 64 | 4 | exact `payload_len` |
| 68 | 4 | zero `reserved1` |
| 72 | 32 | `event_digest` |
| 104 | 24 | zero `reserved2` |
| 128 | 896 | tagged body |

The `Offer` body is the complete 704-byte offer at offsets 128..832 followed
by the 192-byte mechanism receipt at 832..1024, with `payload_len=896`. The
`Invalidation` body is one 256-byte invalidation at 128..384 followed by 640
zero bytes, with `payload_len=256`. No other V1 body length is valid.

`ExecutionLifecycleEndpointDecisionV1` is exactly 768 bytes. Its 256-byte
header is followed by one complete 512-byte mechanism-plan envelope.

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 768` |
| 4 | 2 | `decision_kind` |
| 6 | 2 | `operation` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 6 | zero `reserved0` |
| 16 | 4 | `slot_index` |
| 20 | 4 | exact `target_pid` |
| 24 | 4 | exact `endpoint_pid` |
| 28 | 4 | exact `creator_pid` |
| 32 | 8 | `slot_generation` |
| 40 | 8 | `binding_generation` |
| 48 | 8 | `endpoint_delivery_generation` |
| 56 | 8 | LinuxCompat `registry_generation` |
| 64 | 8 | lifecycle `topology_sequence` |
| 72 | 2 | typed `decision_reason` |
| 74 | 2 | typed `target_disposition` |
| 76 | 4 | zero `reserved1` |
| 80 | 32 | `offer_digest` |
| 112 | 32 | `endpoint_event_digest` |
| 144 | 32 | mechanism-plan or invalidation digest |
| 176 | 32 | `decision_digest` |
| 208 | 48 | zero `reserved2` |
| 256 | 512 | `ExecutionLifecycleMechanismPlanEnvelopeV1` |

Only a `Permit` decision may carry a nonzero valid mechanism-plan envelope.
`Reject` and `InvalidationAck` require bytes 256..768 to be all zero.
For `Permit`, header bytes 144..176 equal the exact mechanism-plan-envelope
digest. For `InvalidationAck`, those bytes equal the exact delivered
invalidation digest. For `Reject`, bytes 144..176 are all zero; no rejection
payload or alternate digest is accepted.
For an InitialProcess permit, decision `operation=1` and mechanism-envelope
`version=1`, `size=512`, `schema=0x0201`, `operation=1`, and
`payload_len=192` must all agree. The decision header's registry/topology
values must equal the fixed payload. LinuxCompat, not the Kernel, additionally
requires them to equal its private retained pending owner before the syscall.

`ExecutionLifecyclePermitSelectorV1` is exactly 128 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 128` |
| 4 | 2 | `operation` |
| 6 | 2 | `slot_index` |
| 8 | 4 | exact `creator_pid` |
| 12 | 4 | exact `target_pid` |
| 16 | 4 | exact `endpoint_pid` |
| 20 | 1 | `acceptance_eligible = 0` |
| 21 | 1 | `release_proof = 0` |
| 22 | 2 | zero `reserved0` |
| 24 | 8 | `slot_generation` |
| 32 | 8 | `binding_generation` |
| 40 | 8 | `endpoint_delivery_generation` |
| 48 | 8 | `permit_generation` |
| 56 | 8 | `creator_delivery_generation` |
| 64 | 32 | `offer_digest` |
| 96 | 32 | `permit_digest` |

`ExecutionInitialImageCommitRequestV2` is exactly 192 bytes: offsets 0..8
hold version, size, the two zero proof-boundary bytes, and two zero reserved
bytes; offsets 8..48 hold `EnvAbortCapabilityV1`; offsets 48..176 hold the
complete permit selector; offsets 176..192 are zero.

`ExecutionLifecycleAdmittedReceiptV1` is exactly 256 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 256` |
| 4 | 2 | `operation` |
| 6 | 2 | `last_complete_transition` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 2 | typed `target_disposition` |
| 12 | 2 | typed `reason` |
| 14 | 2 | zero `reserved0` |
| 16 | 128 | complete permit selector |
| 144 | 8 | exact `target_root` |
| 152 | 8 | exact `target_address_revision` |
| 160 | 8 | `admitted_mirror_generation` |
| 168 | 32 | `receipt_digest` |
| 200 | 8 | exact nonzero `target_address_space_incarnation` |
| 208 | 48 | zero `reserved1` |

`ExecutionLifecycleInvalidationV1` is exactly 256 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 256` |
| 4 | 2 | `event_kind` |
| 6 | 2 | `last_complete_transition` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 2 | typed `target_disposition` |
| 12 | 2 | typed `reason` |
| 14 | 2 | exact `audience_mask` |
| 16 | 4 | `slot_index` |
| 20 | 4 | exact `target_pid` |
| 24 | 4 | exact `creator_pid` |
| 28 | 4 | exact `endpoint_pid` |
| 32 | 8 | `slot_generation` |
| 40 | 8 | `binding_generation` |
| 48 | 8 | `endpoint_delivery_generation` |
| 56 | 8 | `creator_delivery_generation` |
| 64 | 8 | `invalidation_generation` |
| 72 | 8 | exact `target_root` |
| 80 | 8 | exact `target_address_revision` |
| 88 | 32 | offer digest or zero before an offer exists |
| 120 | 32 | permit digest or zero before a permit exists |
| 152 | 32 | `invalidation_digest` |
| 184 | 8 | retained exact nonzero `target_address_space_incarnation` |
| 192 | 64 | zero `reserved0` |

`ExecutionLifecycleCreatorEventV1` is exactly 512 bytes. Its header uses the
same offsets as the endpoint-event header through offset 128, except offset 48
is `creator_delivery_generation`; offsets 128..512 are a 384-byte tagged body.
A `Permit` body is one 128-byte selector plus 256 zero bytes. An
`AdmittedReceipt` or `Invalidation` body is one 256-byte record plus 128 zero
bytes. Their exact `payload_len` values are 128 and 256 respectively.

`ExecutionLifecycleCreatorAckV1` is exactly 256 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `version` |
| 2 | 2 | `size = 256` |
| 4 | 2 | `ack_kind` |
| 6 | 2 | `operation` |
| 8 | 1 | `acceptance_eligible = 0` |
| 9 | 1 | `release_proof = 0` |
| 10 | 6 | zero `reserved0` |
| 16 | 4 | `slot_index` |
| 20 | 4 | exact `target_pid` |
| 24 | 4 | exact `creator_pid` |
| 28 | 4 | exact `endpoint_pid` |
| 32 | 8 | `slot_generation` |
| 40 | 8 | `binding_generation` |
| 48 | 8 | `creator_delivery_generation` |
| 56 | 8 | `endpoint_delivery_generation` |
| 64 | 32 | exact ACKed creator-event digest |
| 96 | 32 | `ack_digest` |
| 128 | 128 | zero `reserved1` |

V1 creator ACK accepts only admitted-receipt and invalidation kinds. A copied
permit is consumed only by the composite commit and cannot be ACKed into
admission.

### Canonical digest framing and inputs

Every V1 digest uses SHA-256 over one allocation-free incremental byte stream.
The stream is exactly:

```text
DigestFrameHeaderV1 || domain_ascii_nul || canonical_record || DigestContextV1
```

`DigestFrameHeaderV1` is 16 bytes: bytes 0..4 are ASCII `ELD1`, offset 4 is
`framing_version: u16 = 1`, offset 6 is the exact `domain_len: u16`, offset 8
is `record_len: u32`, and offset 12 is `context_len: u32 = 192`. Integers are
little-endian. `domain_ascii_nul` has exactly `domain_len` bytes, where
`domain_len` includes one required terminating NUL. Bytes before that
terminator are the exact nonempty ASCII domain, contain no interior NUL, and
the final byte is exactly zero. A non-terminated domain, a length excluding
the terminator, an extra terminator, or an alternate domain spelling is
rejected. `canonical_record` is the complete fixed wire record; its own
digest field is replaced by 32 zero bytes, while every nested record digest is
retained. Records without a self-digest, including the offer-submit record,
are hashed unchanged after all structural validation. Reserved bytes and
unused payload/tagged-body tails must already be zero before hashing.
`Digest256` stores the 32 SHA-256 output bytes in algorithm output order; no
integer reinterpretation, word reversal, hex text, or truncation is allowed.

The numeric digest-only lane and record-kind assignments are:

```rust
#[repr(u16)]
pub enum ExecutionLifecycleDigestLaneV1 {
    Binding = 1,
    Creator = 2,
    Endpoint = 3,
    SharedInvalidation = 4,
    DirectoryHandoff = 5,
}

#[repr(u16)]
pub enum ExecutionLifecycleDigestRecordKindV1 {
    EndpointBinding = 1,
    PolicyEnvelope = 2,
    Offer = 3,
    MechanismReceipt = 4,
    EndpointEvent = 5,
    MechanismPlanEnvelope = 6,
    EndpointDecision = 7,
    PermitSelector = 8,
    AdmittedReceipt = 9,
    Invalidation = 10,
    CreatorEvent = 11,
    CreatorAck = 12,
    EndpointDescriptorHandoff = 13,
    EndpointDescriptorHandoffAck = 14,
}
```

`DigestContextV1` is an internal canonical serialization, not caller authority
and not a user-visible compatibility surface. It is exactly 192 bytes:

| Offset | Bytes | Field |
| ---: | ---: | --- |
| 0 | 2 | `abi_version = 1` |
| 2 | 2 | digest `lane` |
| 4 | 2 | digest `record_kind` |
| 6 | 2 | lifecycle `operation`; zero only for operation-independent BIND or descriptor handoff/ACK |
| 8 | 4 | `slot_index`; `0xffff_ffff` before a slot exists |
| 12 | 4 | exact `current_pid`; zero only for shared invalidation digest |
| 16 | 4 | exact `target_pid` |
| 20 | 4 | exact `creator_pid`; exact peer PID under the DirectoryHandoff profile |
| 24 | 4 | exact `endpoint_pid` |
| 28 | 4 | exact endpoint `resource_id` for Kernel-authored records; zero for producer-authored input |
| 32 | 8 | current execution `root`; exact for Kernel-authored records, zero for producer-authored input and shared invalidation |
| 40 | 8 | current execution `address_revision`; exact for Kernel-authored records, zero for producer-authored input and shared invalidation |
| 48 | 8 | current execution `address_space_incarnation`; exact for Kernel-authored records, zero for producer-authored input and shared invalidation |
| 56 | 8 | exact `slot_generation` |
| 64 | 8 | exact `binding_generation` |
| 72 | 8 | exact `endpoint_delivery_generation`; exact `handoff_generation` under the DirectoryHandoff profile |
| 80 | 8 | exact `creator_delivery_generation`; exact `directory_generation` under the DirectoryHandoff profile |
| 88 | 8 | exact `permit_generation` |
| 96 | 8 | exact creation `transaction_generation` |
| 104 | 8 | exact resource authority generation for Kernel-authored records; zero for producer-authored input |
| 112 | 8 | exact ResTable incarnation for Kernel-authored records; zero for producer-authored input |
| 120 | 32 | `outer_digest` selected below |
| 152 | 32 | `secondary_outer_digest` selected below |
| 184 | 8 | zero `reserved0` |

For Binding, Creator, Endpoint, and SharedInvalidation profiles, the Kernel fills
context from the retained non-Copy slot, mapping owner, ResTable/CapSlot owners,
and exact caller or intended-recipient execution identity. It never trusts
duplicate context values from the copied record. For producer-authored
policy-envelope, mechanism-plan, endpoint-decision, and creator-ACK inputs,
`current_pid` is the exact syscall caller while execution
root/revision/incarnation and hidden resource authority fields are canonically
zero. The syscall separately authenticates that caller against the retained
creator/endpoint binding. This makes input digest construction possible without
exporting hidden Kernel authority. LinuxCompat and Orchestrator construct these
lifecycle digests only while holding their matching endpoint/creator custody;
the Kernel recomputes the same record-specific zero/exact profile. The
DirectoryHandoff profiles are instead constructed and recomputed only by the
dedicated libOS service-admission transport frozen in the descriptor-handoff
section.

Fields that do not yet exist for the selected record are zero, except
`slot_index=0xffff_ffff`. The policy-envelope profile has no slot/delivery/
permit generation, but carries the exact target/creator/endpoint PIDs,
binding generation, and creation transaction generation. The plan and decision
profiles carry the exact slot, binding, endpoint-delivery, and transaction
generations visible in the delivered endpoint event; permit and creator
delivery generations remain zero until the Kernel mints them. The creator-ACK
profile carries every exact generation from its delivered creator event. No
caller chooses between profiles.

The DirectoryHandoff request profile has `operation=0`,
`slot_index=0xffff_ffff`, `current_pid=request_sender_pid`, `target_pid=0`,
`creator_pid=directory_owner_pid`, and `endpoint_pid` equal to the descriptor
endpoint. The ACK profile has `current_pid=directory_owner_pid`, `target_pid=0`,
`creator_pid=request_sender_pid`, and the same endpoint PID. Both profiles put
the descriptor binding generation at context offset 64, handoff generation at
72, and directory generation at 80; every slot, permit, transaction, resource,
root, revision, and incarnation field is zero. The dedicated bounded transport
authenticates the exact current full-generation PID before hashing. Kernel code
must not construct either profile.

| Record | Exact domain | Lane/current identity | `outer_digest` | `secondary_outer_digest` |
| --- | --- | --- | --- | --- |
| endpoint binding | `kagiroi.execution_lifecycle.endpoint_binding.v1` | Binding / endpoint server | endpoint role digest | zero |
| endpoint descriptor handoff | `kagiroi.execution_lifecycle.endpoint_descriptor_handoff.v1` | DirectoryHandoff / request sender input profile | descriptor binding digest | endpoint role digest |
| endpoint descriptor handoff ACK | `kagiroi.execution_lifecycle.endpoint_descriptor_handoff_ack.v1` | DirectoryHandoff / directory owner input profile | handoff digest | descriptor binding digest |
| policy envelope | `kagiroi.execution_lifecycle.policy_envelope.v1` | Creator / creator input profile | creation registration digest | endpoint role digest |
| offer | `kagiroi.execution_lifecycle.offer.v1` | Creator / creator | policy envelope digest | endpoint binding digest |
| mechanism receipt | `kagiroi.execution_lifecycle.mechanism_receipt.v1` | Endpoint / endpoint | offer digest | endpoint binding digest |
| endpoint event | `kagiroi.execution_lifecycle.endpoint_event.v1` | Endpoint / endpoint | receipt digest for Offer, invalidation digest for Invalidation | offer digest when present, otherwise binding digest |
| mechanism-plan envelope | `kagiroi.execution_lifecycle.mechanism_plan_envelope.v1` | Endpoint / endpoint input profile | offer digest | mechanism receipt digest |
| endpoint decision | `kagiroi.execution_lifecycle.endpoint_decision.v1` | Endpoint / endpoint input profile | endpoint-event digest | plan digest for Permit, invalidation digest for InvalidationAck, zero for Reject |
| permit selector | `kagiroi.execution_lifecycle.permit.v1` | Creator / creator | endpoint-decision digest | mechanism-plan digest |
| admitted receipt | `kagiroi.execution_lifecycle.admitted_receipt.v1` | Creator / creator | permit digest | offer digest |
| invalidation | `kagiroi.execution_lifecycle.invalidation.v1` | SharedInvalidation / no current identity | endpoint binding digest | newest authoritative permit digest, else offer digest, else zero |
| creator event | `kagiroi.execution_lifecycle.creator_event.v1` | Creator / creator | exact payload permit/receipt/invalidation digest | endpoint binding digest |
| creator ACK | `kagiroi.execution_lifecycle.creator_ack.v1` | Creator / creator input profile | creator-event digest | exact ACKed receipt/invalidation digest |

For a shared invalidation digest, target/creator/endpoint identities and every
available slot/binding/delivery generation remain populated; only the three
`current_*` execution fields are zero. Recipient-specific endpoint and creator
event digests then bind that shared record to the exact live recipient. This
avoids two invalidation truths while preventing a copied event from crossing
lanes. Digest construction is acyclic in dependency order: binding precedes
descriptor handoff, descriptor handoff precedes its ACK, binding and policy
precede offer, offer precedes receipt/event/plan/decision, decision precedes
permit, and permit precedes admission. The handoff records are not nested back
into the descriptor or binding digest. No context-free validator, generic
shared-record validator, digest truncation, alternate framing, legacy domain,
or fallback hash is accepted.

### `ExecutionLifecycleOfferV1`

- operation: `InitialProcess` in Slice A/B; numeric `ThreadClone` is reserved
  but rejects mutation-zero with `-EOPNOTSUPP` until the A4.2 atomic cutover;
- exact target PID/root/address-space incarnation/address revision;
- exact initiator or parent full-generation identity;
- endpoint PID/binding generation;
- operation sequence and correlation nonce;
- complete opaque policy envelope and its digest;
- lifecycle role digest.

### `ExecutionLifecycleMechanismReceiptV1`

- exact offer identity;
- exact target root, address-space incarnation, and address revision;
- Kernel creation transaction generation;
- observed closed phase (`PREPARED_CLOSED` for initial image, the A4.2
  parent-custody phase for clone/thread);
- endpoint binding digest;
- receipt digest.

This record is diagnostic data when copied. Authority remains the matching
non-Copy Kernel mailbox claim and bound server endpoint.

### `ExecutionLifecycleMechanismPlanV1` and `ExecutionLifecycleRunPermitV1`

The endpoint ACK carries the complete policy-free mechanism-plan envelope,
the exact offer digest, endpoint/delivery generation, and LinuxCompat registry
generation. The Kernel validates only the fixed mechanism operations it owns;
Linux policy remains opaque.

- exact mechanism receipt digest;
- LinuxCompat lifecycle registration generation;
- lifecycle topology sequence;
- endpoint binding generation;
- one-shot permit generation;
- permit digest.

The copied permit cannot admit execution. Only the matching fixed Kernel slot
and exact endpoint-produced ACK can be consumed.

### `ExecutionLifecycleAdmittedReceiptV1` and `ExecutionLifecycleInvalidationV1`

An irreversible commit never copies its admitted receipt directly to user
memory. It publishes a fixed creator-side receipt, which is claimed by a later
dequeue and ACK. This removes commit-success/copyout-failure ambiguity.

- exact offer and permit identity, when present;
- last complete transition;
- typed reason;
- target disposition (`AdmittedPresent` for a successful admitted receipt;
  `ClosedPresent`, `TargetAbsent`, or `OutcomeUnknown` for invalidation);
- invalidation generation and digest.

No text reason or locally inferred timeout may change its verdict.

### Syscall wire freeze

Every input is copied once into a fixed local record and fully validated before
mutation. Unused argument registers are zero. No V1/V2 heuristic, variable
length, pointer chasing, or compatibility parser is accepted.

| Syscall | Ordered ABI arguments | Fixed record | Rule |
| --- | --- | ---: | --- |
| 608 `exo_commit_env` after Slice D | `arg0=in`, `arg1=192`, `arg2..arg5=0` | `ExecutionInitialImageCommitRequestV2` | Dynamic `EndpointBound` only; no success receipt copyout |
| 625 `exo_execution_lifecycle_bind` | `arg0=request`, `arg1=40`, `arg2=result`, `arg3=72`, `arg4=arg5=0` | `ExecutionLifecycleEndpointBindRequestV1` + `ExecutionLifecycleEndpointBindResultV1` | Request/result ranges are non-overlapping; prepare result copyout before reversible mint staging; copy 72 bytes, then perform the bounded infallible publication suffix |
| 626 `exo_execution_lifecycle_offer_submit` | `arg0=in`, `arg1=704`, `arg2..arg5=0` | `ExecutionLifecycleOfferSubmitV1` | Validate fully before 64-slot reserve; full is mutation-zero `-ENOSPC` |
| 627 `exo_execution_lifecycle_endpoint_dequeue` | `arg0=out`, `arg1=1024`, `arg2..arg5=0` | `ExecutionLifecycleEndpointEventV1` | Empty is `-EAGAIN`; copy fault restores the exact claim |
| 628 `exo_execution_lifecycle_endpoint_ack` | `arg0=in`, `arg1=768`, `arg2..arg5=0` | `ExecutionLifecycleEndpointDecisionV1` | Permit/reject/invalidation ACK; permit carries one complete mechanism plan |
| 629 `exo_execution_lifecycle_creator_dequeue` | `arg0=out`, `arg1=512`, `arg2..arg5=0` | `ExecutionLifecycleCreatorEventV1` | Deliver permit/admitted receipt/invalidation as non-authoritative data |
| 630 `exo_execution_lifecycle_creator_ack` | `arg0=in`, `arg1=256`, `arg2..arg5=0` | `ExecutionLifecycleCreatorAckV1` | ACK receipt/invalidation only; syscall 608 alone consumes a permit |
| 632 `exo_commit_local_initial_image` | `arg0=in`, `arg1=64`, `arg2..arg5=0` | `ExecutionLocalInitialImageCommitRequestV1` | Tagged `BootstrapService` or dynamic `LocalDirect` only; no success copyout and no EndpointBound fallback |

At historical D0, minor `0x0011` had lifecycle syscalls 625..630 and
correlation syscall 631 reserved as explicit `-ENOSYS` on both architectures,
while syscall 632 was absent. D1 commit `ebf8c8bc7` adds only the syscall-632
name/number/record and explicit `-ENOSYS` dispatches on both architectures
while keeping every handler/wrapper/import/export and caller at zero. D4
handles protected-endpoint syscalls 625..631 on both
architectures, handles syscall 632 only on AArch64, and keeps the x86_64
syscall-632 entry exact `-ENOSYS` because the initial-image feature is not
advertised there.

The 192-byte commit request contains an 8-byte header, the exact 40-byte
`EnvAbortCapabilityV1`, a 128-byte `ExecutionLifecyclePermitSelectorV1`, and 16
zero bytes. The selector binds creator, target, endpoint, slot index, slot,
binding, endpoint-delivery, permit, and creator-delivery generations plus the
offer and permit digests. The 704-byte offer-submit record contains an 88-byte
outer identity/header, the 104-byte `ExecutionCreationBindingV1`, and one
complete 512-byte policy envelope. ABI tests must assert every stated size and
offset.

The commit request header/layout is exact: offset 0 `version: u16 = 2`, offset
2 `size: u16 = 192`, offset 4 `acceptance_eligible: u8 = 0`, offset 5
`release_proof: u8 = 0`, offset 6 `reserved0: u16 = 0`, offsets 8..48 the exact
abort capability, offsets 48..176 the selector, and offsets 176..192 zero.
Version 1 remains the old scalar ABI only until the Slice D atomic cutover.
The cutover deletes that contract and all wrappers/callers; afterward syscall
608 accepts only the V2 record and no dual parser or length heuristic remains.

### BIND publication custody

`BIND` is a copy-in/prepare-output/stage/copy-out/publish transaction. The
Kernel:

1. rejects overlapping request/result ranges and any nonzero unused register;
2. copies the complete 40-byte request exactly once into a fixed local
   snapshot, then validates every byte;
3. acquires the existing prepared user-output custody for the exact 72-byte
   result range before reserving any endpoint, ResTable, or CapSlot state;
4. stages the endpoint slot, opaque type-`0x08` kind-2 registry object, S-only
   token, hidden CapSlot, resource operation pin, result bytes, and retained
   replay result under reversible owners;
5. copies the complete 72-byte result through that prepared output claim; and
6. only after successful copyout performs the bounded, allocation-free,
   infallible endpoint/CapSlot/ResTable publication suffix.

Any request-copy, validation, output-preparation, allocation, mapping,
translation, object-kind, rights, or result-copy fault precedes publication
and rolls back the complete staged prefix. Bytes copied to userspace are
non-authoritative without the matching live hidden CapSlot, ResTable
generation/incarnation, immutable kind-2 registry entry, binding slot, and
digest. The caller cannot race request bytes after the one copy, substitute a
kind-1 mapped region, or forge authority by modifying result bytes.

This split contract deliberately removes the speculative private
`ExecutionLifecycleBindOutputMappingOwnerV1` /
`ExecutionLifecycleBindOutputMappingPostEffectOwnerV1` exact-writer design.
The implementation must delete that disconnected scaffold when BIND is
connected, unless a red test demonstrates that the existing prepared
user-output transaction cannot satisfy the split wire. In that event BIND
stays mutation-zero `-ENOSYS` and reports typed blocker
`execution_lifecycle_bind_prepared_output_unavailable`; no custom exclusive
writer, prefault-only path, recursive reader, raw pointer copy, shared fixed
UVA, or compatibility bind path is allowed without a separately frozen
contract.

An exact repeated BIND by the same full PID and role re-copies the retained
canonical 72-byte result and returns success without minting a new token or
advancing the binding generation. The copied token is the same projection, not
new authority. A retained request with altered canonical bytes is `-EBADMSG`;
a role change, different live server identity, or conflicting live generation
is `-EBUSY`. This deterministic replay closes result-copy loss without a
second mint path.

## 5. State machines

### Kernel per-target slot

```text
Empty
  -> OfferReserved
  -> OfferAvailable
  -> OfferDelivering
  -> OfferDelivered
  -> PolicyDecisionApplying
  -> PermitAvailable
  -> PermitDelivering
  -> PermitDelivered
  -> CommitConsuming
  -> AdmittedReceiptAvailable
  -> AdmissionDelivering
  -> AdmittedReceiptDelivered
  -> CreatorAcking
  -> Empty

Any pre-admission state
  -> Invalidating
  -> Invalidated | QuarantinedClosed
```

- `OfferDelivering` Drop restores the exact `OfferAvailable` state unless the
  endpoint was invalidated; it never fabricates success.
- A successful offer copyout moves to `OfferDelivered`; later ACKs must match
  the Kernel slot, endpoint/creator full PID, binding/delivery generation, and
  digest. Copied bytes never authorize a transition.
- `PolicyDecisionApplying` is not consumable by Orchestrator. LinuxCompat first
  commits `LiveOwnedPendingAck`, then publishes the exact plan ACK that changes
  the Kernel state to `PermitAvailable`.
- `PermitDelivering` copy fault restores `PermitAvailable`; success moves to
  `PermitDelivered`, which only the composite commit may consume.
- `CommitConsuming` holds the exact initial-image/clone mechanism owner, closed
  admission suffix, and non-Copy `ProductionExecutionRunAdmissionSealV1`.
  The seal pins `COMMITTING`; runnable admission is a bounded, infallible final
  publish after exact permit revalidation. The current fallible final
  `transition_creation_phase()` is not reused as that suffix.
- The admitted receipt is delivered later through the creator queue;
  `AdmissionDelivering` copy fault restores `AdmittedReceiptAvailable` and
  never repeats Kernel creation.
- Successful commit installs the admitted binding in a fixed per-PID mirror in
  the same `ExecutionLifecycleCoreV1`; the mirror retains full PID, root,
  address-space incarnation, address revision, endpoint/binding generation,
  offer/permit digests, and admitted-mirror generation. Creator ACK advances
  `AdmittedReceiptDelivered -> CreatorAcking -> Empty`, releasing the 64-slot
  mailbox while the per-PID mirror remains until exact retirement or endpoint
  loss. Therefore mailbox capacity does not cap concurrent live processes.

### Canonical capacity, ordering, rollback, and invalidation semantics

The fixed implementation budgets are normative:

```rust
pub const EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1: usize = 64;
pub const EXECUTION_LIFECYCLE_PER_PID_MIRROR_CAPACITY_V1: usize = 4096;
pub const EXECUTION_LIFECYCLE_DIRECTORY_CAPACITY_V1: usize = 1;
pub const EXECUTION_LIFECYCLE_CORE_MAX_BYTES_V1: usize = 4 * 1024 * 1024;
pub const EXECUTION_LIFECYCLE_SYSCALL_SCRATCH_MAX_BYTES_V1: usize = 2 * 1024;
```

Compile-time size assertions enforce both byte ceilings. The one-entry
directory budget is the `LifecycleServiceAdmissionV1` budget frozen by the
shared producer-isolated transport contract; it is not an invitation to add an
ambient second role. No syscall copies a mailbox, page inventory, or complete
core onto the EL1 stack.

The service-admission endpoint additionally consumes the shared protected
transport budgets: one of 64 endpoint owners, four of 256 kind-1 region
objects, four of the 4352 retained pages, four contiguous extents, six
CapSlots per target, and one four-range Kernel-owned MappingLease per target.
The sole live BIND consumes the one kind-2 `ExecutionLifecycleBinding` object,
making the shared protected-object total exactly 257. No address space may hold more than
16 such endpoints: six CapSlots each consume 96 of the existing 128 and leave
32 mandatory non-endpoint slots, while 16 leases remain below the MappingLease
limit of 32. A 17th endpoint or fewer than six free CapSlots is mutation-zero
`ENOSPC`; V1 does not enlarge CapTable. The shared endpoint core remains at or
below 512 KiB and syscall scratch at or below 2 KiB. Exhaustion does not select
a public MappingLease, per-page-cap, mutable-BootInfo, or legacy transport
fallback.

The mailbox contains exactly 64 slots indexed `0..63`. A valid submit reserves
the lowest-index `Empty` slot whose next nonwrapping generation is available.
`slot_generation`, binding, endpoint/creator delivery, event, permit,
invalidation, admitted-mirror, operation, registry, and topology sequences all
start at one, advance monotonically, and never wrap or reuse zero. Creator ACK
returns a slot to `Empty` but does not clear the admitted per-PID mirror. If all
64 slots are nonempty, submit returns `-ENOSPC` with mutation zero. If an empty
slot exists but every eligible slot or required sequence is exhausted, submit
returns `-EOVERFLOW`; an exhausted generation is never reset or aliased.

The core retains a fixed per-creator replay ledger keyed by exact creator full
PID, endpoint binding generation, and operation until creator or binding
retirement. Each entry contains the high accepted `operation_sequence`, its
correlation nonce, canonical offer digest, and exact slot generation. A new
`operation_sequence` must equal the checked nonwrapping `watermark + 1`; a gap
or an older sequence outside the retained duplicate horizon is `-ESTALE`. The
watermark and digest entry advance atomically only with successful
`OfferAvailable` publication.

Each of the 64 mailbox slots also retains one authority-free terminal tombstone
after returning to `Empty`. The tombstone binds the preceding slot generation,
creator/binding/operation identities, operation sequence, canonical offer
digest, and the exact accepted endpoint-event, decision, permit, creator-event,
creator-ACK, admitted-receipt, and invalidation digests/generations that existed.
It carries no token, owner, permit, ACK authority, or accepted state. The
tombstone survives the next reservation in a separate fixed field and is
replaced only when that later slot generation itself terminalizes. Creator or
binding retirement clears the matching replay entries and tombstones after all
authoritative slots are terminal.

Endpoint `event_sequence` likewise equals the checked next value per binding
generation; creator `event_sequence` equals the checked next value per exact
creator PID and binding generation. Delivery and permit generations are
allocated once for the exact event and survive a reversible copyout rollback;
retrying a claim does not mint a new identity. These fixed ledgers and
tombstones, not elapsed time or copied records, determine duplicate and reorder
verdicts.

Syscall failures use this exact mutation-zero mapping before an irreversible
frontier:

| Condition | Result | State rule |
| --- | --- | --- |
| wrong version/size/enum/lane, `payload_len > 432`, nonzero reserved/proof byte or payload tail | `-EINVAL` | no owner, slot, resource, CapSlot, or watermark change |
| digest or digest-framing mismatch | `-EBADMSG` | preserve the valid retained owner and event |
| stale PID/root/address/binding/slot/delivery/permit generation | `-ESTALE` | preserve the current generation |
| impossible state transition or cross-lane operation | `-EPROTO` | preserve the current state |
| exact duplicate/replay already accepted or consumed | `-EALREADY` | do not return or recreate the prior authority |
| BIND/rebind conflicts with a live generation or nonterminal old slot | `-EBUSY` | preserve the current binding and resource authority |
| dequeue with no available event | `-EAGAIN` | no sequence change |
| all 64 slots occupied | `-ENOSPC` | no reservation or replay-watermark change |
| required nonwrapping sequence exhausted | `-EOVERFLOW` | exhausted identity remains unavailable |
| allocated operation/schema not active in this slice | `-EOPNOTSUPP` | no compatibility parser or partial slot |
| copyin/copyout fault | `-EFAULT` | exact rollback rules below |
| prepared exact 72-byte BIND output transaction unavailable | `-ENOSYS` | endpoint/resource namespace remains unbound |

An exact duplicate offer is the same creator/binding/operation sequence,
correlation nonce, creation binding, and canonical offer bytes while its live
slot, replay-ledger entry, or terminal tombstone is retained; it returns
`-EALREADY`. Reuse of a retained sequence with different canonical bytes or
digest returns `-EBADMSG`. A sequence older than the retained slot/tombstone
horizon returns `-ESTALE`; the implementation never guesses `-EALREADY` from a
watermark alone. None of these verdicts invalidates a legitimate slot.

A duplicate dequeue ACK, policy ACK, permit claim, commit, admitted-receipt ACK,
or invalidation ACK returns `-EALREADY` only when the exact live slot or exact
terminal tombstone proves the previously accepted digest and generation. A
mismatch against that retained identity is `-EBADMSG`; a superseded slot
generation outside the tombstone horizon is `-ESTALE`. Replay classification
never consumes a current owner, recreates prior authority, or advances a
sequence. Wrong digest, lane, or generation supplied by an untrusted caller
never destroys another valid lifecycle; only drift or owner loss detected in
retained Kernel/libOS custody creates an invalidation.

A repeated BIND for the same full server PID and role after publication
re-copies the retained canonical 72-byte result and returns success without
reminting its token or advancing the binding generation. The same retained
identity with altered request bytes returns `-EBADMSG`. A role change,
different server identity, or rebind while an old pre-admission slot remains
returns `-EBUSY`. Rebind is a fresh generation only after the old generation's
terminal rules have completed; no call can adopt its slots or authority.

All syscall input is copied exactly once into its complete fixed local record
before validation or mutation. `OFFER_SUBMIT`, endpoint/creator ACK, the V2
commit request, and the BIND request have no post-copyin user-memory
dependency. For BIND, every output preparation, allocation, prefix reservation,
translation, rights check, and other fallible operation occurs before its
publication suffix. A request/output overlap or pre-effect request-copy,
output-plan, or result-copy failure restores the exact endpoint slot, CapSlot,
ResTable claim, output claim, and generation prefix. After complete 72-byte
copyout, the publication suffix is bounded and infallible; copied bytes without
the live published authorities remain non-authoritative.

Endpoint and creator dequeue transition one exact claim to `Delivering` before
copyout. `-EFAULT` or pre-effect owner Drop restores that same event, sequence,
delivery generation, digest, and `Available` state; it neither re-runs policy
nor duplicates a Kernel transition. Successful copyout alone moves it to
`Delivered`. ACK copyin failure is mutation-zero. Syscall 608 has no success
copyout: after permit consumption it publishes the admitted receipt only into
the fixed creator queue.

Every pre-admission terminal failure creates at most one
`ExecutionLifecycleInvalidationV1` for the exact slot generation. The Kernel
mints its nonwrapping `invalidation_generation`, freezes the exact
`last_complete_transition`, typed nonzero reason, disposition, available
offer/permit digests, and audience mask. `ClosedPresent` means the target is
still provably non-runnable, `TargetAbsent` means exact teardown completed,
and `OutcomeUnknown` means sticky quarantine. A policy `Reject` produces no
permit and enters this same invalidation path. No text, timeout, retry count,
or local inference may select reason or disposition.

Audience bit 0 is set only for a live exact endpoint generation that must
observe the terminal result; bit 1 is set only for the live exact creator. An
audience that exits is removed only by its exact retirement owner, never by a
timeout. If neither audience remains, the Kernel finalizes the closed/absent/
quarantined target and terminalizes the slot without fabricating an ACK. Each
remaining audience receives the same shared invalidation record inside its
own recipient-bound event and clears only its own bit with an exact ACK. The
slot becomes reusable only after all required bits clear and target terminal
custody is complete.

Invalidation and delivery races linearize under the lifecycle slot owner. An
invalidation cannot overwrite a live `Delivering` claim: it records a pending
terminal transition, makes the copied old event incapable of ACK advancement,
and publishes the invalidation when that claim succeeds, rolls back, or drops.
If delivery linearizes first, the later ACK of the superseded event returns
`-ESTALE`; it cannot revive the old state. Owner loss after an output/effect
frontier first records sticky quarantine and the invalidation owner, then
releases subordinate resources or fail-stops. Endpoint loss after admission is
different: it marks the admitted per-PID mirror `EndpointLostPostAdmission`,
prevents new introductions for that generation, and does not kill the running
target as Kernel policy.

### LinuxCompat per-target slot

```text
Vacant
  -> Installing
  -> LiveOwnedPendingAck
  -> LiveOwned

Installing | LiveOwnedPendingAck | LiveOwned
  -> Quarantined
  -> Retiring
  -> Vacant
```

`LinuxInitialLiveOwnedPendingAckV1` and
`LinuxThreadLiveOwnedPendingAckV1` are private and non-Copy. ACK success
consumes them into `LiveOwned`; Drop or ACK failure quarantines the exact
group/thread. `LiveOwned` means LinuxCompat has accepted lifecycle custody while the target
is still closed. It does not claim that Kernel runnable admission has already
occurred. The exact Kernel mechanism receipt and permit generation are stored
in the record. A later structured admission observation may update diagnostics
but is not required to establish lifecycle ownership.

### Orchestrator owner chain

```text
TargetCreating
  -> TargetPrepared + LifecycleOfferOwner
  -> TargetPrepared + copied PermitSelector
  -> Kernel atomic consume:
       DormantOwner + ProcSuffix + PermitDelivered
  -> AdmittedReceiptAvailable
  -> AdmittedReceiptDelivered + creator ACK
  -> SchedulerStagePublished + response
```

`SpawnHandlerOutcomeV1` is either `Immediate(SpawnResponsePacket)` or
`Deferred(PendingEndpointBoundInitialImageV1)`. The deferred non-Copy owner
retains target cleanup, prepared owner, stage identity, QoS reservation,
request trace/sequence, pending success authority, and offer selector. QoS is
reserved while closed; success authority is not published until the admitted
receipt arrives. Drop publishes exact invalidation or leaves the target
quarantined closed; it never wakes the target.

## 6. Initial-process protocol

1. Orchestrator selects `EndpointBound` only for a dynamic target whose product
   policy is `RuntimeId::LINUX`, then creates and loads it under the existing
   exact initial-image owner. Creation admission remains closed.
2. Orchestrator marks the target prepared, reserves QoS and pending success
   custody, and constructs the complete opaque policy envelope plus exact
   PID/root/address-space incarnation/address revision.
3. Kernel reserves a fixed lifecycle slot, validates the exact closed target
   and bound opaque-role endpoint, publishes the full offer, and signals the
   lifecycle endpoint wait source.
4. `linux_compat_server` claims the offer. LinuxCompat calls
   `prepare_initial_process_registration`, converts the claim into Submitted
   custody, and produces the complete policy-free mechanism-plan envelope.
5. LinuxCompat commits `LiveOwnedPendingAck` and publishes its exact plan ACK.
   ACK success consumes the pending owner into `LiveOwned`; ACK failure or Drop
   quarantines the exact registry owner and leaves the target closed.
6. Orchestrator claims the resulting permit selector. Copyout failure restores
   the exact Kernel claim without replaying steps 3-5.
7. After the atomic Slice D cutover, syscall 608 consumes `PermitDelivered`,
   the committed-dormant owner, `InitialImageProcCommitSuffixV1`, and a prepared
   `ProductionExecutionRunAdmissionSealV1` atomically. Only this composite may
   perform the bounded infallible runnable-admission publish.
8. Kernel publishes `AdmittedReceiptAvailable`. Orchestrator later dequeues and
   ACKs that receipt, then publishes the scheduler stage, success authority,
   and deferred response. Commit does not return the receipt by copyout.

Dynamic and bootstrap commit owners are separate types. A
`DynamicInitialImageCommittedOwnerV1` in `EndpointBound` mode can enter the
internal handoff only with the matching non-Copy lifecycle permit claim. A
`BootstrapInitialImageCommittedOwnerV1` accepts only
`BootServiceAdmissionOwnerV1`, never references LinuxCompat, and breaks the
boot dependency cycle. The current local `handoff_before_run_admission()` and
scalar `mark_lifecycle_handoff_complete(pid)` are deleted at Slice D cutover; a
retained bootstrap helper is named
`handoff_boot_service_before_run_admission` and cannot accept scalars alone.
The dynamic path instead consumes the pre-handoff suffix into typed
`InitialImageRunAdmissionReadyV1`; no PID/root scalar can create that owner.

A dynamic `LocalDirect` target is a third, disjoint owner chain. Orchestrator
binds `LocalDirect` in the create request, Kernel carries that exact class
through result, binding, intent, and registration digest, and syscall 632
selects `DynamicLocalDirect` with the exact creation transaction generation.
The Kernel then consumes only
`DynamicLocalInitialImageCommittedOwnerV1` and
`LocalDirectRunAdmissionOwnerV1` into
`DynamicLocalInitialImageRunAdmissionReadyV1`. It cannot offer a lifecycle
slot, consume an EndpointBound permit, or enter the bootstrap owner chain.
Conversely, an EndpointBound target cannot use syscall 632, and a bootstrap
service cannot use either dynamic chain.

## 7. Clone/thread protocol (A4.2)

Initial-process and clone/thread registration share the same endpoint and
permit state machine. The differences are limited to ABI payload shape and
LinuxCompat policy preparation.

- LinuxCompat interprets Linux clone flags and builds a policy-free
  `ExecutionCloneMechanismPlanV1`.
- Parent thread and thread-group operation guards remain held from child slot
  reservation through lifecycle `LiveOwned`, set-tid publication, and Kernel
  runnable admission.
- Kernel receives only address-space sharing/copy mechanism, trap-context
  source identity, explicit resource-operation plan, and exact destination
  addresses. It does not receive raw Linux clone flags.
- Parent/child TID writes are prepared under exact mapping/frame pins as
  `PreparedUserWriteV1` and become infallible stores inside the final permit
  transition. They are not written early and later restored. Child clear-tid
  policy remains LinuxCompat-owned.
- Any failure before permit consumption restores or invalidates every
  reversible effect. Any outcome ambiguity quarantines the child and its
  lifecycle group; it never returns a runnable child PID.
- clone/clone3 origins capture exact parent trap generation and park the parent;
  generic `linux_forward` is forbidden because its timeout/fallback contract is
  incompatible. LinuxCompat alone interprets raw flags and returns
  `ExecutionCloneMechanismPlanV1` with address-space mode, exact identities,
  context/TLS/stack, bounded resource operations, parent disposition, TID
  writes, and destination identity.

The clone FSM is:

```text
CapturedClosed
  -> PlanDelivered
  -> ChildCreatingClosed
  -> TidWritesPrepared
  -> LifecycleOfferAvailable
  -> PermitDelivered
  -> CommitConsuming
  -> ChildAdmittedResponseAvailable
  -> ResponseDelivering
  -> Completed
```

`vfork`-like parent suspension ends only on the exact child exec/exit event,
never a timeout.

The following legacy surfaces are deleted at cutover:

- Kernel `linux_clone_mode_from_flags` and direct Linux flag interpretation;
- IOOS `create`/`create_with_namespace`/`create_with_plan` fork construction;
- direct wake after trap-context clone;
- ignored `linux_register_thread_clone` result;
- separate compatibility clone admission path.

### 7.1 Pre-cutover legacy inventory (2026-07-19)

- The IOOS proc creation surface's `start` facade and its local prelude
  `host::exo_yield_to` shims had zero production callers and have been deleted
  now. A source-negative test rejects either public direct-wake facade or a
  hidden prelude `exo_yield_to` call. This does not remove the separate IOOS
  scheduler's Exokernel scheduling mechanism.
- IOOS `create`, `create_with_namespace`, and `create_with_plan` are still
  unconditional-error stubs. They are not a compatibility success path and are
  not acceptance eligible, but `fork_local_cow` still has production source
  references to `create` and `create_with_namespace`.
- The create stubs therefore remain until the A4.2 endpoint, run-permit, and
  admitted-receipt transaction replaces the `fork_local_cow` call graph in one
  atomic cutover. Deleting only the stubs now would leave dangling callers;
  redirecting them to initial-image spawn would preserve the wrong state
  machine under a new name.
- Final deletion requires production callers and public symbols for all three
  create facades to be zero in the same revision. No shim or dual lifecycle
  state machine is permitted.

### 7.2 A4.2 contract freeze (2026-10-24)

This freeze resolves the open points of section 7 before any A4.2 code. It
changes no existing wire value. Until the atomic cutover (A4.2-5), every
ThreadClone path keeps returning mutation-zero `EOPNOTSUPP`.

#### One round trip, Kernel-internal creator

The clone origin is the parent's trapped syscall. A clone uses exactly one
endpoint round trip; the parent never waits for a second policy exchange.

1. **Capture.** AArch64 syscalls 220/435 enter a fixed per-parent-PID-slot
   clone origin. The Kernel captures the exact parent trap generation and
   frame, reserves a closed child full PID, parks the parent off-CPU, and
   reserves a lifecycle slot with `operation=ThreadClone` and
   `observed_closed_phase=ThreadParentCapturedClosed`. It copies the raw
   syscall arguments into the opaque policy envelope without interpreting
   them.
2. **Offer.** The offer is published to the lifecycle endpoint and signals
   its wait source (the existing 2026-10-03 wake path). The Kernel builds this
   offer itself; there is no userspace submit and no creation binding.
3. **Policy.** LinuxCompat dequeues the offer (627), interprets the raw
   flags, prepares the thread or child-group registration
   (`PreSubmit -> Submitted`), and builds `ExecutionCloneMechanismPlanV1`. It
   commits `LiveOwnedPendingAck` and publishes a Permit decision carrying the
   plan, or a Reject decision carrying the Linux errno (628).
4. **Commit under the permit.** The permit is consumed by the Kernel-internal
   creator, which is the captured clone origin itself; the creator lane
   (629/630) is not used and no new syscall is added. Under the permit, the
   Kernel builds the child closed per the plan, prepares the parent and child
   TID writes, then performs the composite commit. The commit makes the
   infallible prepared TID stores, publishes runnable admission through the
   seal, and resumes the parent with the child TID (or parks it as a vfork
   parent).
5. **Result.** The admitted receipt, or an invalidation, is delivered to the
   endpoint audience. LinuxCompat releases its group operation guard only on
   that exact result. Any failure after the ACK delivers an invalidation, so
   LinuxCompat retires the `LiveOwned` registration; a runnable child PID is
   never returned on failure.

The section 7 FSM is therefore ordered as follows:

```text
CapturedClosed(offer available)
  -> PlanDelivered(permit available)
  -> ChildCreatingClosed
  -> TidWritesPrepared
  -> CommitConsuming
  -> ChildAdmitted(parent resumed or vfork-parked; receipt to endpoint)
  -> Completed(endpoint result ACK)
```

#### Payload layouts

ThreadClone policy payload, schema `0x0102`, 160 bytes. The Kernel fills it
from the trap without interpreting it:

| offset | field |
| --- | --- |
| 0 | `version: u16 = 1`, `size: u16 = 160`, `flags: u32 = 0` |
| 8 | `syscall_nr: u16` (220 or 435), `reserved: u16`, `parent_pid: u32`, `child_pid: u32`, `reserved: u32` |
| 24 | `raw_flags`, `stack`, `stack_size`, `parent_tid_addr`, `child_tid_addr`, `tls`, `pidfd_addr`, `exit_signal`, `set_tid_addr`, `set_tid_size`, `cgroup` (11 x `u64`; clone3-only fields are 0 for 220) |
| 112 | `parent_root`, `parent_address_space_incarnation`, `parent_address_revision`, `parent_trap_generation` (4 x `u64`) |
| 144 | `reserved: [u8; 16]` (zero) |

`ExecutionCloneMechanismPlanV1`, schema `0x0202`, 256 bytes. It is
policy-free; the Kernel validates every field against the captured origin and
never sees raw flags:

| offset | field |
| --- | --- |
| 0 | `version: u16 = 1`, `size: u16 = 256`, `flags: u32 = 0` |
| 8 | `child_pid: u32`, `parent_pid: u32` |
| 16 | `address_space_mode: u16` (1 ShareRootSameGroup, 2 CopyOnWriteNewGroup, 3 ShareRootNewGroup), `parent_disposition: u16` (1 ResumeWithChildTid, 2 ParkUntilChildExecOrExit), `resource_operation_mask: u32` |
| 24 | `linux_group_id: u32`, `linux_parent_group_id: u32` (transitional mirror input, below) |
| 32 | `child_stack: u64` (0 inherits the captured SP), `child_tls: u64` (valid only with the TLS bit) |
| 48 | `parent_tid_addr: u64`, `child_tid_addr: u64`, `clear_child_tid_addr: u64` (0 = none) |
| 72 | `parent_tid_value: u32`, `child_tid_value: u32`, `exit_signal: u32`, `plan_bits: u32` (bit0 set TLS) |
| 88 | `registry_generation`, `topology_sequence`, `endpoint_binding_generation` (3 x `u64`) |
| 112 | `mechanism_receipt_digest`, `policy_envelope_digest`, `offer_digest` (3 x `Digest256`) |
| 208 | `reserved: [u8; 48]` (zero) |

`resource_operation_mask` is a closed bit set: inherit namespace, inherit log
route, inherit scheduling configuration, inherit delegable capabilities, and
the transitional Linux personality state operations (share files, copy files,
share fs, share sighand, share sysvsem). Unknown bits reject.

For a ThreadClone Reject, `ExecutionLifecycleEndpointDecisionV1.reserved1` is
read as a negative Linux errno. It must be zero for every other operation and
decision.

#### Decisions recorded by this freeze

1. **Latency.** The offer is wait-driven: the endpoint wait source is
   signalled on publication, and LinuxCompat blocks on it instead of relying
   on its timer polling. The parent is off-CPU for the whole round trip.
2. **Parent capture and park.** The child context is built from the captured
   frame, never from live EL1 registers. The parent resumes only after
   admission, with `x0 = child_tid_value`, or with `x0 = -errno` after a
   reject or invalidation.
3. **Pins across the round trip.** The closed child owner keeps its address
   pin. The parent and child TID writes are `PreparedUserWriteV1` under exact
   pins, from preparation until the commit stores. A fresh-child prepared
   write is added for a target root that is not installed. A concurrent
   mapping change of a pinned TID page waits typed; it never succeeds against
   the stale page.
4. **vfork / posix_spawn (V1).** `ShareRootNewGroup` requires one composite fence
   that owns both the parent and child TGID mutation fences until the child's
   exec or exit. The registry accepts this pair and nothing wider. Wider
   cross-TGID shared roots stay disabled in V1. See the opt-in V2 amendment
   below for the resident endpoint.
5. **Transitional Kernel mirror until A5.** The Kernel Linux personality
   tables (`THREAD_META`, `THREAD_GROUPS`, exit signal, clear-child-tid, and
   files/fs/sighand state) are updated only from the exact accepted plan's
   `linux_group_id`, `linux_parent_group_id`, `exit_signal`,
   `clear_child_tid_addr` and the transitional resource bits. They are never
   updated from raw flags. Current consumers are the legacy nr94 route, futex
   and wait. The removal condition is the A5 owned nr94 cutover, together with
   B2.3B wait/reap. These fields are `acceptance_eligible=false`.
6. **Creator lane.** The creator lane is Kernel-internal; no syscall is added.
   A future need for one must use 654 or later, because 633 stays reserved.

#### Errno and capacity mapping

| condition | parent result |
| --- | --- |
| mailbox or slot capacity exhausted, endpoint generation retiring | `-EAGAIN` |
| Kernel mechanism allocation failure | `-ENOMEM` |
| TID page not writable at preparation | `-EFAULT` |
| policy reject | the decision errno |
| outcome unknown | child and group quarantined; parent `-EAGAIN` |
| endpoint absent | `-EAGAIN`, with no legacy fallback |

#### Cutover and deletion

At A4.2-5, in one revision:

- syscalls 220/435 route to the clone origin;
- `linux_clone_mode_from_flags`, the direct wake and switch, the ignored
  `linux_register_thread_clone` result, the Kernel tgid/ppid writes and the
  CREATING-to-COMMITTED clone admission are deleted;
- 220 and 435 are excluded from forwarding, and the ABI minor is bumped.

The IOOS create facades and the `fork_local_cow` graph are a native path
outside 220/435; see the implementation record below.

`acceptance_eligible=false` and `release_proof=false` remain fixed.

#### A4.2 implementation record (2026-10-24)

The Kernel side was built caller-zero in steps and then cut over. Points the
freeze above left open, or that the implementation changed, are fixed here:

- **Build before the permit.** For a Permit the Kernel-internal creator first
  validates the plan against the retained offer without mutation, then builds
  the closed child (address space, context from the captured frame, child
  TID, parent TID). Only then are the permit installation, its
  creator Permit consumption, the admission commit, the runnable publication
  and the creator ACK done as one step under the lifecycle lock. A build
  failure leaves the offer `OfferDelivered`, resolves the parked parent with
  the errno and returns that errno from syscall 628; the endpoint must then
  Reject the offer. No post-permit failure path exists, so the pre-admission
  loss invalidation foundation stays test-only.
- **Synchronous result.** A ThreadClone Permit to syscall 628 takes
  `(input_ptr, input_len, output_ptr, output_len)` with the output exactly one
  `ExecutionLifecycleAdmittedReceiptV1`; it carries the child's actual root,
  address-space incarnation and address revision. The output is probed before
  any effect and written after the admission, because a prepared user write
  holds the global mapping-lease authority that the clone build needs. An
  endpoint that changes its own output range in between gets `-EFAULT` after
  an admission that stands, and fails closed. Reject and InvalidationAck take
  no output. The Reject's creator
  invalidation is consumed by the Kernel-internal creator when the endpoint
  ACKs it.
- **TID.** Until A5 a Linux TID is the full PID. The parent resumes with the
  child's full PID; every nonzero TID value in a plan must equal it. Both TID
  stores land before the permit, so the child never runs before them. Each
  store into the parent's memory is copied in one step under the parent's own
  installed translation, waiting for an observed exact writer on that root (a
  sibling's mapping change) rather than failing, because a prepared user
  write holds the global mapping-lease authority and cannot cross the commit
  (this replaces the freeze's "until the commit stores" in item 3 above). For a child that
  shares the parent's root (thread, vfork) both TIDs are in that root and land
  before the child is reserved, so a bad TID pointer fails the clone with no
  child to tear down: tearing down a published shared-root child drains every
  reader of the live root, including running siblings. A fork child's own TID
  lands in its fresh root after the copy. A later commit refusal leaves the
  TID values written while the parent resumes with the errno.
- **Runnable admission.** Instead of a ThreadClone run-admission seal variant,
  `commit_thread_clone` mints a non-Copy clone admission token and the child's
  runnable publication consumes it, so no clone child becomes runnable
  without its lifecycle commit.
- **Digest framing.** ThreadClone records use the InitialProcess formulas with
  an all-zero creation binding (outer digest 0, transaction generation 0); the
  digest context names the record's operation.
- **Clone origin.** One capture per parent PID slot; capacity equals the
  lifecycle mailbox (64). The parent is parked in the canonical registered
  wait (`WAITSET_EXECUTION_LIFECYCLE`) and resumed once through the registered
  wait resume selector. A dynamically spawned Linux process has no generation
  admission; its park and resume bind it as verified uncohorted
  (`PinnedProcRootGenerationV1`) instead. A parent that exits while parked is reaped at the next
  capture by exact ProcTable liveness; one that exits while the creator is
  executing is orphaned and freed when the execution ends. Lifecycle history
  of an exactly exited creator is released once no live slot names it.
- **vfork (V1).** An admitted shared-root new group keeps its parent parked until
  the child's exec commit or exit releases it with the child TID. The legacy
  vfork wait (per-PID waiter tables and timer preemption deferral) is deleted.
  The image-replacement exec keeps the original child, blocked, on the shared
  root until it exits, so the endpoint's composite fence ends at that exit:
  before planning each ThreadClone offer, the endpoint asks the Kernel for
  each held fence's child, and on an exact exit (an exit status, or the full
  PID absent) it releases both TGID guards and retires the child's group,
  leader and TGID fence. Until then the parent cannot vfork again (one pair
  and nothing wider), even after the child's exec. A child with other threads,
  or named by another group as parent or process group, keeps its records.
  Removal condition: the A5 owned exit with B2.3B wait/reap.
- **Closed child teardown.** A build that fails after the closed child was
  published tears the child down while the offer is still delivered. The
  PID-exit plan publishes no TargetTeardown for a delivered ThreadClone
  offer whose target alone exits, so the offer stays delivered for the
  endpoint's Reject (the endpoint's or the creator's exit still invalidates
  it).
- **Exokernel boundary.** The decision orchestration and the plan executor
  live in the Linux personality layer, because the transitional mirror is
  Linux state. Syscall 628 hands a ThreadClone decision to it at the existing
  trap-entry boundary, so the reviewed Kernel-to-Linux backflow budget does
  not grow; the cutover removes three such edges.
- **Forwarding and ABI.** Syscalls 220 and 435 are never forwarded. The ABI
  minor is `0x003A`.
- **Released thread slots.** Until A5 a Linux exit runs in the Kernel
  personality and never reaches the LinuxCompat registry. Because the Kernel
  reserves a clone child only in a released ProcTable slot, the endpoint
  retires an older-generation, live, non-leader thread record found in that
  slot before registering it again, after the Kernel reports that exact full
  PID exited or absent. Group-leader and fork-child records are not reclaimed
  this way; a reused slot that still holds one stays a registry conflict
  (`-EAGAIN`), as does an InitialProcess slot that holds a non-pristine
  exited group.
- **Residual.** When the endpoint is lost while a parent is parked, the
  lifecycle slot is invalidated but the parked parent is not yet resumed
  (fail-closed). The IOOS native `fork_local_cow` graph and its three create
  stubs are not on the 220/435 path and remain unconditional-error stubs
  (`acceptance_eligible=false`); they are deleted with the native fork
  replacement, not with this Linux clone cutover.

#### Shared-root siblings V2 (2026-12-27)

The bound LinuxCompat resident opts into `SharedRootSiblingsV2`. V1 remains
the single-pair contract for callers without this opt-in. The V2 admission
code in [vfork_siblings.rs](../../libraryOS/linux_compat/src/process_lifecycle/vfork_siblings.rs)
permits up to four children of one live group, each with a separate suspended
parent thread. Each child records the exact issuer, including the group
generation, fence epoch and execution domain. A matching root alone gives no
permission to add a child. Check the family on reservation, publication,
acknowledgment, admission, replacement and retirement. Reject a nested family,
a duplicate issuer, a foreign group in the domain or an unknown generation.

The child can exit or commit an image replacement. The Kernel publishes
the old and new domain record in the bounded completed-swap FIFO before
releasing the caller. A new clone can arrive between a poll and dequeue.
If the recorded parent domain differs, LinuxCompat may consume preceding
Kernel records until the domains agree, the FIFO is empty, or one capacity
of records has been read. Only a verified swap record can change the
registry. The domain captured in the new request is used for comparison.
Before the parent replaces its own image, reconcile the exits of its
exact shared-root children. A live or unconfirmed child retains its hold.

The [handoff tests](../../libraryOS/linux_compat/src/process_lifecycle/descriptor_handoff.rs)
exercise both contracts. The [guest diagnostics](../../apps/abi_resolver/diagnostics/siblings.c)
cover overlapping children, descriptor reuse, and an immediate parent
replacement followed by another clone. These diagnostics do not grant
release acceptance.

## 8. Crash, exit, and restart rules

- Endpoint server exit before admission: invalidate permit, close/poison target,
  emit typed invalidation, and prevent PID-slot reuse until invalidation ACK or
  exact endpoint-generation retirement.
- Endpoint server exit after admission records `EndpointLostPostAdmission` and
  closes new introductions for that generation. Kernel does not kill an
  existing execution as policy. Rebinding does not inherit old lifecycles.
- Orchestrator/creator exit before admission: existing exact creator provenance
  aborts or quarantines the target, and the Kernel publishes lifecycle
  invalidation to LinuxCompat.
- LinuxCompat restart starts with an empty registry and a new endpoint
  generation. Old-generation targets are never imported from Proc statistics,
  serial output, screenshots, or copied receipts.
- There is no timeout-based success, unbounded retry, hidden resubmission, or
  fallback to direct process creation.
- `PidRuntimeGenerationRetirementV1` consumes an
  `ExecutionLifecyclePidExitInvalidationOwnerV1` before ResTable/Proc-slot
  release. Endpoint exit, creator exit, and commit linearize under the same
  lifecycle lock. Invalidation ACK uses an audience mask and never waits for an
  audience whose exact full-generation PID has already exited.
- Pre-offer initial-image creator custody is also moved under a typed
  `InitialImageCreatorExitInvalidationOwnerV1`; lifecycle invalidation alone
  cannot close a target that has not submitted an offer yet.

PID retirement acquires and publishes in this fixed order: execution-address
writer, creation-admission retirement, lifecycle operation gate/exit owner,
pre-offer creator-exit owner, existing scheduler/waitset/resource seals,
lifecycle invalidation plus creator quarantine, preemption retirement,
creation-admission clear, Proc/address-identity clear, then ResTable release.
Abort restores the reverse acquisition suffix and reopens the lifecycle gate
before releasing admission/address writers.

## 9. Completeness and invalidation

Complete initial registration requires all of:

- exact current PID/root/address-space incarnation/address revision;
- target phase closed and non-runnable;
- exact bound/live lifecycle endpoint generation plus complete token-free
  descriptor handoff/ACK: the exact 256-byte request, 192-byte ACK, both
  canonical digests, nonwrapping handoff/directory generations, typed ACK
  completion receipt, and an exact live Orchestrator directory entry;
- one complete policy envelope delivery and one matching mechanism receipt;
- one complete policy-free plan envelope and LinuxCompat
  `LiveOwnedPendingAck -> LiveOwned` commit;
- exact plan ACK and one delivered run permit;
- atomic permit consumption with committed-dormant owner;
- runnable admission publication after permit consumption;
- admitted receipt delivered and ACKed by Orchestrator cleanup custody before
  success publication;
- lifecycle mailbox slot returned to `Empty` only after creator ACK, with the
  exact admitted binding retained in the per-PID mirror until retirement.

Invalidation is required for:

- endpoint or creator loss;
- descriptor sender, endpoint server, directory owner, or pending handoff/ACK
  custody loss retires or quarantines the libOS-private directory entry and
  keeps product creation closed; it cannot invalidate an unrelated Kernel slot;
- PID/root/address-space incarnation/address revision drift;
- stale or duplicated retained owner/event discovered inside authoritative
  custody; an untrusted replay input alone remains mutation-zero;
- retained-slot digest, lane, role, or operation drift; an untrusted mismatched
  input alone remains mutation-zero;
- reordered transition;
- copyout ambiguity after an irreversible transition is structurally removed
  by post-commit dequeue; any retained slot/digest mismatch still invalidates;
- target teardown before admission;
- registry owner loss or parent/group drift;
- resource/capacity accounting drift after any state became visible; ordinary
  pre-reservation 64-slot exhaustion remains mutation-zero `-ENOSPC`.

## 10. Required tests

1. Positive initial-process lifecycle to admitted receipt.
2. Missing LinuxCompat registration blocks run admission.
3. Synthetic copied offer/receipt/permit cannot advance any state.
4. Slice A adds no direct-create or direct-wake reference and does not redirect
   an existing caller to those paths. Their production caller and public-symbol
   count becomes zero only in the atomic A4.2 cutover.
5. Endpoint/creator loss emits invalidation and keeps target closed.
6. Sequence gap, reordering, stale PID generation, and wrong digest reject.
7. Duplicate delivery, ACK, permit claim, and admission reject without
   consuming the valid owner.
8. Copyout fault restores the exact claim and does not repeat policy commit.
9. No timeout, serial marker, screenshot, host-only artifact, or diagnostic
   fallback can change acceptance.
10. Clone parent exit, set-tid fault, shared-address-space drift, and ignored
    registration-result mutation all fail closed.
11. Server restart cannot adopt old-generation targets.
12. Source guards require `production_origin_count=1` only when split BIND
    request/result validation, prepared exact output transaction, retained
    replay result, the dedicated server endpoint callsite, canonical token-free
    descriptor request/ACK validators, typed ACK completion, directory lookup,
    exact lifecycle ACK, and run-permit consumption all exist in the same
    snapshot.
13. Bootstrap/reserved services boot with typed service admission and cannot
    depend on the LinuxCompat endpoint.
14. Payload-tail/reserved-byte/digest rejection and `payload_len > 432`
    rejection have mutation-zero behavior; oversize maps to syscall `-EINVAL`
    even if a private validator calls its branch `PayloadTooLarge`, and no
    hidden transport can supply omitted bytes.
15. Deferred responses cannot publish QoS/success before admitted-receipt ACK.
16. Endpoint/creator exit versus commit races linearize before PID reuse.
17. The 65th concurrent offer fails `-ENOSPC` with mutation zero; creator ACK
    reuses the mailbox slot while the admitted per-PID mirror remains exact.
18. Policy and mechanism-plan envelope types cannot be substituted, and any
    nonzero proof-boundary byte, payload tail, reserved byte, or unused syscall
    register rejects before mutation.
19. Endpoint restart can rebind only after old pre-admission slots terminalize;
    it cannot adopt an `EndpointLostPostAdmission` mirror.
20. Removing the run-admission seal or restoring a fallible last transition is
    rejected by source and mutation guards.
21. Compile-time and runtime ABI tests assert every numeric enum/schema value,
    reject zero/unknown/cross-lane values, and keep ThreadClone mutation-zero
    unsupported before A4.2.
22. InitialProcess policy and mechanism payload tests assert exact size,
    alignment, every offset, little-endian roundtrip, fixed payload length,
    reserved-zero bytes, and zero envelope tail.
23. Golden SHA-256 vectors cover every exact domain, frame header, record-kind/
    lane profile, zeroed self-digest, nested digest retention, and authoritative
    context, including both DirectoryHandoff records. One-bit changes in the
    frame, record, outer digests, or context fail.
24. Resource type `0x08` is absent from `GenericFs`, present exactly once as
    `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1` in the sorted Kernel-minted registry,
    `NotObservable`, and denied by generic claim/grant/transfer,
    `SYS_EXO_REVOKE lease_id=0`, and page-map.
    Immutable kind 1 is minted only as
    `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1` /
    `SpscRegionProjection`, and kind 2 only as
    `PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` /
    `ExecutionLifecycleBinding` with S-right by BIND. Source guards reject the
    stale `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion` pair,
    a second origin, or cross-kind use through constructors, raw `res_id`,
    CapToken/CapSpec, KEX, manifests/whitelists, generated inputs, shifts/ORs,
    and executable fixtures;
    the 11 ResTable generic test mints use only `0x06`/`0x07`, the known legacy
    raw root fixture uses `ENV_ROOT_RESOURCE_TYPE`, both normative ABI tables
    reserve `0x08` exclusively for typed protected endpoint objects, and normalized raw
    token scanning catches underscore-separated `0x8002_...`/`0x8004_...`
    values rather than relying on substring grep.
25. Invalidation-versus-copyout/ACK races cover both linearization orders,
    exact audience-bit retirement, owner-loss quarantine, and slot reuse only
    after required terminal ACKs.
26. BIND transaction tests prove exact 40-byte copyin, non-overlapping exact
    72-byte prepared copyout, complete rollback before publication, retained
    exact-result replay after a lost caller observation, and an infallible
    publication suffix. Source guards reject a 96-byte in/out wire, post-copyin
    request reread, remint-on-replay, raw pointer copy, custom disconnected
    exclusive-writer scaffold, or publication before complete copyout.
27. Descriptor tests prove the exact 88-byte descriptor, 256-byte request, and
    192-byte ACK layouts, every offset/proof/reserved byte, both self-digest
    zeroing rules, exact sender/owner/endpoint and handoff/directory/binding
    generations, pending-entry invisibility, typed ACK completion, exact
    server/role directory lookup, stale-generation rejection, and absence of the
    S token, MAC, CapSlot identity, hidden resource generation, generic query
    syscall, and fallback transport.
28. Replay tests cover exact duplicate versus same-sequence/different-digest,
    lifecycle and descriptor-handoff ACK replay before and after slot/directory
    reuse, one-generation terminal tombstone replacement, out-of-horizon
    `-ESTALE`, and proof that tombstones cannot recreate or consume authority.
29. Boundary/source guards reject Kernel references to LinuxCompat registry,
    pending-owner, descriptor-handoff/ACK records, DirectoryHandoff digest
    profiles, or private directory facade types; they also reject public libOS
    re-exports or alternate transports. Decision tests require header bytes
    144..176 to be the plan digest for Permit, invalidation digest for
    InvalidationAck, and all zero for Reject.
30. DisplayOS and NetworkOS artifact-stream tests prove their ring identity is
    a typed owner-defined `0x06`/`0x07` generic extension, synthetic type-`0x0D`
    EventTx-shaped doorbell IDs are `#[cfg(test)]` only, exact-validated, and
    non-authoritative, and missing, partial, or invalid EventTx authority
    prevents production descriptor publication. No
    `.unwrap_or(...)` fabricated doorbell, cached descriptor, or diagnostic
    path may turn EventTx creation failure into a usable stream or acceptance.
31. Service-admission tests reject a 17th endpoint, fewer than six free target
    CapSlots, more than 16 local BootInfo entries, projection of the
    system-wide 64-entry registry into one process, fragmented PHYS_PAGE
    backing, mutable or broadly downgraded 2 MiB BootInfo, ambient peer bytes,
    and a copied common digest or typed verification receipt used without the
    exact resident target authority.
32. Process-generation tests reject any live BootInfo append/rewrite or
    endpoint projection into a runnable participant. They reserve both full
    PIDs/root/caps/object sets while unpublished, prove visibility-last
    activation, retain an old runnable generation until the replacement
    admission endpoint is sealed/active and atomically selected, and prove
    failed replacement leaves the old generation unchanged with no partial
    peer publication.

### Slice-specific negative corpus floor

Before each slice can close, focused tests and source guards must cover every
applicable item below. Slice A covers the ABI/Kernel mechanism items and proves
the libOS handoff/facade production caller count remains zero. The descriptor
handoff behavioral items become mandatory when their private Slice B owners and
Slice D production callsite land; Slice C exercises only disconnected
transactions, and neither is a reason to introduce production callsites in
Slice A. A rejected record or unavailable mechanism leaves every endpoint,
directory entry, slot, resource, CapSlot, permit, admitted mirror, and
production-origin count unchanged.

- **Complete positive transport:** one BIND, offer reserve/dequeue, exact
  policy decision, permit dequeue, composite-commit simulation, admitted
  receipt dequeue, and creator ACK reaches the terminal state only through the
  Kernel-owned slot. This is a mechanism test and is not a production origin.
- **Missing transition:** endpoint ACK before successful dequeue, commit before
  `PermitDelivered`, creator ACK before successful creator dequeue, and absent
  decision/permit/admitted ACK all leave the target closed.
- **Wrong identity or lane:** any mismatch in full-generation PID,
  root/address-space incarnation/address revision, endpoint PID/binding,
  slot/delivery/permit/creator
  generation, digest, role, operation, or lane rejects before mutation.
- **Order and replay:** sequence gaps, reordered events, duplicate offer,
  duplicate ACK, duplicate permit claim, duplicate admitted ACK, and old
  endpoint-generation replay cannot consume the valid owner.
- **No clock authority:** the core has no clock input. Repeated `-EAGAIN`, a
  synthetic wait timeout, or elapsed host time cannot advance, invalidate, or
  accept a lifecycle. Source guards reject timeout/retry/serial/ProcControl/
  `linux_forward`/RemoteOps dependencies in the core.
- **BIND request/result checks:** a zero role digest, wrong size/version/proof
  byte, overlapping request/result range, nonzero `x4`/`x5`, result-range
  preparation failure, or caller-forged result bytes rejects with no endpoint
  publication.
- **BIND transaction custody:** request-copy, output-plan, rights, mapping,
  CapSlot, ResTable, or result-copy failure rolls back the exact staged prefix.
  Exact replay copies the retained 72-byte result without a new token or
  generation; altered replay is `-EBADMSG` and conflicting live binding is
  `-EBUSY`.
- **BIND unavailable path:** without the existing prepared exact output
  transaction, AArch64 syscall 625 returns mutation-zero `-ENOSYS`, leaves the
  endpoint unbound, and emits
  `execution_lifecycle_bind_prepared_output_unavailable`. A source guard rejects
  the old 96-byte in/out wire, prefault-only or raw-usercopy bypass, custom
  exclusive-writer scaffold, fixed shared UVA, or compatibility implementation.
- **Descriptor handoff:** wrong request/ACK size, version, proof/reserved byte,
  record kind, digest lane/profile, sender/owner/endpoint full PID,
  handoff/directory/binding generation, role, request/binding/ACK digest, ACK
  completion receipt, or replay classification leaves lookup unbound. ACK
  copyout fault restores the exact pending claim; owner loss quarantines or
  retires it. Any descriptor containing the S token/authority metadata, any
  public/Kernel facade, or any alternate transport is rejected. A copied
  descriptor/request/ACK/tombstone cannot advance a Kernel slot or publish a
  directory entry.
- **Replay tombstones:** exact retained replay is `-EALREADY`, altered retained
  replay is `-EBADMSG`, and replay older than the fixed tombstone horizon is
  `-ESTALE`; all three are mutation-zero and cannot recreate authority.
- **Minor `0x0011` disconnected architecture surface:** x86_64 and AArch64
  protected-endpoint syscalls 625..631 return `-ENOSYS`; 625..630 are the six
  lifecycle-control reservations and 631 is the separate local-projection
  correlation wire reservation. After D1, syscall 632 is separately reserved
  as the fixed tagged local-admission wire and also returns `-ENOSYS`, with
  zero wrappers and callers; at D0 it remains absent. Syscall 608 and all libOS
  wrappers are byte-for-byte unchanged; protected-endpoint bit 15 is off on
  both and production origin remains zero.
- **Admission-class and direct-commit rejection:** zero, combined, or unknown
  create admission classes, request/result/binding class drift, class-free
  legacy registration digests, wrong syscall-632 kind, proof/reserved byte,
  owner class, generation, or abort capability all reject before mutation.
  Source guards require exact equality among `request.flags`, `result.flags`,
  `binding.flags`, `DynamicInitialImageIntentV1.admission_class`, and
  `ExecutionCreationIntentV1.admission_class`; reject every LocalDirect
  lifecycle offer; and keep `RuntimeId`, `ImageKind`, and
  `SandboxServiceKind` references at zero in Kernel admission code.
  `LocalDirect` cannot offer or use syscall 608; `EndpointBound` cannot use
  syscall 632; bootstrap cannot use either dynamic owner. Source guards require
  one parser/wrapper for syscall 632 only at activation, no syscall 633, syscall
  607 still unassigned, zero old scalar syscall-608 wrappers/callers after
  cutover, and zero x86_64 production syscall-632 callers permanently.
- **Legacy and synthetic authority rejection:** fixed-UVA ProcControl,
  host-injected records, and test-only `from_verified_kernel_transport`
  constructors cannot bind, offer, ACK, or consume a permit. Slice A adds no
  production reference to the old create/wake path; final deletion remains an
  A4.2 cutover condition.

## 11. Cutover and truth update

Implementation order:

The term **Slice A — typed client/server transport foundation** means only the
frozen ABI records, Kernel endpoint/creator queues and non-Copy claims, and
architecture syscall numbers 625..630. It does not include a libOS wrapper, a
LinuxCompat callsite, an OrchestratorOS callsite, syscall 608 replacement, or a
production origin. `LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1` remains
zero and every new artifact remains `acceptance_eligible=false` and
`release_proof=false`. Syscall 631 is a separate correlation-wire freeze with
both architectures `ENOSYS` and zero libOS wrappers/callers. There is no
compatibility parser or dual wire ABI.

The existing A4.1 broad verification/IOMMU checkpoint is a prerequisite and is
not one of the following four commits. Slice A then lands in exactly this
order; each commit must be independently buildable/testable and must preserve
syscall 608 and every libOS wrapper unchanged:

1. **Type-`0x08` evacuation before reservation** — evacuate every current
   caller/fixture row in the section 3 inventory while type `0x08` remains
   generically classified but caller-zero: migrate all 11 generic ResTable test mints;
   replace the raw Orchestrator ENV_ROOT fixture; migrate
   DisplayOS/NetworkOS ring identities to typed `0x06`/`0x07`; and delete their
   production fake-doorbell fallbacks so absent EventTx authority prevents
   descriptor publication. The post-commit guard requires zero production,
   test, fixture, manifest, KEX, generated-input, or raw-literal type-`0x08`
   origin. This commit does not reserve or reinterpret `0x08`; it is a
   caller-zero evacuation floor. Commit title:
   `refactor(abi): type 0x08 の旧generic callerを退避`.
2. **ABI minor `0x0011` freeze** — only after the evacuation commit is green,
   atomically shrink `GenericFs` and both normative tables to `0x06..=0x07`,
   reserve `0x08` exclusively as Kernel-minted `NotObservable`
   `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1`, freeze immutable kinds 1/2 and opaque
   allocator payloads, add the exact lifecycle records and kind-2 40/72-byte
   BIND split, wait-object class, exact syscall names/numbers, canonical
   `EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` declaration with both architecture
   advertisements off, delete the caller-zero stale feature identifier without
   an alias, and add the normalized
   authority-origin/cross-kind negative guard. There is no intermediate dual
   interpretation. Commit title:
   `feat(abi): execution_lifecycle v1 の固定wireを凍結`.
3. **Kernel core** — add the allocation-free
   `ExecutionLifecycleCoreV1<64, PID_SLOT_COUNT_V1>`, endpoint/creator queues,
   non-Copy claims, fixed per-PID admitted mirror, the sole kind-2 protected
   object slot and all generic-operation/cross-kind denials,
   retirement/run-admission seals, initial-image type split, and exit
   invalidation in the scheduler/proc/capability/mapping-host layers. No
   architecture dispatch or policy adapter is connected. Commit title:
   `feat(kernel): 実行ライフサイクル固定FSMを追加`.
4. **Architecture reservation and guards** — add both-architecture
   include/dispatch reservations for the exact syscall names 625..630, with
   every entry explicitly returning typed, mutation-zero `-ENOSYS` throughout
   minor `0x0011`, plus boundary/source guards. Separately reserve syscall 631
   and its exact 264/120-byte correlation wire as explicit `ENOSYS` with zero
   libOS wrappers/callers. Neither a prepared-output partial path, prefault, nor
   an alternate transport is a substitute. Commit title:
   `feat(kernel,xtask): 実行ライフサイクル制御面を両archで予約`.

After those four commits:

5. **Slice B — LinuxCompat adapter:** add private
   `serve_one_process_lifecycle_offer_v1()`, full-envelope parse/plan,
   `LiveOwnedPendingAck`, exact quarantine, the private BIND facade, token-free
   descriptor derivation/handoff facade, exact 256-byte request/192-byte ACK
   validators, DirectoryHandoff digest profiles, non-Copy ACK claim/completion
   custody, fixed replay ledger/tombstone, and a dedicated nonblocking endpoint
   drain. It does not reuse syscall forward/process-image transport and keeps
   production origin count zero while all facades remain caller-zero.
6. **Slice C — disconnected Orchestrator transaction:** add the bounded
   replacement LinuxCompat/OrchestratorOS generation transaction, dynamic
   Linux `EndpointBound` planning, deferred response custody, permit/admitted
   receipt/registry commit/ACK/barrier state transitions, and complete
   rollback/quarantine corpus while every production facade and architecture
   dispatch remains caller-zero. It may reserve full PIDs, roots, CapSlots,
   endpoint/BIND capacity, and complete initial BootInfo only inside
   unpublished test-owned generations. It must not connect syscall 608,
   protected-endpoint syscalls 625..631, the server offer facade, BIND,
   descriptor handoff, directory lookup, or product messaging; ABI minor stays
   `0x0011`, feature bit 15 stays off on both architectures, and production
   origin stays zero.
7. **Slice D — staged runway, then atomic production cutover and ABI minor
   `0x0012`:**
   - **D0 contract freeze:** bind the exact two dynamic admission classes,
     syscall 632 record, owner branches, digest migration, caller-zero guards,
     and atomic activation conditions in this plan while the current ABI and
     runtime remain unchanged.
   - **D1 disconnected ABI reservation:** add the admission constants, exact
     64-byte local-commit record, syscall number/name 632, layout/negative
     tests, and explicit `-ENOSYS` entries on both architectures. Keep minor
     `0x0011`, bit 15 off, wrappers/callers zero, syscall 608 unchanged, and
     origin zero. Existing create validators continue to require `flags=0`,
     the class-free registration digest remains the only accepted profile, and
     no nonzero admission class reaches Kernel state. **Completed at
     `ebf8c8bc7`; exact-commit diagnostic evidence is
     `out/review/phase6d-d1-commit-ebf8c8bc7/manifest.json`.**
   - **D2 caller-zero Kernel mechanism:** add the disjoint dynamic
     `LocalDirect` committed/run-admission owner chain and exact class
     revalidation without dispatch, runtime/image policy, or a production
     caller. Create validators, digest behavior, syscall 608, syscall-632
     wrappers/imports/exports/callers, ABI minor, feature bits, and origin stay
     byte-for-byte at their D1 values. **Completed at `31398e2f8`; task-scoped
     dirty-worktree local-diagnostic evidence is
     `out/review/phase6d-d2-commit-31398e2f8/manifest.json`. The D2 source
     guards reject alternate named/`Self` mint sites, hidden aliases/imports,
     ignored class predicates, lifecycle/bootstrap crossover, caller
     introduction, and seal-before-owner Drop reversal.**
   - **D3 disconnected libOS custody:** prepare class-preserving create,
     EndpointBound, LocalDirect, and bootstrap ownership as private,
     syscall-independent typed custody only. Do not add even a private
     syscall-632 wrapper/import/export/caller, accept a nonzero create flag, or
     change the digest domain while the architecture still returns `-ENOSYS`.
     **Completed at `ef336f973`; exact-commit local-diagnostic evidence is
     `out/review/phase6d-d3-commit-ef336f973/manifest.json`. The private
     move-only pre-create intents are consumed into disjoint dynamic/bootstrap
     custodies around the existing cleanup-owning target owner; production
     constructors/callers and syscall-632 wrappers/imports/exports/callers stay
     zero. D4 must replace the test-only mint boundary, not retain it as a
     compatibility path.**
   - **D4 atomic activation:** in one coherent snapshot, migrate every scalar
     syscall-608 caller, delete its old wrapper and generic handoff facade,
     activate syscall 608 V2 and the AArch64 syscall-632 handler while x86_64
     remains exact `-ENOSYS`, switch to the admission-bound digest domain, set
     the two nonzero dynamic admission classes everywhere, consume the D3
     type-level choice before target creation, delete the D3 test-only mint
     runway, and perform the
     both-architecture protected-endpoint/origin/feature cutover below.

   reserve replacement LinuxCompat/OrchestratorOS full PIDs, roots, CapSlots,
   endpoint/BIND capacity, and complete initial BootInfo while both generations
   remain unpublished; seal and activate the admission endpoint; then
   atomically select the new runnable service generation before retiring the
   old one. Route only dynamic Linux targets to `EndpointBound`, connect exactly
   one BIND plus descriptor handoff/ACK callsite, consume the exact typed ACK
   completion before installing the exact Orchestrator directory lookup, add
   deferred response custody, claim/consume the permit, dequeue the admitted
   receipt, connect exactly one server offer facade callsite, and atomically
   change syscall 608 plus every libOS wrapper to the composite permit ABI,
   connect the tagged syscall 632 direct/bootstrap path on AArch64, preserve
   x86_64 syscall 632 as exact `-ENOSYS`, and leave no scalar commit caller. In
   the same commit, set
   `EXO_ABI_MINOR=0x0012`, connect the exact protected-endpoint surface
   625..631 handlers on both
   architectures, and advertise
   `EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` on both architectures only after
   both dedicated exact BootInfo read-only seals, protected endpoint owner,
   exact target projections, internal MappingLeases, EventTx split, lifecycle
   small profile, structured roundtrip, caller-zero guards, and production
   origin count transition to one are all simultaneously complete. Delete the
   dynamic scalar handoff in that same commit. A failed replacement keeps the
   old immutable-BootInfo generation unchanged; there is no live BootInfo
   append, compatibility shim, architecture-local activation, partial peer,
   dual 608 ABI, or commit-time-only admission inference.
8. Update implementation-complete labels in `docs/goal.md` only after focused
   and repository-wide gates are green; blocker/truth corrections are immediate.
9. Move clone policy to LinuxCompat and cut over A4.2; delete the old fork and
   Kernel Linux-flag paths in the same milestone.

`LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1` may become `1` only when
all of these are mechanically source-guarded in the same snapshot:

1. one dedicated execution-lifecycle endpoint resource/binding generation
   whose exact 40-byte request and non-overlapping prepared 72-byte result
   transaction rolls back every fallible prefix, retains the canonical replay
   result, and publishes authority only through the infallible suffix after
   complete copyout;
2. complete policy envelope stored and delivered in the offer slot;
3. exactly one production BIND callsite, one token-free descriptor
   handoff/ACK/directory lookup chain using the canonical 88/256/192-byte records,
   DirectoryHandoff digest profiles, exact nonwrapping generations, non-Copy ACK
   completion, and fixed replay/tombstone semantics, one production server
   dequeue callsite, and one private server facade definition/reference;
4. lifecycle registry prepare origins exist only inside that facade;
5. `LiveOwnedPendingAck` Drop quarantines the exact lifecycle;
6. ACK binds the plan envelope, offer digest, and binding/delivery generation;
7. syscall 608 atomically consumes permit slot, dormant owner, Proc suffix, and
   run-admission seal with an infallible final publish;
8. AArch64 syscall 632 consumes exactly one tagged bootstrap or dynamic
   LocalDirect owner chain while x86_64 remains exact `-ENOSYS`, and
   zero/combined/unknown admission classes and every cross-class call fail
   before mutation;
9. create request/result/binding/intent carry one exact nonzero admission class
   and the admission-bound digest has no legacy parallel profile;
10. dynamic Linux scalar/local handoff callsites and old scalar syscall-608
    wrappers are zero;
11. bootstrap service admission is typed and Linux-endpoint-free;
12. Orchestrator response/success authority is unavailable before admitted
    receipt ACK;
13. creator ACK returns the 64-slot mailbox entry to `Empty` while the admitted
    per-PID mirror remains exact until retirement;
14. exit, copy-fault, duplicate, wrong-digest, reorder, and capacity negative
    tests are green;
15. public re-export, alias, second registry/adapter, generic descriptor query,
    Kernel handoff-record/profile reference, alternate handoff transport,
    S-token delegation, generic/raw type-`0x08` authority origin, protected
    object cross-kind substitution, fabricated artifact doorbell fallback, or
    generated-include bypass is rejected; and
16. `acceptance_eligible=false`, `release_proof=false` remain fixed.

Until Slice D and every mechanical cutover condition are verified, the
truthful status remains:

```text
initial_process_lifecycle_transport=false
linux_process_lifecycle_production_origin_count=0
guest_codex_process_launch=true
product_messaging=false
fresh_backend_response=false
product_progress=3/6
acceptance_eligible=false
release_proof=false
```

## 12. Root-cause closure

```text
Contract: execution_lifecycle.v1 with linux_process_lifecycle.v1 as the first libOS adapter
State before: Kernel local dormant owner was cleared and scalar lifecycle_handoff_complete was marked while the separate LinuxCompat registry had zero production origins
Missing transition: create-bound LocalDirect versus EndpointBound admission identity, tagged bootstrap/dynamic-local direct commit, unpublished full-PID/root/cap replacement-generation construction, exact SpscRegionProjection service-admission objects, visibility-last read-only dual-digest six-CapSlot endpoint selection, opaque ExecutionLifecycleBinding split request/prepared-result BIND publication, producer-isolated token-free endpoint-descriptor request/directory ACK/typed ACK-completion handoff, exact full-envelope cross-process LinuxCompat LiveOwnedPendingAck/ACK, one-shot run-permit consumption, and deferred admitted-receipt ACK before success publication
Structured event added or consumed: exact 64-byte ExecutionLocalInitialImageCommitRequestV1, InitialImageAdmissionReadyV1 or InitialImageAdmissionInvalidatedV1 typed transition, exact 256-byte descriptor handoff request, 192-byte directory ACK, non-Copy ACK completion receipt, live directory publication, full policy offer, mechanism receipt, full policy-free plan ACK/run permit, deferred admitted receipt, typed invalidation
Artifact path: digest-bound same-run initial_image.run_admission.v1 KLog2/Contract VM episode plus LifecycleServiceAdmissionV1 over ProducerIsolatedSpscTransportV1 and the fixed Kernel lifecycle endpoint; syscall return, copied request, host stdout, and serial text are non-authoritative
Completeness condition: bootstrap/LocalDirect follows the dedicated initial_image.run_admission.v1 exact-owner consume, infallible Ready publish, and single Ready-event rule above; EndpointBound follows the separate section 9 complete set
Invalidation condition: post-reservation bootstrap/LocalDirect failure retains closed/quarantined target and exactly one matching InitialImageAdmissionInvalidatedV1 with no Ready event; pre-reservation invalid input is mutation-zero with neither event; EndpointBound follows section 9 typed invalidation
Legacy/fallback excluded: scalar syscall-608 commit ABI/wrapper, class-free creation digest, commit-time admission inference, dual 608 parser, syscall-632 class crossover, stale SpscRegion identifier, generic/raw type-0x08 origin, cross-kind protected-object use, live BootInfo append, endpoint projection into runnable peer, partial replacement generation, target PHYS_PAGE caps, public MappingLease M0, mutable BootInfo, DisplayOS/NetworkOS fabricated artifact doorbell or cached-descriptor fallback, S-token delegation, descriptor-only adoption, public/Kernel descriptor-handoff facade, alternate handoff wire, ACK-less directory publication, 96-byte in/out BIND, disconnected exclusive-writer scaffold, digest-only hidden payload, same-process static assumption, direct create/wake, Kernel Linux/runtime policy, timeout, retry-as-success, serial/text/screenshot/host-only proof
Tests added: section 10 matrix
Live artifact expected: same-run OS-local Codex backend response only after A4.2/A5/B2.3B-C also close
Resident session: not applicable
Evidence root: none for runtime truth until a same-run KLog2/Contract VM lifecycle episode exists; broker receipts verify builds only
Effect class: fixed protection/isolation/resource multiplexing and one-shot admission mechanism
Authorization mode: exact SpscRegionProjection/ExecutionLifecycleBinding registry kind, immutable-BootInfo replacement-generation selection, opaque-role endpoint generation plus non-Copy descriptor request/ACK-completion, directory, offer/pending-ACK/permit/receipt owners and full-generation execution identity; copied descriptor/handoff records remain non-authoritative
Rollback anchor: commit immediately preceding lifecycle transport cutover
Preference/trust/memory mutation: none
Negative corpus: zero/combined/unknown admission class, request/result/binding class drift, class-free digest, wrong syscall-632 kind/owner/generation/capability, LocalDirect-to-608, EndpointBound-to-632, bootstrap-to-dynamic crossover, copied scalar authority, stale full PID/root/UVA/mapping/permission generation, role/lane mismatch, missing transition, reorder, retained duplicate versus out-of-horizon replay, 40/72-byte range overlap, prepared-result failure, replay remint, 96-byte in/out BIND, token-bearing or stale descriptor, malformed/stale/forged 256-byte handoff or 192-byte ACK, wrong DirectoryHandoff digest profile, ACK copyout/completion/owner loss, ACK-less or descriptor-only directory publication, public/Kernel/alternate handoff facade, raw type-0x08 origin including underscore-separated 0x8002/0x8004 literals, fabricated or cached artifact doorbells after EventTx failure, payload truncation/tail/reserved/digest/oversize faults with oversize mapped to mutation-zero EINVAL, endpoint/creator loss, server restart, synthetic timeout, bootstrap cycle, ProcControl/host-injected authority, direct legacy create, premature response, proof promotion
```

## Pristine initial registration after exact Kernel retirement (2026-09-27)

hello-hotload exposed a stale initial LinuxCompat registration when a completed hello
process's Kernel PID slot was allocated to the next generation. The endpoint
may reconcile that old registration only while handling a fully validated new
initial-process offer and its exact delivery claim. This is libOS metadata
reclamation; new `LiveOwned` publication still requires the original complete
Kernel mechanism receipt and endpoint ACK transaction.

The old group and leader must be `LiveOwned`, have matching nonzero authority,
fence, installation and mechanism identities, mutation sequence 1, no
clear-child-tid value, init-placeholder parent, self process group, and no other
thread, child, process-group or shared-domain reference. The new offer must name
a strictly newer full PID generation at the same slot and a different execution
incarnation. The bit-23-gated non-consuming Kernel completion query must report
that exact old PID `NotFound`. Pending/completed-but-unconsumed status, unsupported
features and other errors preserve the old registration.

No registry or fence lock crosses the query. The complete old records and
reference conditions are revalidated afterward. A private non-Copy reclaim
owner excludes admission readers and installers, closes the old fence and
requires zero active operations. Registry records clear before fence ownership
is released; the epoch counter is preserved for the next install. Drift,
concurrent operations and overflow stop without clearing records. An admission
RW guard also excludes delayed old-generation counter increments from a new
generation's counter initialization.

This does not activate the held terminal-effect producer or manufacture an exit
status, terminal journal or acceptance verdict. Changed/multi-threaded process
state continues to require its full lifecycle contract. Tests cover exact
next-generation reuse, stale identities, active operations, query failure,
registry drift, mutation and thread/domain references. hello-hotload live closure remains
separate and requires the real apply/behavior/restore and producer evidence.

### Offer publication wait-source repair (2026-10-03)

Source review found step3's endpoint notification absent after actual core and
wire offer publication. The adapter now constructs a private move-only
PublishedLifecycleOfferNotificationV1 only after both have published, drops
core/wire guards, signals WAITSET_EXECUTION_LIFECYCLE on the validated full
endpoint PID, and wakes that endpoint only when signal_exact admits its current
waitset generation. The target child stays closed. Failed publication cannot
produce this value. Signal rejection does not turn the already-published offer
into a retryable failure, and no hint, deadline extension, new authority or
Linux policy is added. libOS cannot assert this Kernel-owned endpoint bit.

State before: published OfferAvailable/wire, endpoint wait source unsignalled.
Expected transition: exact endpoint ready bit plus scheduling wake after
publication locks release. Structured records: existing digest-bound lifecycle
EndpointEventV1 offer and CreatorEventV1 permit/invalidations; GPP1 and GPX1
remain diagnostic consumers. Absence of a later record never implies arrival.
Invalidation: rejected exact waitset generation cannot wake a reused slot;
missing/late permit and GPU expiry keep the diagnostic run failed.
Tests: existing production lifecycle publication/negative corpus and both
production Kernel binary compiles; same fixed four-CPU GPU diagnostic observes
the actual path. GPU timeout causality remains unconfirmed because the service
also has five-millisecond timer polling. No runtime success is assumed.
Rollback anchor:
141cce7c8f6bd2d84ddac12387d27514621f0ae4; confirmed regression uses git revert.
Effect class: authority-free-local-diagnostic; authorization mode: user_goal.
acceptance_eligible=false; release_proof=false; direct_merge=false.

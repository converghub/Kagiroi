---
doc_id: PLAN-KAGIROI-EXECUTION-USER-ACCESS-GATE-V1
type: plan
title: Execution User Access Gate V1
status: active_entry_dispatch_cutover_partial
owner:
  - kernel
  - architecture
  - memory
  - scheduler
version: v1
source_of_truth: docs/goal.md
applies_to:
  - kernel/src/arch/aarch64/paging.rs
  - kernel/src/sched/execution_user_access_core.rs
  - kernel/src/sched/execution_user_access_aarch64.rs
  - kernel/src/arch/aarch64/exception.rs
  - kernel/src/arch/aarch64/usermode/context.rs
  - kernel/src/arch/aarch64/usermode/copy.rs
  - kernel/src/memory/mapping_lease.rs
  - kernel/src/memory/mapping_lease/registry.rs
  - kernel/src/memory/arch/aarch64.rs
  - kernel/src/proc/arch/aarch64.rs
  - kernel/src/proc/execution_address_identity.rs
  - kernel/src/arch/aarch64/entry.rs
  - kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs
  - kernel/src/memory/bounded_user_text.rs
  - kernel/src/memory/io_copy.rs
  - kernel/src/sched/arch/aarch64.rs
  - kernel/src/sched/arch/aarch64/selected_dispatch.rs
related_tests:
  - kernel/src/sched/execution_user_access_core.rs
  - kernel/src/memory/mapping_lease/tests.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending-build-flight-broker-gates
replaced_by: null
generated_from: execution_lifecycle_bind_mapping_custody_architecture_review_2026_07_20
release_proof: false
acceptance_eligible: false
---

# Execution User Access Gate V1

## Problem

Before EntryDispatch cutover, `PreparedUserWriteV1` pinned one Proc address
identity and held a MappingLease mutation guard while it observed and copied a
user range. That prevented a class of root replacement and page-table mutation,
but did not exclude an EL0 sibling on another core, another PID sharing the
same root, or another Kernel usercopy from writing the same bytes. Production
AArch64 usercopy now owns the root reader before MappingLease and the Proc pin;
descriptor mutation and runtime retirement own the root writer first.

That gap makes an execution-lifecycle `BIND` response unsafe. The Kernel could
validate zero output fields, mint endpoint authority, and then publish that
authority after another CPU changed the caller's 96-byte record. Prefault,
pointer validation, a shared fixed UVA, or a text-level proof cannot close this
race.

## Exokernel contract

The Kernel owns only the protection mechanism:

- exact root-scoped user-access admission;
- fixed per-core access claims;
- mapping and permission mutation generations;
- exact ordered page identity;
- bounded publication and rollback custody.

It does not interpret Linux roles, endpoint policy, message contents, retry
policy, or application protocol. LinuxCompat and OrchestratorOS remain the
owners of those policies.

The allocation-free FSM is physically isolated in
`execution_user_access_core.rs`: it contains no architecture, MappingLease,
Proc, or target-architecture dependency. The sole production adapter is
`execution_user_access_aarch64.rs`; it privately includes that mechanism and
binds AArch64 topology, MappingLease capacity, current-core observation, and
fail-stop authority. The host mechanism harness includes only the generic core
and cannot compile or expose the production adapter. A fail-closed source guard
fixes the exact include edge and the independent generic-mechanism and
production-adapter inventories, so host compilation cannot accidentally become
a second production authority and no visibility widening is needed.

## Root access state machine

Each tracked root has one allocation-free fixed slot bound to
`(root, address_space_incarnation, gate_generation)`. `gate_generation`
persists across clean slot reuse and never resets, so a copied identity from a
prior incarnation cannot regain authority when the same physical root value is
reused.

```text
Open(reader_count=N, generation=G)
  -> Closing(writer_nonce=W)
  -> Exclusive(writer_nonce=W)
  -> Open(reader_count=0, generation=G+1)

Open|Closing|Exclusive
  -> Quarantined(exact claim identity retained)
```

Writer release and reader-active rollback first move their per-core claim from
`Writer(nonce)` to `Releasing(nonce)` while retaining the exact root writer
nonce and immutable writer identity through Generation/Open publication. All
fallible validation ends before that publication. The post-Open suffix clears
writer metadata, publishes the per-core `Releasing -> Empty` transition, and
publishes root `writer_nonce=0` last. A competing writer therefore cannot
reserve the root during the suffix, while a reader may enter after exact Open
is visible. `Releasing` is nonempty for its exact owner core. In the bounded
post-Empty/pre-nonce gap the still-nonzero root nonce mirrors the production
online-topology read guard: CPU offline and root unregister remain fail-closed,
other-core readers remain legal, and every competing writer returns typed
`GateClosed` with exact cleanup. Once the final nonce clear permits a new
writer reservation, its post-reservation generation check rejects any stale
identity before control mutation.

Clean unregister exact-closes only `Open(reader_count=0)` and requires no root
writer reservation and no per-core claim. It advances the persistent gate
generation before clearing root/incarnation. Quarantined slots are never
unregistered or reused. `Preparing` blocks every unregister because its
identity publication is incomplete. Every other nonempty claim for the same
root/incarnation blocks unregister independent of claim generation, so an old
`Releasing(G)` claim cannot be hidden by publishing `Open(G+1)` and reusing the
slot before its store-only cleanup.

The claim identity is initialized only while the slot is `Preparing` and is
immutable through `Reader`, `Writer`, `Releasing`, and `Quarantined`. Per-core
cleanup publishes `Releasing -> Empty` as its only claim-status store; it never
clears identity words after `Empty`. A writer release still retains the exact
root nonce until its final root publication. Those stale core identity words
have no authority while the status is `Empty`, and the next successful
`Empty -> Preparing` owner overwrites every identity field before publishing a
nonempty claim. Slot reuse is therefore an explicit post-`Empty` event.

The writer closes `Open` with one exact CAS. If any reader remains after the
close, the owner restores `Open` with the current exact reader count, advances
the gate generation, and returns typed `ReadersActive { refreshed_root }`.
This is an explicit generation transition, not mutation-zero `Busy`; callers
must discard the stale root identity and may retry only with `refreshed_root`.
V1 never waits for readers to drain and never treats timeout survival as
success.

Only `Closing(reader_count=0)` can become `Exclusive`. Therefore an EL0 core
which is stuck with an active claim prevents writer acquisition rather than
creating an unbounded Kernel wait. A core reaching the final EL0-return hook
while a writer is already exclusive may wait for that exact writer generation
to be released; the writer cannot be waiting for that core because it acquired
exclusivity only from zero readers.

Return admission represents that one legitimate liveness conflict explicitly:

```text
ReturnAdmissionAttempt
  -> Ready(ReturnReserved)
  -> ReturnAdmissionDeferred {
       reason: WriterActive,
       root,
       address_space_incarnation,
       writer_generation,
       writer_nonce,
       writer_core,
       expected_open_generation,
     }
```

`WriterActive` is issued only when a stable `Closing` or `Exclusive` snapshot
has the exact nonzero root nonce and the matching immutable per-core `Writer`
or `Releasing` claim. Snapshot capture distinguishes `Stable`, `Unstable`,
`Missing`, and `Mismatch`; a normal `Writer -> Releasing` race is retried.
Exclusive metadata mismatch, stable missing claim, or stable duplicate claim is
terminal only after root, incarnation, control, generation, nonce, metadata,
and claim have all been revalidated. If the exact writer publishes Open and
clears its metadata after metadata capture, the changed root/claim snapshot is
typed `Unstable`, retried, and then observed as the nonwrapping Open threshold;
it cannot be converted into a false owner-loss verdict.

The deferred witness binds its original writer generation `G` and nonwrapping
Open threshold `G+1`. The final EL0-return hook may poll that typed witness, but
it does not retry admission until an observed generation is at least that
threshold. Exact root/incarnation stay fixed, so `G+n` is a legal monotonic
successor observation: if another writer already closed a later generation,
the threshold proves the original exact Open suffix and that current writer is
classified only by a fresh admission attempt. Generation regression, zero,
wrap, root/incarnation drift, stable owner loss, and `Quarantined` are terminal.
There is no timeout success, retry budget, scheduler nudge, or diagnostic
fallback. Pre-frontier selected dispatch remains free to treat the same typed
deferral as mutation-zero busy policy; only an actual EL0 return uses the wait
mechanism.

Generation and claim nonces are nonzero and nonwrapping. Exhaustion is
mutation-zero and fail-closed. Unexpected reader or writer owner loss, exact
identity drift, and writer owner loss after an irreversible publication move
the root to a sticky `Quarantined` phase while retaining the root/core/nonce
identity that explains the loss. Quarantine never reopens the gate and its
per-core slot remains nonempty, so CPU offline cannot erase the evidence.
Only an explicit exact release or pre-publication rollback may reopen a healthy
root.

## Reader identity

One non-Copy per-core claim binds all of:

```text
full-generation PID
execution root
address-space incarnation
address revision
root-gate generation
claim nonce
core ID
online-topology generation
```

An EL0-origin synchronous exception, IRQ, FIQ, or SError returns the exact
claim immediately after the minimum register-save prefix and before Rust
handler effects. Nested EL1 exceptions do not touch it. Immediately before an
EL0 `eret`, the Kernel revalidates current PID, TTBR root, address revision,
topology, and any selected-dispatch reservation before it acquires a new
claim.

Selected dispatch reserves the target-root return claim before the TTBR/current
PID publication frontier. A closed root cannot cross that frontier. After the
frontier, only an infallible per-core publication followed by exact consumption
at the EL0-return hook is allowed.

The boot core uses the same contract through
`PreparedBootInitialDispatchV1`. Before its first TTBR0 mutation, one move-only
owner binds the exact Proc address pin, MappingLease root/incarnation/address
revision, target tables/root, execution introduction, and return claim. Its
reversible preparation performs every lookup and revalidation. The fixed
post-frontier suffix activates TTBR0, verifies exact hardware readback,
initializes the boot current-PID slot, publishes `ActiveEL0`, releases the Proc
pin, and releases the introduction last. Any mismatch after TTBR0 mutation
forgets rollback authority and fail-stops; ordinary pre-frontier Drop changes
neither TTBR0 nor current PID.

An offline transition is rejected while its per-core claim or pending return
reservation is nonempty. Core slot, nonce, and topology-generation drift are
invariant failures, never permission to clear a claim heuristically.

## Usercopy lock order

Normal AArch64 usercopy uses this fixed order:

```text
validate and prefault with no retained access owner
  -> UserAccess reader
  -> MappingLease lifecycle/registry mutation guard
  -> Proc execution-address pin
  -> exact PTE observation and copy
```

Prefault may service a missing page and therefore mutate page tables. It must
finish before the access claim is retained; placing it inside a reader would
self-deadlock once descriptor mutations require an exclusive owner. A remap
between prefault and reader acquisition is harmless because the post-reader
MappingLease acquisition, Proc pin, exact descriptor observation, and no-fault
copy either bind the new mapping or fail closed. The access reader still
precedes MappingLease, so normal copy and `exclusive writer -> MappingLease`
share one lock order. The execution-lifecycle `BIND` owner prefaults every
input/output page before exclusivity, then uses writer-bound no-fault copy
methods and must not recursively acquire a normal reader.

## Mapping snapshot and generations

The MappingLease address-space incarnation is the canonical home for two
separate nonzero, nonwrapping counters:

- `mapping_generation` advances only when present/unmapped state, PA, page
  size, or descriptor topology commits;
- `permission_generation` advances only when normalized user R/W/X permission
  commits.

Rollback does not publish a new generation. An unknown descriptor outcome
invalidates or quarantines the address space; it never guesses the next
generation. The exact descriptor transaction must publish the applicable
generation in the same infallible commit suffix. IOMMU domain generations are
separate and cannot substitute for CPU page-table generations.

The registry installs one nonzero, nonwrapping root-local mutation reservation
before a descriptor transaction can be armed. While it is `Prepared`, attach,
detach, persistent/transient lease creation, group exit, root installation, and
ordinary mutation guards reject the root. Production wraps the low-level token
in `PreparedMappingGenerationMutationV1`. Its only constructor acquires and
owns the `PreparedExecutionUserAccessExclusiveV1` writer first, MappingLease
lifecycle/registry guard second, exact Proc pin/context third, and generation
reservation last. Dropping this reversible typestate removes the exact
reservation, releases the Proc pin, releases MappingLease, and only then opens
the execution gate. `arm_effect` changes it to
`ArmedMappingGenerationMutationV1` before the first PTE effect; that type alone
may mint a private-field, non-Copy `ExactDescriptorMutationPermitV1` for one
reserved page. Each armed owner also holds an atomic per-page one-shot ledger:
only `Available -> Issued -> Consumed` is healthy, consumption occurs at the
last point before the selected descriptor store, and duplicate issue,
duplicate consumption, failed binding, or incomplete consumption is sticky
rejection/quarantine. Completion binds the exact expected-page bitmask and
receipt digest one-to-one. The generic `MappingMutationAuthority` trait has no exact-effect
override hook, so another crate module cannot claim generation authority by
implementing a boolean predicate. The armed owner's only healthy terminal is
the infallible generation publication after exact TLBI. Owner loss after
arming makes the reservation sticky `QuarantinedOwnerLost`, quarantines the
execution writer without reopening it, and fail-stops.
Descriptor authority never permits PA reclaim; reclaim is a separate
transaction after generation publication, and any live or quarantined
generation reservation blocks reclaim globally.

Mapping or remapping to a replacement PA additionally consumes a non-Copy
`ExactPhysicalReferenceOwnerV1` transferred from an allocation/resource owner.
The permit API takes that owner explicitly and binds allocation ID, allocation
generation, PA, length, and resource kind into the store receipt. Raw
PA/root/range values, generic mutation authority, and Copy `observe_live`
witnesses cannot mint the owner. Allocation observation is only a second
current-generation check of an already supplied owner. Gate V1 has no
production owner constructor or caller yet, so map/remap is typed unavailable
until the allocator/capability producer is connected; unmap requires no
replacement owner. Failed pre-issue validation returns the linear owner, while
post-issue failure quarantines the armed reservation. Reclaim remains a
distinct post-generation transaction.

Generation preparation accepts no caller-supplied `mapping_changed` or
`permission_changed` booleans. The AArch64 exact writer first derives an opaque
ordered effect plan from raw descriptor bits and descriptor kind. Presence,
PA, page size, before/after descriptor kind, AF/accessibility, normalized user
R/W/X, and the complete root-to-slot hierarchy are computed from architecture
state. The hierarchy is an ordered sequence of level, table identity, slot,
descriptor kind, and raw descriptor, so block, table, leaf, and parent-only
topology transitions do not collapse into one leaf scalar. Present user
descriptors require `AF=1` and `PXN=1`; configured PA width and reserved bits
are checked before a plan exists.

Hierarchy traversal never turns a raw aligned descriptor PA directly into
dereference authority. `AddressSpaceMutationContext` seals allocator identities
for L0, L1, and all three captured L2 tables, revalidates that seal on every
plan, and compares parent descriptors against those sealed identities. A leaf
L3 is read only after the fixed-pool owner-root/generation helper validates its
exact custody; the seal and parent descriptors are revalidated after the walk.

`AddressSpaceMutationContext` is non-`Copy` and non-`Clone`. Ordinary Proc
traversal receives a move-only `PinnedAddressSpaceMutationContextV1`; the exact
`ProcExecutionAddressIdentityPinV1` remains inside that owner through raw
L0/L1/L2/L3 dereference, descriptor CAS/BBM, TLBI, and rollback. The canonical
constructor does not release the pin before returning. The execution writer is
acquired before MappingLease, MappingLease before the pin, and explicit release
occurs in the reverse order after the descriptor transaction but before a
future ProcTable identity writer can enter.

Bootstrap and preclaimed group-exit terminal paths use a separately named
unsafe constructor. They must already own a non-revocable terminal/bootstrap
lifecycle boundary and cannot be substituted for ordinary Proc custody. Exact
effect-plan and writer entrypoints that accept the scalar terminal context are
unsafe; safe production transactions retain the pin-owning composite. The one
terminal reclaim snapshot duplicate is explicit and unsafe rather than an
implicit scalar copy.

The private scalar constructor has an exact caller inventory: typed preclaimed
group exit, sealed unpublished-owner rollback under the MappingLease lifecycle,
early single-owner boot mapping, and one `#[cfg(test)]` fixture. Group exit
must prove both ProcTable and MappingLease staged reservations still own the
same nonzero `(leader_pid, root, address_space_incarnation)` with
`LastRootOwner` disposition before releasing the reader pin. A source guard
fixes that inventory and rejects a new generic production origin.

Fresh AArch64 page-table allocation no longer returns reclaim authority as a
Copy `UserPageTables` snapshot. It returns the non-`Clone`, non-`Copy`
`UnpublishedUserPageTablesOwnerV1`, sealed to the exact allocator identities
and generations of all seven L0/L1/L2 pages. `tables(&self)` is observation
only. Initial-image registration moves the owner into invisible Proc custody;
fork and the AArch64 test fixture use a reversible exact Proc tuple staging
whose retained address-update reservation excludes replacement and retirement.
Commit validates the published full PID/root/address revision before consuming
the owner and revalidates MappingLease absence; a pre-existing live root is
rejected instead of being joined. Rollback restores the prior Proc tuple under
the exact identity writer before exact-generation reclaim. Owner loss is
fail-stop. The former
safe raw-`l0_phys` reclaim and hierarchy rediscovery entrypoints are deleted.
The allocation caller inventory is exactly boot, initial-image syscall, fork,
and the `#[cfg(test)]` Linux-path fixture.

The plan also binds a typed live `TCR_EL1` identity. A single pure,
host-testable architecture contract in
`kernel/src/aarch64_mmu_config_contract.rs` is consumed by MMU programming,
AArch64 descriptor decoding, and MappingLease validation; no second handwritten
TCR constant is accepted. V1 supports exactly the complete register value
installed by `mmu::calc_tcr()`, including the TTBR1
half. Every unset semantic bit is required to remain zero; in particular,
`EPD0`, `HPD0`, `TBID0`, `E0PD0`, `TCMA0`, and `DS` cannot drift while the
TTBR0 fields remain superficially equal. The supported TTBR0 regime is
`T0SZ=16`, 4 KiB `TG0`, inner-shareable `SH0`, WB `IRGN0/ORGN0`, 40-bit `IPS`,
and `TBI0=1`. Other register values fail closed rather than being attached to
the fixed four-level decoder. Original VA, canonical VA, and full `TCR_EL1`
identity are all digested. A top byte is removed only after the
bound config proves `TBI0=1`; a mismatch is rejected. Production upper-table
cutover remains caller-zero and returns typed denial until its exact writer and
receipt exist.

Present descriptor memory attributes are also an explicit architecture
whitelist, independently rechecked by MappingLease: a 2 MiB block accepts only
`(AttrIndx=0, SH=InnerShareable, NS=0, nG=0)`; a 4 KiB leaf accepts only
`(0, InnerShareable)`, `(2, InnerShareable)`, or `(1, NonShareable)`, always
with `NS=0` and `nG=0`. An absent-to-unknown tuple and an unknown tuple retained
through an AP-only change are both rejected rather than classified as mapping
or permission generation effects.

MappingLease derives the aggregate effect class and a domain-separated digest
over root/incarnation, requested/canonical range, order, MMU config, hierarchy,
and every before/after field. The armed owner mints a permit only by exact page
index from that reservation; the AArch64 writer consumes it only when
requested/canonical VA, root/range/raw-before/raw-after still match. Existing address-space, teardown, and group-exit
authorities pass no permit and therefore cannot produce a generation-eligible
receipt or bypass their separate PA-reclaim checks.

The same guarded PTE writer embeds that plan in a private-field, non-Copy
`ExactDescriptorMutationReceiptV1` only after the matching store and required
inner-shareable TLBI completion. A generation-eligible receipt additionally
carries the consumed permit's reservation/effect/page binding; a receipt from
the ordinary no-permit path is rejected. MappingLease consumes the opaque
receipt, checks ordered plan equality and strictly increasing TLBI completion
sequence, revalidates the permit binding, and creates a second non-Copy
completion owner. Generation publication consumes only that completion owner;
missing permit, wrong effect, range, order, digest, reservation, or TLBI
identity quarantines the armed reservation. Host tests use an explicit
`#[cfg(test)]` forge helper; it is not compiled as a production receipt origin.

For a 96-byte `BIND` record the Kernel retains one or two page entries in UVA
order:

```text
ExactOutputPageIdentityV1 {
    page_index,
    uva_page_base,
    pa_page_base,
    normalized_permissions,
}
```

The digest includes the page index and cannot coalesce away ordering. A
transient exact MappingLease prevents unmap, remap, permission mutation, root
replacement, PA substitution, and reclaim. Its canonical identity is
`(lease_id, address_space_incarnation, mapping_epoch)`; `mapping_epoch` is not
reused as either page-table mutation generation.

The non-Copy `ExecutionLifecycleBindOutputMappingOwnerV1` binds that lease
identity, both mutation generations, exact UVA/length, ordered page snapshot
and domain-separated digest, full PID/root/address revision, the actual
`ProcExecutionAddressIdentityPinV1`, and eventually one
`PreparedExecutionUserAccessExclusiveV1`. Its constructor acquires the canonical
root writer before the MappingLease mutation guard and Proc pin, observes every
page only under all three owners, and retains those owners through reverse-order
release so field/Drop order cannot invert the lock hierarchy. The low-level
scalar registry constructor is private to the MappingLease module and host
mechanism tests; it is not production authority.

`MappingLeaseExactOutputPageV1` now carries its explicit zero-based
`page_index`. The transient owner materializes a domain-separated canonical
digest over lease ID, address-space incarnation, mapping epoch, both mutation
generations, PID/root/address revision, exact range, page count, and every
ordered page field. Index mismatch is rejected rather than normalized or
coalesced.

Transient output lease creation is valid only while the composite owns the
exact non-Copy Proc execution-address pin for the same full PID, root,
address-space incarnation, and address revision. A registry lookup or copied
identity is not a substitute. A matching transient owner therefore blocks even
a non-last shared-root PID detach until the exact owner is released.

Before the output-effect frontier, explicit release returns `(error, owner)` on
any mismatch and Drop performs an exact mutation-zero rollback. Crossing the
frontier consumes that owner into
`ExecutionLifecycleBindOutputMappingPostEffectOwnerV1`; any later owner loss or
release mismatch changes the registry entry to sticky
`QuarantinedOwnerLost` and fail-stops. A quarantined entry continues to block
virtual mutation, PA reclaim, detach, group exit, and new overlapping leases.

## BIND composition

```text
Unheld
  -> ValidatedAndPrefaulted
  -> AccessGateExclusive
  -> MappingLeaseInstalled
  -> ExactSnapshotBound
  -> InputCopiedAndZeroValidated
  -> EndpointPrefixReserved
  -> OutputCopied
  -> InfalliblePublication
  -> Published
  -> Released
```

Every allocation, input check, snapshot, endpoint/CapSlot/RES reservation, and
fallible copy completes before `InfalliblePublication`. Before `OutputCopied`,
Drop restores the exact endpoint prefix, transient lease, and access gate.
After `OutputCopied`, no allocation, lock acquisition, retry, or other fallible
operation is legal. Unknown owner loss quarantines and fail-stops without
reopening the root. Partially copied bytes are non-authoritative because no
live endpoint slot can reference them.

Gate-owner `Drop` is intentionally fail-stop after first converting an exact
`Reader`, `Writer`, or `Releasing` claim to sticky quarantine. Explicit release
paths return `(error, owner)` instead of panicking while an armed owner would
unwind; callers must handle that owner and must not use panic-based unwrap as a
custody policy.

Until this owner and its BIND publication cutover are source-guarded,
production `BIND` remains mutation-zero `-ENOSYS` and production lifecycle
origin count remains zero. Generic gate internals remain private to the host
mechanism harness and sole AArch64 adapter; the exact
`pub(crate)` facade surface is limited to root registration, usercopy reader,
root writer, and return-claim ownership. A source regression test inventories
symbol kind, visibility, and the exact usercopy, descriptor, generation, and
retirement caller counts instead of assuming caller-zero. The same
guard rejects an exact-effect method on generic `MappingMutationAuthority`, any
permit field/constructor visibility widening, a second permit/binding origin,
or an AArch64 exact writer that omits the opaque permit channel.

Current status is `EntryDispatchCutoverPartial`: all audited EL0 returns and
entries, the boot initial dispatch, normal usercopy, ordinary AArch64
descriptor authority, and Proc retirement now use the execution-access gate.
The exact generation compositor is canonical but remains production caller-zero because
`ExactPhysicalReferenceOwnerV1` has no production transfer origin; consequently
generation-eligible map/remap remains typed unavailable. No acceptance or
release claim follows from these local mechanism changes.

The source inventory rejects case variants and raw `.inst` / `.word` / `.long`
encodings of `ERET`, `ERETAA`, and `ERETAB`, including nonliteral split
expressions. Source scanning is not the terminal authority: every fresh and
cache-hit AArch64 kernel build parses canonical ELF64 program headers and scans
every file-backed `PT_LOAD` byte with `PF_X`, including bytes outside sections
and sectionless images. Malformed, overlapping, unaligned, truncated, or
noncanonical executable program headers fail closed. Section metadata is used
only for the frontier-symbol bijection; raw symbol `name_bytes()` enforce the
reserved prefix, malformed/non-UTF8 names fail closed, same-table duplicates
are rejected, and exact cross-table semantic mirrors alone deduplicate. The
decoded exception-return address set must be exactly the four global four-byte
`STT_FUNC` frontier symbols. The verifier writes an ELF-digest-bound typed
inventory under `<KAGIROI_OUT_DIR>/review/execution-user-access-gate-v1/`.
That artifact is local static build verification only and always carries
`acceptance_eligible=false`, `release_proof=false`, and
`runtime_execution_proof=false`.

## Implementation phases

1. `DisconnectedCore`: fixed gate FSM, per-core claims, exact-page digest,
   Proc-pin-owning transient composite, reserved generation FSM and guard-bound
   typestate, deterministic race tests; no production callsite.
2. `EntryDispatchCutover`: every EL0 trap/return, selected-dispatch frontier,
   boot initial dispatch, normal usercopy, and descriptor generation
   publication use the canonical mechanism; `BIND` is still `-ENOSYS`.
   Trap/return, usercopy, descriptor exclusion, and retirement are connected;
   physical-reference transfer and generation-eligible descriptor publication
   remain open.
3. `BindOwnerCutover`: writer-bound copy and endpoint publication are composed
   atomically; only after negative corpus and live evidence may production
   lifecycle origin count become one.

No V0/V1 dual gate, implicit fallback, prefault-only bind, or compatibility
parser is retained at cutover.

## Required negative corpus

- reader/writer CAS reorder, duplicate/lost nonce, stale generation, wrap;
- stale reader after initial lookup versus unregister/register slot reuse;
- wrong PID/root/address revision/core/topology generation;
- same-root sibling PID and different-root isolation;
- EL0 sync/IRQ/FIQ/SError claim return and nested EL1 non-interference;
- selected-dispatch reservation versus writer in both race orders;
- exception-entry release -> exact writer ->
  `ReturnAdmissionDeferred / WriterActive` -> nonwrapping `G+1` threshold
  (including `G+n` successor observation) -> successful return, plus
  root/incarnation drift, writer-owner loss, and quarantine rejection;
- long-lived reader across two nonwaiting writer rollbacks (`G -> G+2`), then
  an active successor writer classified only after fresh admission;
- post-Open metadata-clear -> core-Empty -> final-nonce gap: reader admitted,
  competing writer rejected, CPU offline and root unregister rejected;
- offline transition with a nonempty claim or pending reservation;
- one-page and two-page ordered snapshots, PA replacement and page reorder;
- wrong page index/digest, every transient digest field, page reorder, wrong
  stored digest, reversible generation rollback, armed owner-loss quarantine,
  and attach/detach/lease admission during a generation reservation;
- absent or forged exact permit binding, wrong descriptor effect/range/order/
  digest/reservation/TLBI receipt, stale receipt replay, sequential/concurrent
  duplicate issue, wrong-index/right-page use, failed bind, and incomplete
  consumption;
- missing AF/PXN, PA-width overflow, reserved descriptor bits, unsupported
  T0SZ/TG0/SH0/IRGN0/ORGN0/IPS, `EPD0` and other full-`TCR_EL1` drift, TBI
  mismatch, MMU-config drift, unsealed/recycled table identity, L3 owner-root
  mismatch, parent-only topology drift, block/table/leaf transition, unsupported
  AttrIndx/shareability/NS/nG tuple, absent-to-unknown descriptor, and
  unknown-retained AP-only drift;
- replacement PA without external physical-reference owner, stale allocation
  generation, owner/PA/length/kind mismatch, unmap without reclaim authority,
  pre-existing MappingLease root at unpublished install, and reclaim before
  publication or after quarantine;
- unmap/remap/mprotect and normalized R/W/X drift;
- normal Kernel usercopy racing the exclusive writer;
- copyin/copyout failure, partial output and prefix rollback;
- post-copyout owner loss quarantine;
- raw usercopy, raw descriptor mutation, legacy prefault bind, and second gate
  registry source mutations;
- nonliteral `asm!`/`global_asm!`/`naked_asm!` templates, including a split
  `concat!("er", "et")` exception return that would evade literal scanning;
- uppercase mnemonic and raw `.inst` / `.word` / `.long` exception returns,
  split raw expressions, missing/duplicate/aliased/wrong-kind frontier symbols,
  overlapping executable sections, and rogue return opcodes in the final ELF;
- serial, screenshot, host-only, timeout, or diagnostic fallback promotion.

## Evidence boundary

Unit and mutation tests prove local mechanism behavior only. Live closure
requires one same-run KLog2/Contract VM episode that binds gate acquire,
snapshot, copyout, endpoint publication or invalidation, run identity, and
artifact digest. This plan, source tests, host logs, and agent self-report are
not acceptance or release proof.

The repository-wide boundary-policy V2 guard is owned by the separate
boundary-policy slice. This local source guard is defense in depth and does not
claim that cross-file caller scanning or release-strict policy has already been
cut over.

```text
initial_process_lifecycle_transport=false
linux_process_lifecycle_production_origin_count=0
product_messaging=false
fresh_backend_response=false
acceptance_eligible=false
release_proof=false
```

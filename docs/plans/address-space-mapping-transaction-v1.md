---
doc_id: PLAN-KAGIROI-ADDRESS-SPACE-MAPPING-TRANSACTION-V1
type: plan
title: Address Space Mapping Transaction V1
status: active
owner:
  - kernel
  - memory
  - architecture
version: v1
source_of_truth: docs/goal.md
applies_to:
  - kernel/src/arch/aarch64/paging.rs
  - kernel/src/memory/arch/aarch64.rs
  - kernel/src/arch/aarch64/syscall/**
  - kernel/src/memory/descriptor_mapping.rs
related_tests:
  - kernel/src/arch/aarch64/paging.rs
  - kernel/src/arch/aarch64/syscall/entry_resume_alloc_handoff.rs
  - kernel/src/memory/arch/aarch64.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-address-space-mapping-transaction-v1
  ci_job: pending-build-flight-broker-gates
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
---

# Address Space Mapping Transaction V1

## Problem

AArch64 address-space updates historically crossed descriptor writes,
`ProcMem` receipts, allocator returns, RES/capability revalidation, and TLB
invalidation as independent best-effort steps.  A failed corrective write or
unmap could therefore be followed by frame/RES release, and a caller could
receive an ordinary error after a possible page-table effect.  That is an
authority-loss bug, not a retryable allocation failure.

The same defect shape appears in `SYS_EXO_ALLOC_AND_MAP`, external-page
replacement, anonymous mapping cleanup, `brk`, page-fault installation, and
fork cloning.  These paths must share one mechanism instead of growing local
`let _ = write/unmap/free` repairs.

## Kernel contract

`AddressSpaceMappingTransactionV1` is a move-only descriptor owner for one
exact address space. It retains, until descriptor commit or terminal
quarantine:

- a borrow of `ExactPageTableMutationAuthorityV1`, which itself retains the
  MappingLease mutation guard, pinned page-table identity, immutable mutation
  context, PID, and root;
- a bounded journal of original 4 KiB leaf and 2 MiB block descriptors;
- every prepared or published user-high L3 table owner;
- the exact applied frontier and last typed shootdown sequence;
- the obligation to perform a TLB invalidation before any descriptor result is
  committed.

It intentionally does not own `ProcMem`, allocator objects, or RES
publication custody. Composed callers retain those independent move-only
owners: a cloned/staged `ProcMemRecord`, `PendingUserPageAllocationsV1` or
`PendingUserBlockAllocationV1`, and (where applicable) an exact RES
publication custodian. The descriptor transaction is declared after fresh
allocator custody so Rust drop order rolls descriptors back before any exact
frame return. Staged `ProcMem` is published only after descriptor `apply()`;
the assignment is infallible, then descriptor custody and allocator/RES
custody are committed in that order.

Lock order is fixed:

```text
MappingLease -> execution-address/page-table pin -> RES pins -> CAP_TABLES
```

No `ProcTable` lookup or MappingLease acquisition is permitted after RES or
capability custody begins.

## State machine

```text
PreparedMutationZero
  -> UpperTablesPublished
  -> DescriptorFrontier
  -> DescriptorsAppliedRollbackRetained
  -> DescriptorCustodyCommitted

PreparedMutationZero -> AbortedMutationZero
UpperTablesPublished -> FullyRolledBack -> AbortedMutationZero
DescriptorFrontier -> FullyRolledBack -> AbortedMutationZero
any ambiguous descriptor outcome -> QuarantinedFailStop
```

The composed caller interleaves only an infallible publication/suffix after
`apply()` has completed while rollback custody is still live:

```text
DescriptorsAppliedRollbackRetained
  -> ProcMemImagePublished
  -> DescriptorCustodyCommitted
  -> AllocatorOrRESCustodyCommitted
```

All allocation, journal capacity, receipt capacity, descriptor inventory,
allocator identity, RES witness, permission, root, and capability checks happen
in `PreparedMutationZero`.  An ordinary `Err` is legal only from that state or
after every changed descriptor and receipt is proven restored.

Missing user-high L3 creation is split into move-only custody.  Preparation
reserves and zeroes an exact generation-tagged pool slot without publishing an
L2 descriptor.  Publish is one exact atomic `0 -> table` transition and returns
`PublishedUserHiL3TableV1`; abort removes that exact still-empty descriptor,
completes an inner-shareable TLB shootdown, and only then returns the same slot
generation.  A leaf failure after L3 publish therefore has an exact rollback
edge.  Descriptor drift, a non-empty rollback table, generation mismatch, or
slot-return rejection is an unknown outcome and enters
`QuarantinedFailStop` without releasing allocator/RES custody.

## Completeness and invalidation

Descriptor commit is complete only when:

1. every observed descriptor equals its journaled expected predecessor;
2. every replacement descriptor is installed;
3. every changed descriptor carries a monotonic typed completion receipt after
   its store. The general transaction and all rollback paths broadcast
   `DSB ISHST -> TLBI VMALLE1IS -> DSB ISH -> ISB` and finish with a
   transaction-wide broadcast;
4. a demand fault installing exactly one previously absent, non-executable
   4 KiB leaf in an existing L3 uses `VAAE1IS` for its canonical VA and
   all ASIDs, with the same barriers. Its receipt binds that VA and the
   exact predecessor and successor. If the fault published a new L3, the
   leaf writer uses the full broadcast. In both cases that completed leaf
   store is the final descriptor effect. Publishing the software receipt
   and releasing the upper-table owner cannot write another descriptor;
5. every published upper-table owner is committed only after that final
   completion. The single-fault path returns no root-wide completion token.

The composed mapping operation is complete only after its staged `ProcMem`
image has replaced the prior image and every fresh/displaced allocator or RES
custodian has been committed or returned by exact identity. External borrowed
resources are recorded but are never returned by the descriptor transaction.

`ProcMemRecord` is not `Clone`: every transaction builds its complete next
image through fallible `try_reserve_exact`/copy operations before `apply()`.
VMA splitting, file-overlap removal, heap counters, page receipts, and
unreferenced-block inventories therefore cannot allocate after the first
descriptor effect. The suffix is limited to record swap, transaction commit,
and already-armed owner commits.

## External mapping dependency custody

Every capability-backed external leaf has one persistent registry entry keyed
by `(ResId, exact ResAuthoritySnapshotV1 incarnation, canonical ProcMem PID,
VA)`. The entry owns a long-lived `ResDependencyPinV1`; a `ProcMem` receipt
without that exact registry custody is invalid. Map and fork acquire all new
pins and cumulative registry capacity before descriptor effects. Unmap keeps
the old pins live until the descriptor transaction has returned a typed
inner-shareable TLBI completion, then removes them in an allocation-free
commit suffix.

Shared allocator pages such as Linux SHM do not use a witnessless raw-PA
adapter. They carry the exact `AllocationIdentityV1` of the source page pool;
the removed `replace_with_external_pages` surface cannot be restored.

Group exit binds the complete per-resource dependency count and exact
generation/key/expiry/incarnation into the RES reservation. Last-root teardown
releases target mapping pins only after descriptor detach and TLBI, before the
RES terminal write. Shared-root survival keeps the pins, moves canonical PID
keys, and, for an exact owner transfer, rebinds both pin and `ProcMem` receipt
to the successor while the RES slot is still locked. A foreign dependency on
a resource selected for release or transfer makes preflight fail closed.

The former individual shared-member release is not a resource-transfer path.
It is retained only as the explicitly named
`release_shared_root_member_without_backing_resource_transfer` mechanism and
rejects any persistent mapping dependency or resource-bearing receipt before
changing `ProcMem`. Resource-backed shared roots must use the composed
group-exit transaction; no compatibility fallback may re-key only the PID and
leave RES authority behind. The same boundary applies to the narrow
`teardown_last_root_owner_without_backing_resources` path: it cannot drop a
pin after TLBI and perform an owner-only RES release. Any resource-bearing
last root must also use composed group exit.

Rollback is complete only when every changed descriptor equals its original
journal value, every newly published empty L3 has been exactly detached and
returned, the composed caller has left the prior `ProcMem` image authoritative,
and the inner-shareable broadcast invalidation has completed. A local-only
`TLBI VMALLE1` is not a commit or allocator-return boundary.  A failed
corrective write, unmap, exact allocator
return, authority revalidation after the frontier, or unexpected predecessor
enters sticky quarantine and fail-stops while the composed stack retains all
remaining custody.

Last-root teardown uses the sibling move-only
`AddressSpaceTeardownDescriptorTransactionV1` because
`AddressSpaceTeardownGuard` is stronger than ordinary mapping authority. It
uses the same exact 4 KiB/2 MiB descriptor operations and typed shootdowns,
rolls back on mutation-zero failure, and commits only after page-table reclaim
has succeeded. Any post-effect ambiguity fail-stops before allocator return.
Page-table reclamation is itself prepared as move-only
`PreparedPageTableReclaimV1` before descriptor effects. It binds exact leaf and
low-block inventories plus all fallible allocator-return capacity; after
descriptor apply, only its infallible commit is callable.

Parked TTBR0 rollback restores a predecessor only after full raw TTBR0
readback, transition identity, and typed inner-shareable completion all match
the exact parked state. Initial-install or rollback drift sets sticky
quarantine and fail-stops without issuing a blind corrective TTBR0 write.

## Exokernel boundary

The Kernel transaction knows page-table protection, resource identity,
allocator provenance, isolation, and bounded commit mechanics only.  VMA
selection, Linux `mmap`/`brk`/fork policy, external object semantics, retry
policy, and service role remain in the libOS/personality layer.

## Negative corpus

- wrong root, stale page-table pin, wrong PID generation, and range outside the
  MappingLease are mutation-zero;
- duplicate VA, aliased owned frame, wrong allocator identity, stale RES
  witness, and receipt/descriptor disagreement are mutation-zero;
- unexpected leaf or block predecessor after the frontier fail-stops;
- corrective descriptor write failure fail-stops and retains all frames/RES;
- no fallible receipt publication is permitted after a descriptor effect;
- exact allocator return failure after commit fail-stops;
- local-only TLB invalidation, missing completion receipt, non-monotonic
  shootdown sequence, and `VMALLE1IS` completion before the descriptor store
  are rejected;
- Parked TTBR0 install and restore consume the same typed inner-shareable
  completion primitive while retaining their per-core transition sequence;
- dropping a Parked TTBR0 rollback owner after restore failure fail-stops;
- exact allocator generation prevents a stale or duplicate second return;
- fork clone registration failure restores the child descriptor before any
  owned frame return, otherwise fail-stops;
- 2 MiB clone registration failure restores the exact original block before
  allocator return, otherwise fail-stops;
- source guards reject ignored descriptor mutation and allocator return results
  in production mapping cleanup.
- multi-page registry publication proves cumulative spare capacity; no
  `reserve`, pin acquisition, or other fallible work exists in the post-TLBI
  registry commit suffix;
- missing, duplicate, wrong-PID/VA, stale-incarnation, wrong-digest-equivalent,
  or early-dropped external RES custody is rejected;
- group-exit dependency counts must match both the armed pre-state and the
  terminal post-TLBI state; release with a remaining pin is fail-stop;
- individual shared-member release rejects resource-backed mappings instead
  of partially transferring registry keys;
- IRQ ring pages use typed allocation identities and exact reverse-order return;
  raw PA allocation/free and duplicate return are rejected;
- the old current-address-space `map_user_block_2m`, `unmap_user_block_2m`,
  `map_user_range_2m`, raw descriptor-writer, legacy L3-ensure, and no-flush
  production roots are absent; bootstrap mapping uses the exact guarded path.
- repo-wide boundary policy rejects raw AArch64 descriptor writers in
  production and exact descriptor primitives outside
  `AddressSpaceMappingTransactionV1` or
  `AddressSpaceTeardownDescriptorTransactionV1`.
- retired syscall 508 and unsuffixed `SYS_EXO_CREATE_ENV` handler/wrapper
  surfaces remain absent; current V2/V3 delivery endpoints are distinct.

## Evidence boundary

Unit and source-contract tests prove transaction mechanics only.  Serial text,
screenshot, host output, and agent self-report are diagnostic and are never
acceptance evidence.  A live closure requires a same-run KLog2/Contract VM
artifact carrying transaction identity, exact address-space generation,
descriptor/receipt counts, TLB completion, allocator-return count, and any
terminal quarantine.  This plan and its local tests are not release proof.

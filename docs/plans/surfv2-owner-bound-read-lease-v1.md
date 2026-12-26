---
doc_id: PLAN-SURFV2-OWNER-BOUND-READ-LEASE-V1-2026-07-20
type: plan
title: SurfV2 Owner-Bound Read Lease V1
status: planned
owner:
  - architecture
  - displayos
  - proof
version: 2026-07-20
source_of_truth: docs/goal.md
applies_to:
  - libraryOS/displayos/src/ui/**
  - libraryOS/displayos/src/trace/klog2.rs
  - docs/goal.md
related_tests:
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-surfv2-owner-bound-read-lease-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# SurfV2 Owner-Bound Read Lease V1

Kernel change required: false

## Problem

The compositor's legacy `UploadLayer`, `ExternalSurfaceRef`, `SurfV2Ctx`, and
`BackBuf` views carry Copy raw pointers and dimensions. They do not carry the
mapping owner, mapping generation, or a lifetime-bound readable slice. They
therefore cannot authorize a pixel-derived frame digest without inventing
provenance or rebuilding a slice from an unowned address.

The raw-pointer digest API is retired. `draw_pipeline` now fails closed instead
of publishing a pixel-derived digest from those legacy views.

There is deliberately no public `SurfaceDigestReadLeaseV1` constructor or
caller-attested substitute while this plan remains `planned`. A shader-pipeline
descriptor hash proves descriptor identity, not rendered pixels. The former
guest-frame source `5` class has been deleted; literal source value `5` is now
unknown and negative-only. A CPU framebuffer digest proves only the framebuffer
path and cannot be relabelled as Vulkan output. Neither is eligible to bridge
the missing SurfV2 ownership contract.

Until DisplayOS owns and issues
`kagiroi.displayos.surfv2.mapping_read_receipt.v1`, the QEMU frame verifier
reports Vulkan source `3` and `4` with `acceptance_eligible=false`,
`same_run_binding=false`, `source_authority=missing`, and an absent owner
receipt. The canonical candidate input is
`runtime/surfv2-mapping-read-receipt-v1.json`. The candidate loads that file
independently, computes its actual SHA-256, includes it in the source-artifact
set, and validates schema, DisplayOS authority/producer, exact
run/event-chain/frame/surface identity, non-zero mapping and surface
generations, checked readable range, frame/payload binding, invalidation state,
and producer/consumer receipts. Offsets, lengths, and strides must be aligned
for `u32` reads in addition to satisfying checked range arithmetic. The
similarly named boolean and digest in the frame JSON are diagnostic references
only; they cannot establish the receipt.

The production issuer and transport do not exist yet, so the consumer's
`MAPPING_READ_RECEIPT_CONTRACT_ACTIVE` gate remains false. A field-complete
handwritten receipt therefore cannot make `CandidateFacts` valid, cannot make
Vulkan source `3` or `4` acceptance-eligible, and cannot emit a runtime proof.
The gate must not be enabled merely because a JSON fixture passes field
validation. Activation requires the private owner-controlled issuer, its
producer/consumer receipt transport, and the negative corpus in this plan.

The framebuffer-only async diagnostic follows the same ownership posture: its
move-only digest value is carried inside the exact virtio control-queue
transaction, can be consumed once only after the bound terminal response, and
is unreachable after indeterminate or invalidated completion. There is no
process-global pending-digest slot that a later present can reuse.

## Replacement Contract

`surfv2.mapping_read_lease.v1` is owned entirely by DisplayOS. It must provide a
non-Copy read guard that:

- holds the exact SurfV2 registry/mapping owner for the full borrow lifetime;
- binds `win_id`, mapping identity, non-zero mapping generation, non-zero
  surface generation, mapped pixel length, surface offset, stride, width, and
  height;
- exposes a borrowed `&[u32]` only after checked range and generation equality;
- invalidates before unmap, remap, resize, depth/front-buffer replacement, or
  registry-slot reuse;
- rejects `ExternalSurfaceRef` and other raw-pointer-only surfaces until their
  capability-backed mapping owner is imported into the same contract;
- never uses a raw pointer, screenshot, serial marker, or caller assertion as
  acceptance authority.

The guard itself, not a compositor caller, must issue the private digest input.
No API may accept a caller-supplied slice, address, mapping generation, or
surface generation and then treat those attestations as ownership proof.

The Kernel remains limited to mapping/capability protection mechanism. Mapping
selection, surface generations, frame policy, and digest policy stay in
DisplayOS.

## Replacement Artifact Path

The eventual structured artifact is
`kagiroi.displayos.surfv2.mapping_read_receipt.v1`. It must bind the same run,
surface/mapping identities and generations, exact readable range, frame
identity, payload digest, invalidation state, and producer/consumer receipt.
Its canonical path is `runtime/surfv2-mapping-read-receipt-v1.json`; its actual
file digest participates in the runtime proof's `source_artifact_set_digest`.
Until the owner-controlled issuer exists and the strict consumer verifies the
artifact, the contract gate remains inactive, the artifact cannot contribute
to acceptance, and `release_proof=false` remains mandatory.

The receipt's ordered `event_refs` are exactly
`SurfV2MappingReadLeaseIssued` then `SurfV2MappingReadLeaseConsumed`, with
contiguous sequences `1, 2`. Each event-ref digest is recomputed from the exact
transaction id, event name, and sequence; `source_event_chain_digest` is then
recomputed over those ordered refs. Reordering, duplication, gaps, extra refs,
or caller-supplied digest strings are invalid.

All canonical receipt digests use a fixed domain string and fixed field order.
Each UTF-8 field label and value is prefixed by its big-endian `u64` byte
length; integers use canonical decimal text and booleans use `true`/`false`.
This removes JSON object order, whitespace, and ambiguous concatenation from
the digest contract.

`receipt_binding_digest` is a domain-separated canonical digest over authority,
producer, same-run id, the recomputed event-chain digest, transaction id,
run/frame/surface ids, mapping id,
mapping and surface generations, the complete readable range, frame and payload
digests, and `invalidated=false`. Producer and consumer receipts use distinct
fixed identities and separate canonical digest domains. Both bind the same
transaction and top-level receipt digest; their cursor and sequence are exactly
`1 -> 2`, and the consumer binds the recomputed producer digest as its previous
digest. Duplicate cursor/sequence, wrong identity or transaction, chain gaps,
and replaying either receipt are invalid. A real activation also requires the
owner and consumer to persist their cursor/transaction replay ledger; the
current inactive contract does not claim cross-run replay authority.

Runtime-proof publication uses a single-writer `create_new` lock and a unique
pending filename derived from same-run identity, source-artifact-set digest,
process identity, time, and a monotonic sequence. Before publication, the
candidate rereads the pending bytes and revalidates the schema, `same_run_id`,
`source_artifact_set_digest`, and publication transaction id. Publication uses
a same-directory `hard_link(pending, destination)` no-replace operation, never
an `exists()+rename` check. It then rereads the destination and repeats exact
byte and identity verification before unlinking the pending name. If another
writer creates the destination immediately before publication, the link fails
atomically, the existing bytes remain untouched, and the pending file is
removed. A concurrent publisher is rejected before existing output is
invalidated; fixed shared `.pending` publication is not an allowed
compatibility path.

## Acceptance Migration

1. Replace Copy SurfV2 raw-pointer custody with one non-Copy registry owner and
   generation counter.
2. Add a guard-returning API that keeps the owner locked or otherwise pinned
   for the complete digest read.
3. Let that guard issue a private, non-constructible digest input bound to its
   exact readable range and generations.
4. Add the private structured-receipt issuer and producer/consumer transport;
   do not expose a caller-constructible receipt factory.
5. Add strict verifier coverage for the canonical file digest, every identity
   and range field, invalidation, receipt binding, and handwritten artifacts.
6. Enable `MAPPING_READ_RECEIPT_CONTRACT_ACTIVE` and pixel-derived digest
   publication only in the same reviewed cutover that lands that issuer.
7. Delete the fail-closed comment and any now-unreachable raw surface digest
   plumbing after callers are zero.

## Tests

- while no owner-issued guard exists, every raw-pointer/caller-attested path is
  negative-only and digest publication remains fail-closed;
- after the owner-issued guard exists, positive exact-range borrow and digest;
- zero/wrong generation rejection;
- offset/stride/height overflow and end-of-mapping rejection;
- resize, remap, slot reuse, front-buffer change, and unmap invalidation;
- concurrent digest versus invalidation cannot expose an unowned slice;
- Copy/raw-pointer-only external surface rejection;
- stale guard and duplicate receipt rejection;
- missing canonical receipt despite a positive frame-side boolean;
- wrong schema, actual file digest, authority, producer, run/event-chain,
  frame/surface identity, mapping/surface generation, checked range,
  frame/payload binding, or producer/consumer receipt rejection;
- reordered, duplicate, gapped, or replayed event/receipt chains; wrong
  producer/consumer identity, transaction, cursor, or sequence rejection;
- offset `1`, stride `258`, and unaligned length rejection after all canonical
  receipt digests are recomputed, proving alignment is independently enforced;
- canonical Vulkan source `3` and `4` remain blocked while the real issuer is
  unavailable, even with a field-complete handwritten JSON artifact;
- concurrent runtime-proof publishers cannot share or overwrite a fixed
  pending file, and destination injection immediately before no-replace publish
  preserves existing bytes and leaves no orphan pending file;
- diagnostic fallback cannot change acceptance or release verdicts.

## Removal Condition

This plan is complete only when the owner-bound path is behaviorally tested,
the strict artifact verifier is green, all raw-pointer digest callers are zero,
and the fail-closed deletion in `draw_pipeline` is replaced by the canonical
guard. Until then, framebuffer source `2` remains framebuffer-only and literal
source value `5` remains unknown and negative-only. A source substring test
alone is not completion evidence.

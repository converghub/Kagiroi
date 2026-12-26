---
doc_id: PLAN-DMA-REGISTRATION-LIFECYCLE-V1-2026-07-19
type: plan
title: DMA registration lifecycle V1
status: active
owner:
  - architecture
  - kernel
  - libos
  - iommu
version: 2026-07-19
source_of_truth: docs/goal.md
applies_to:
  - kernel/src/iommu/dma.rs
  - libraryOS/common/src/dma.rs
  - libraryOS/common/src/initial_image_registration.rs
  - docs/goal.md
related_tests:
  - kernel/src/iommu/dma.rs
  - libraryOS/common/src/dma.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-dma-registration-lifecycle-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# DMA registration lifecycle V1

## Closed in the current slice

- `DmaManager::unregister_region(id)` is the only normal close path.
- It prevalidates exact arena custody, calls `SYS_EXO_REVOKE`, and removes the
  local region only after Kernel exact unmap, DMA-row removal, dependency
  release, and capability revocation succeed.
- A revoke error preserves the region, capability, and role lease under the
  same manager. It is never reported as success and never returns the role.
- Success returns the role to the arena. Copied capability tokens may remain in
  caller memory, but Kernel revocation makes them unauthenticatable.

## Device-quiescence prerequisite

`DmaManager::unregister_region` may be called by a device runtime only after a
transport-specific, readback-verified stop receipt proves that the device can
no longer access the region. One generic boolean queue-ready API must not hide
different transport rules. The PCI requirement is defined by
[Virtio 1.2 section 4.1.4.3.2](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html):

- Virtio PCI: write `device_status=0`, wait for exact zero readback, then read
  `queue_enable=0`. A PCI driver never writes zero to `queue_enable`.
- Virtio MMIO: write `QueueReady=0` and read zero back before reset/cleanup.
- A queue with an avail publication but no matching used receipt is
  `Indeterminate`; reset/readback is mandatory and the descriptor/DMA buffer
  cannot be reused first.

Every completed prefix (queue observation, interrupt mask/unbind, device
reset, DMA unregister, mapping close) remains in a move-only close ledger. A
later failure transfers the ledger and all remaining authority to quarantine;
it does not reconstruct authority from scalar MMIO snapshots or peer-mutable
shared memory.

External data buffers must likewise be covered by a request- and
generation-bound attachment lease with exact detach. Until that contract
exists, libOS services use the Kernel-validated bounce/copy path and do not
cache `res_id`-only attachments.

## Remaining lifecycle debt

`Drop` does not issue an implicit syscall because it cannot report or recover a
quarantined/unmap failure. Dropping an unclosed manager therefore leaves the
Kernel registration for process teardown and permanently retires the local
role. This is an explicit abandoned-registration quarantine, not unregister
success.

Removal condition for that quarantine behavior:

1. every service teardown path owns and calls `unregister_region` for each
   region, or process teardown exposes an equivalent exact structured receipt;
2. KLog2 carries a digest-bound `DmaRegionRevoked` or
   `DmaRegionQuarantined` event with owner PID, resource generation, and final
   IOMMU disposition;
3. Contract VM rejects missing, duplicate, wrong-owner, stale-generation, and
   quarantine-as-success transitions;
4. tests cover success, unmap quarantine, release failure, duplicate close,
   copied-token rejection, and process-exit cleanup.
5. every Virtio service has negative tests that reject PCI `queue_enable=0`
   writes, wrong used identity/length/generation, notification unknown outcome,
   and DMA retirement before device reset readback.

## State machine

`Leased -> Registered -> ClosePrepared -> Revoked -> RoleAvailable` is the only
success path. `ClosePrepared -> Quarantined` retains Kernel custody and local
manager ownership. `Registered -> DroppedUnclosed` is diagnostic debt and is
not acceptance eligible.

The replacement artifact path is KLog2 plus a Contract VM verdict. Serial text,
screenshots, host-only output, and agent self-report cannot close this debt.

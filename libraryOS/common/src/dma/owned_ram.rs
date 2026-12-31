//! Process-lifetime ownership of exact StorageOS or GPU contiguous RAM.
//!
//! Custody is installed in the corresponding retained DMA arena before syscall 636.
//! Failed/partial observations stay there permanently and cannot mint a lease
//! or invoke the allocator again. A normal DMA close returns the role lease to
//! this same bounded pool; it does not claim physical RAM reclamation. Kernel
//! group retirement owns final resource/backing teardown and must retain it
//! when DMA or mapping dependencies cannot be quiesced.

use super::*;
use abi::capability::{ClaimDispositionV1, ClaimReceiptV1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreparationStateV1 {
    Reserved,
    Allocating,
    Observing,
    Ready,
    Failed(DmaArenaError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OwnedRamPlanV1 {
    StorageQueue(StorageQueueLayoutV1),
    GpuBacking(GpuDmaBackingLayoutV1),
}
impl OwnedRamPlanV1 {
    fn owner(self) -> u32 {
        match self {
            Self::StorageQueue(_) => crate::spawn_policy::STORAGEOS_PID,
            Self::GpuBacking(_) => crate::spawn_policy::DISPLAYOS_PID,
        }
    }
    fn role(self) -> DmaCapabilityRoleV1 {
        match self {
            Self::StorageQueue(layout) => layout.role(),
            Self::GpuBacking(_) => DmaCapabilityRoleV1::GpuDeviceBacking,
        }
    }
    fn pages(self) -> usize {
        match self {
            Self::StorageQueue(layout) => layout.pages(),
            Self::GpuBacking(layout) => layout.total_pages(),
        }
    }
    fn permits_capacity_fallback(self) -> bool {
        matches!(
            self,
            Self::StorageQueue(
                StorageQueueLayoutV1::BulkBuildVolume | StorageQueueLayoutV1::PackageStore
            )
        )
    }
    fn valid(self) -> bool {
        match self {
            Self::StorageQueue(_) => true,
            Self::GpuBacking(layout) => {
                let (width, height, stride) = layout.dimensions();
                GpuDmaBackingLayoutV1::with_resource_pages(
                    width,
                    height,
                    stride,
                    layout.resource_pages(),
                ) == Some(layout)
            }
        }
    }
}

pub(super) struct OwnedRamPreparationV1 {
    state: PreparationStateV1,
    plan: OwnedRamPlanV1,
    allocation_result: Option<isize>,
    first_resource: Option<u32>,
    // Keep even malformed output for reconciliation. An invalid receipt must
    // not erase a potentially acquired token or authorize a numeric-id revoke.
    receipts: Vec<ClaimReceiptV1>,
    observation_results: Vec<Option<isize>>,
    observed: usize,
}

impl OwnedRamPreparationV1 {
    pub(super) fn is_ready(&self) -> bool {
        self.state == PreparationStateV1::Ready
    }
}

fn reserve_owned_arena(
    owner_pid: u32,
    plan: OwnedRamPlanV1,
) -> core::result::Result<DmaCapabilityArena, DmaArenaError> {
    if owner_pid != plan.owner() {
        return Err(DmaArenaError::PermissionDenied);
    }
    if !plan.valid() {
        return Err(DmaArenaError::InvalidPartition);
    }
    let page_count = plan.pages();
    let mut receipts = Vec::new();
    let mut observation_results = Vec::new();
    receipts
        .try_reserve_exact(page_count)
        .map_err(|_| DmaArenaError::AllocationFailed)?;
    observation_results
        .try_reserve_exact(page_count)
        .map_err(|_| DmaArenaError::AllocationFailed)?;
    receipts.resize(page_count, ClaimReceiptV1::default());
    observation_results.resize(page_count, None);
    let mut caps = Vec::new();
    caps.try_reserve_exact(page_count)
        .map_err(|_| DmaArenaError::AllocationFailed)?;
    let mut roles = Vec::new();
    roles
        .try_reserve_exact(1)
        .map_err(|_| DmaArenaError::AllocationFailed)?;
    roles.push(RoleSlot {
        role: plan.role(),
        generation: 1,
        caps,
        active_lease: None,
        active_parts: 0,
        quarantined_parts: 0,
        retired: false,
    });
    // Every allocation below precedes the RAM effect, including the shared
    // owner and receipt storage. Post-syscall pushes fit reserved capacity.
    Ok(DmaCapabilityArena {
        inner: Arc::new(spin::Mutex::new(DmaArenaInner {
            provenance: ArenaProvenance::CallerOwnedRam { owner_pid, plan },
            roles,
            next_lease_id: 1,
            owned_ram: Some(OwnedRamPreparationV1 {
                state: PreparationStateV1::Reserved,
                plan,
                allocation_result: None,
                first_resource: None,
                receipts,
                observation_results,
                observed: 0,
            }),
        })),
    })
}

fn fail_preparation(arena: &DmaCapabilityArena, error: DmaArenaError) -> DmaArenaError {
    let mut inner = arena.inner.lock();
    if let Some(ram) = inner.owned_ram.as_mut() {
        ram.state = PreparationStateV1::Failed(error);
    }
    error
}

fn prepare_owned_ram_with(
    arena: &DmaCapabilityArena,
    allocate: impl FnOnce(usize) -> isize,
    mut observe: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
) -> core::result::Result<(), DmaArenaError> {
    let plan = {
        let mut inner = arena.inner.lock();
        let ram = inner.owned_ram.as_mut().ok_or(DmaArenaError::WrongArena)?;
        if ram.state != PreparationStateV1::Reserved {
            return Err(DmaArenaError::RamPreparationIncomplete);
        }
        ram.state = PreparationStateV1::Allocating;
        ram.plan
    };
    let page_count = plan.pages();
    // Neither the global arena lock nor its inner lock crosses a syscall.
    // A concurrent caller observes incomplete preparation and fails closed.
    let result = allocate(page_count);
    arena
        .inner
        .lock()
        .owned_ram
        .as_mut()
        .unwrap()
        .allocation_result = Some(result);
    let first = u32::try_from(result).ok().filter(|first| {
        *first != 0
            && ResId::new(*first).ty() == 0
            && first
                .checked_add((page_count - 1) as u32)
                .is_some_and(|last| ResId::new(last).ty() == 0)
    });
    let Some(first) = first else {
        // These all-or-nothing allocation errors precede the first page cap.
        // Preserve every ambiguous result for ordinary reconciliation.
        let reason = if plan.permits_capacity_fallback()
            && (result == -abi::errno::EBUSY
                || result == -abi::errno::ENOMEM
                || result == -abi::errno::ENOSPC)
        {
            DmaArenaError::QueueCapacityUnavailable
        } else {
            DmaArenaError::AllocationFailed
        };
        return Err(fail_preparation(arena, reason));
    };
    {
        let mut inner = arena.inner.lock();
        let ram = inner.owned_ram.as_mut().unwrap();
        ram.first_resource = Some(first);
        ram.state = PreparationStateV1::Observing;
    }
    let rights = abi::syscall::EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1;
    for ordinal in 0..page_count {
        let resource = first + ordinal as u32;
        let mut receipt = ClaimReceiptV1::default();
        let result = observe(resource, rights, &mut receipt);
        {
            let mut inner = arena.inner.lock();
            let ram = inner.owned_ram.as_mut().unwrap();
            ram.receipts[ordinal] = receipt;
            ram.observation_results[ordinal] = Some(result);
            ram.observed = ordinal + 1;
        }
        if result != 0
            || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || receipt.capability.res_id != resource
            || receipt.capability.rights != rights
        {
            return Err(fail_preparation(
                arena,
                DmaArenaError::RamClaimObservationInvalid,
            ));
        }
        // Exact claim observation is not fresh-claim ownership. Allocation
        // custody was acquired by this process before any receipt was read.
        arena.inner.lock().roles[0].caps.push(receipt.capability);
    }
    arena.inner.lock().owned_ram.as_mut().unwrap().state = PreparationStateV1::Ready;
    Ok(())
}

fn lease_owned_with(
    global: &spin::Mutex<Option<DmaCapabilityArena>>,
    owner_pid: u32,
    plan: OwnedRamPlanV1,
    allocate: impl FnOnce(usize) -> isize,
    observe: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    if owner_pid != plan.owner() {
        return Err(DmaArenaError::PermissionDenied);
    }
    if !plan.valid() {
        return Err(DmaArenaError::InvalidPartition);
    }
    let (arena, is_new) = {
        let mut guard = global.lock();
        let is_new = guard.is_none();
        if is_new {
            let candidate = reserve_owned_arena(owner_pid, plan).map_err(|error| {
                if plan.permits_capacity_fallback() && error == DmaArenaError::AllocationFailed {
                    DmaArenaError::QueueCapacityUnavailable
                } else {
                    error
                }
            })?;
            *guard = Some(candidate);
        }
        let arena = guard.as_ref().unwrap();
        if arena.provenance() != (ArenaProvenance::CallerOwnedRam { owner_pid, plan }) {
            return Err(DmaArenaError::StaleProvenance);
        }
        (
            DmaCapabilityArena {
                inner: Arc::clone(&arena.inner),
            },
            is_new,
        )
    };
    if is_new {
        if let Err(error) = prepare_owned_ram_with(&arena, allocate, observe) {
            if error == DmaArenaError::QueueCapacityUnavailable {
                let mut published = global.lock();
                if published
                    .as_ref()
                    .is_some_and(|slot| Arc::ptr_eq(&slot.inner, &arena.inner))
                {
                    *published = None;
                }
            }
            return Err(error);
        }
    }
    arena.lease(plan.role())
}

#[cfg(test)]
fn lease_owned_storage_with(
    global: &spin::Mutex<Option<DmaCapabilityArena>>,
    owner_pid: u32,
    allocate: impl FnOnce(usize) -> isize,
    observe: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    lease_owned_with(
        global,
        owner_pid,
        OwnedRamPlanV1::StorageQueue(StorageQueueLayoutV1::Standard),
        allocate,
        observe,
    )
}

static GPU_BACKING_ARENA: spin::Mutex<Option<DmaCapabilityArena>> = spin::Mutex::new(None);

pub(super) fn lease_gpu_backing_ram(
    layout: GpuDmaBackingLayoutV1,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    let owner =
        kagiroi_rt::process::getpid().map_err(|_| DmaArenaError::CallerIdentityUnavailable)?;
    lease_owned_with(
        &GPU_BACKING_ARENA,
        owner,
        OwnedRamPlanV1::GpuBacking(layout),
        |count| unsafe {
            crate::raw_syscall3(abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1, count, 0, 0)
        },
        |resource, rights, receipt| unsafe {
            crate::raw_syscall3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                receipt as *mut ClaimReceiptV1 as usize,
            )
        },
    )
}

// The existing public role-lease entry selects this origin from current
// BootInfo. This private supplier does not establish guest freshness.
pub(super) fn lease_storage_queue_ram(
    layout: StorageQueueLayoutV1,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    let owner =
        kagiroi_rt::process::getpid().map_err(|_| DmaArenaError::CallerIdentityUnavailable)?;
    lease_owned_with(
        &BOOT_DMA_ARENA,
        owner,
        OwnedRamPlanV1::StorageQueue(layout),
        |count| unsafe {
            crate::raw_syscall3(abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1, count, 0, 0)
        },
        |resource, rights, receipt| unsafe {
            crate::raw_syscall3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                receipt as *mut ClaimReceiptV1 as usize,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    const OWNER: u32 = crate::spawn_policy::STORAGEOS_PID;
    const FIRST: u32 = 0x1200;

    #[test]
    fn build_queue_observes_every_owned_page_and_cannot_relabel_another_lease() {
        let global = spin::Mutex::new(None);
        let plan = OwnedRamPlanV1::StorageQueue(StorageQueueLayoutV1::BuildVolume);
        let mut observed = 0;
        let mut lease = lease_owned_with(
            &global,
            OWNER,
            plan,
            |count| {
                assert_eq!(count, STORAGE_BUILD_QUEUE_PAGES_V1);
                FIRST as isize
            },
            |resource, rights, receipt| {
                assert_eq!(resource, FIRST + observed);
                observed += 1;
                exact_observation(resource, rights, receipt)
            },
        )
        .unwrap();
        assert_eq!(observed as usize, STORAGE_BUILD_QUEUE_PAGES_V1);
        assert_eq!(lease.role(), DmaCapabilityRoleV1::StorageBuildQueue);
        assert_eq!(
            lease.page_caps().unwrap().len(),
            STORAGE_BUILD_QUEUE_PAGES_V1
        );
        lease.return_exact().unwrap();
        assert!(matches!(
            lease_owned_storage_with(&global, OWNER, |_| unreachable!(), exact_observation),
            Err(DmaArenaError::StaleProvenance)
        ));
        assert!(matches!(
            lease_owned_with(
                &global,
                OWNER + 1,
                plan,
                |_| unreachable!(),
                exact_observation
            ),
            Err(DmaArenaError::PermissionDenied)
        ));
        let again = lease_owned_with(
            &global,
            OWNER,
            plan,
            |_| unreachable!(),
            |_, _, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(
            again.page_caps().unwrap().len(),
            STORAGE_BUILD_QUEUE_PAGES_V1
        );
    }

    #[test]
    fn bulk_build_queue_retries_only_a_proven_refusal_before_the_first_cap() {
        verify_capacity_refusal(
            StorageQueueLayoutV1::BulkBuildVolume,
            StorageQueueLayoutV1::BuildVolume,
            STORAGE_BUILD_QUEUE_PAGES_V1,
        );
    }

    #[test]
    fn package_queue_requires_a_distinct_role_and_a_proven_capacity_refusal() {
        let layout = StorageQueueLayoutV1::PackageStore;
        verify_capacity_refusal(
            layout,
            StorageQueueLayoutV1::Standard,
            STORAGE_QUEUE_PAGES_V1,
        );
        let global = spin::Mutex::new(None);
        let wide = OwnedRamPlanV1::StorageQueue(layout);
        let lease = lease_owned_with(&global, OWNER, wide, |_| 0x9100, exact_observation).unwrap();
        assert_eq!(lease.role(), DmaCapabilityRoleV1::StoragePackageQueue);
        assert_eq!(lease.page_caps().unwrap().len(), layout.pages());
        let same_size = OwnedRamPlanV1::StorageQueue(StorageQueueLayoutV1::BulkBuildVolume);
        assert_eq!(wide.pages(), same_size.pages());
        assert!(matches!(
            lease_owned_with(
                &global,
                OWNER,
                same_size,
                |_| unreachable!(),
                exact_observation
            ),
            Err(DmaArenaError::StaleProvenance)
        ));
    }

    fn verify_capacity_refusal(
        preferred: StorageQueueLayoutV1,
        fallback: StorageQueueLayoutV1,
        fallback_pages: usize,
    ) {
        let wide = OwnedRamPlanV1::StorageQueue(preferred);
        let old = OwnedRamPlanV1::StorageQueue(fallback);
        for errno in [abi::errno::EBUSY, abi::errno::ENOMEM, abi::errno::ENOSPC] {
            let global = spin::Mutex::new(None);
            let result = lease_owned_with(
                &global,
                OWNER,
                wide,
                |n| {
                    assert_eq!(n, preferred.pages());
                    -errno
                },
                |_, _, _| unreachable!(),
            );
            assert!(matches!(
                result,
                Err(DmaArenaError::QueueCapacityUnavailable)
            ));
            assert!(global.lock().is_none());
            let lease =
                lease_owned_with(&global, OWNER, old, |_| 0x9100, exact_observation).unwrap();
            assert_eq!(lease.role(), fallback.role());
            assert_eq!(lease.page_caps().unwrap().len(), fallback_pages);
        }
        for raw in [0, 0x1000_0001, -abi::errno::EIO] {
            let global = spin::Mutex::new(None);
            assert!(matches!(
                lease_owned_with(&global, OWNER, wide, |_| raw, |_, _, _| unreachable!()),
                Err(DmaArenaError::AllocationFailed)
            ));
            assert!(matches!(
                lease_owned_with(&global, OWNER, old, |_| unreachable!(), exact_observation),
                Err(DmaArenaError::StaleProvenance)
            ));
        }
        let global = spin::Mutex::new(None);
        let failed = lease_owned_with(
            &global,
            OWNER,
            wide,
            |_| 0x8100,
            |r, rights, out| {
                if r == 0x8102 {
                    -abi::errno::EIO
                } else {
                    exact_observation(r, rights, out)
                }
            },
        );
        assert!(matches!(
            failed,
            Err(DmaArenaError::RamClaimObservationInvalid)
        ));
        assert!(matches!(
            lease_owned_with(&global, OWNER, old, |_| unreachable!(), exact_observation),
            Err(DmaArenaError::StaleProvenance)
        ));
    }

    // Host-only syscall outputs, not guest artifacts or MAC authentication.
    fn exact_observation(resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
        *receipt = ClaimReceiptV1::new(
            Capability {
                res_id: resource,
                rights,
                mac: u64::from(resource) + 17,
            },
            ClaimDispositionV1::AlreadyOwnedByCaller,
        );
        0
    }

    #[test]
    fn actual_arena_leases_four_owned_pages_and_reuses_without_allocating() {
        let global = spin::Mutex::new(None);
        let allocations = Cell::new(0);
        let mut lease = lease_owned_storage_with(
            &global,
            OWNER,
            |count| {
                assert_eq!(count, 4);
                allocations.set(allocations.get() + 1);
                FIRST as isize
            },
            exact_observation,
        )
        .unwrap();
        let observed: Vec<_> = lease
            .page_caps()
            .unwrap()
            .iter()
            .map(|cap| (cap.res_id, cap.rights, cap.mac))
            .collect();
        assert_eq!(
            observed,
            (FIRST..FIRST + 4)
                .map(|res| (res, 123, u64::from(res) + 17))
                .collect::<Vec<_>>()
        );
        assert!(matches!(
            lease_owned_storage_with(
                &global,
                OWNER,
                |_| panic!("second allocation"),
                exact_observation
            ),
            Err(DmaArenaError::AlreadyLeased)
        ));
        lease.return_exact().unwrap();
        let again = lease_owned_storage_with(
            &global,
            OWNER,
            |_| panic!("reallocation"),
            |_, _, _| panic!("reobservation"),
        )
        .unwrap();
        assert_ne!(lease.lease_id, again.lease_id);
        assert_eq!(allocations.get(), 1);
        let guard = global.lock();
        let inner = guard.as_ref().unwrap().inner.lock();
        let ram = inner.owned_ram.as_ref().unwrap();
        assert_eq!(ram.first_resource, Some(FIRST));
        assert_eq!(ram.observed, 4);
        assert_eq!(inner.roles[0].caps.len(), 4);
    }

    #[test]
    fn wrong_owner_is_rejected_before_any_allocation_or_global_publication() {
        let global = spin::Mutex::new(None);
        assert!(matches!(
            lease_owned_storage_with(
                &global,
                OWNER | (1 << abi::proc::PID_INDEX_BITS_V1),
                |_| panic!("allocation"),
                exact_observation
            ),
            Err(DmaArenaError::PermissionDenied)
        ));
        assert!(global.lock().is_none());
    }

    #[test]
    fn rejected_or_invalid_allocation_result_is_retained_without_claim_or_retry() {
        for result in [
            -abi::errno::EBUSY,
            -abi::errno::ENOSYS,
            0,
            0x1000_0000,
            0x0fff_fffe,
            isize::MAX,
        ] {
            let global = spin::Mutex::new(None);
            assert!(matches!(
                lease_owned_storage_with(
                    &global,
                    OWNER,
                    |_| result,
                    |_, _, _| panic!("claim after rejected allocation")
                ),
                Err(DmaArenaError::AllocationFailed)
            ));
            assert!(matches!(
                lease_owned_storage_with(
                    &global,
                    OWNER,
                    |_| panic!("allocation retried"),
                    exact_observation
                ),
                Err(DmaArenaError::RamPreparationIncomplete)
            ));
            let guard = global.lock();
            let inner = guard.as_ref().unwrap().inner.lock();
            let ram = inner.owned_ram.as_ref().unwrap();
            assert_eq!(ram.allocation_result, Some(result));
            assert_eq!(ram.observed, 0);
            assert!(inner.roles[0].caps.is_empty());
        }
    }

    #[test]
    fn partial_and_malformed_claims_retain_custody_and_never_publish_a_lease() {
        for failed_ordinal in 0..4 {
            for fault in 0..7 {
                let global = spin::Mutex::new(None);
                let mut calls = 0;
                let result = lease_owned_storage_with(
                    &global,
                    OWNER,
                    |_| FIRST as isize,
                    |res, rights, receipt| {
                        exact_observation(res, rights, receipt);
                        let ordinal = calls;
                        calls += 1;
                        if ordinal == failed_ordinal {
                            match fault {
                                0 => return -abi::errno::EFAULT,
                                1 => receipt.disposition = ClaimDispositionV1::NewlyAcquired as u16,
                                2 => receipt.capability.res_id += 1,
                                3 => receipt.capability.rights |= Rights::X.bits(),
                                4 => receipt.version += 1,
                                5 => receipt.reserved0 = 1,
                                _ => return 1,
                            }
                        }
                        0
                    },
                );
                assert!(matches!(
                    result,
                    Err(DmaArenaError::RamClaimObservationInvalid)
                ));
                assert_eq!(calls, failed_ordinal + 1);
                assert!(matches!(
                    lease_owned_storage_with(
                        &global,
                        OWNER,
                        |_| panic!("retry"),
                        exact_observation
                    ),
                    Err(DmaArenaError::RamPreparationIncomplete)
                ));
                let guard = global.lock();
                let inner = guard.as_ref().unwrap().inner.lock();
                let ram = inner.owned_ram.as_ref().unwrap();
                assert_eq!(ram.first_resource, Some(FIRST));
                assert_eq!(ram.observed, failed_ordinal + 1);
                assert_eq!(inner.roles[0].caps.len(), failed_ordinal);
                let retained_mac = ram.receipts[failed_ordinal].capability.mac;
                assert_eq!(retained_mac, u64::from(FIRST) + failed_ordinal as u64 + 17);
            }
        }
    }

    #[test]
    fn allocator_and_observer_reentry_see_retained_incomplete_preparation() {
        let global = spin::Mutex::new(None);
        let reject_reentry = || {
            assert!(matches!(
                lease_owned_storage_with(
                    &global,
                    OWNER,
                    |_| panic!("reentrant allocator"),
                    exact_observation
                ),
                Err(DmaArenaError::RamPreparationIncomplete)
            ));
        };
        let lease = lease_owned_storage_with(
            &global,
            OWNER,
            |_| {
                reject_reentry();
                FIRST as isize
            },
            |res, rights, receipt| {
                reject_reentry();
                exact_observation(res, rights, receipt)
            },
        )
        .unwrap();
        assert_eq!(lease.page_caps().unwrap().len(), 4);
    }

    #[test]
    fn interrupted_observation_preserves_allocation_and_denies_retry() {
        let global = spin::Mutex::new(None);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = lease_owned_storage_with(
                    &global,
                    OWNER,
                    |_| FIRST as isize,
                    |_, _, _| panic!("test interruption after allocation"),
                );
            }))
            .is_err()
        );
        assert!(matches!(
            lease_owned_storage_with(&global, OWNER, |_| panic!("retry"), exact_observation),
            Err(DmaArenaError::RamPreparationIncomplete)
        ));
        let guard = global.lock();
        let inner = guard.as_ref().unwrap().inner.lock();
        let ram = inner.owned_ram.as_ref().unwrap();
        assert_eq!(ram.first_resource, Some(FIRST));
        assert_eq!(ram.state, PreparationStateV1::Observing);
    }

    #[test]
    fn registered_lease_cannot_return_or_reallocate_and_abandonment_quarantines_ram() {
        let global = spin::Mutex::new(None);
        let mut lease =
            lease_owned_storage_with(&global, OWNER, |_| FIRST as isize, exact_observation)
                .unwrap();
        lease.commit_registered_infallible();
        assert_eq!(lease.return_exact(), Err(DmaArenaError::UseAfterRetire));
        drop(lease);
        assert!(matches!(
            lease_owned_storage_with(
                &global,
                OWNER,
                |_| panic!("allocation despite outstanding DMA"),
                exact_observation
            ),
            Err(DmaArenaError::UseAfterRetire)
        ));
        assert_eq!(
            global.lock().as_ref().unwrap().inner.lock().roles[0]
                .caps
                .len(),
            4
        );
    }

    #[test]
    fn a_boot_grant_arena_cannot_be_relabelled_as_an_owned_allocation() {
        let caps = [Capability::default(); 4];
        let global = spin::Mutex::new(Some(arena_for_test(
            DmaCapabilityRoleV1::StorageQueue,
            &caps,
        )));
        assert!(matches!(
            lease_owned_storage_with(
                &global,
                OWNER,
                |_| panic!("wrong-origin allocation"),
                exact_observation
            ),
            Err(DmaArenaError::StaleProvenance)
        ));
        assert!(
            global
                .lock()
                .as_ref()
                .unwrap()
                .inner
                .lock()
                .owned_ram
                .is_none()
        );
    }

    #[test]
    fn gpu_backing_layout_checks_pixel_stride_rounding_and_allocator_bounds() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1280, 720, 5120).unwrap();
        assert_eq!(layout.dimensions(), (1280, 720, 5120));
        assert_eq!(layout.framebuffer_bytes(), 3_686_400);
        assert_eq!(layout.framebuffer_pages(), 900);
        assert_eq!(layout.total_pages(), 902);
        let smallest = GpuDmaBackingLayoutV1::for_framebuffer(1, 1, 4).unwrap();
        assert_eq!(smallest.framebuffer_pages(), 1);
        assert_eq!(smallest.total_pages(), 3);
        assert_eq!(
            GpuDmaBackingLayoutV1::for_framebuffer(1024, 32_766, 4096)
                .unwrap()
                .total_pages(),
            abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1
        );
        // A 3840x2160 framebuffer with two more of its size and the
        // renderer's textures is one allocation.
        let large = GpuDmaBackingLayoutV1::with_resource_pages(3840, 2160, 15_360, 18_724).unwrap();
        assert_eq!(large.framebuffer_pages(), 8100);
        assert_eq!(large.total_pages(), 26_826);
        assert_eq!(
            GpuDmaBackingLayoutV1::first_fitting(3840, 2160, 15_360, &[40_000, 18_724, 2])
                .map(|(index, layout)| (index, layout.resource_pages())),
            Some((1, 18_724))
        );
        assert!(GpuDmaBackingLayoutV1::first_fitting(3840, 2160, 15_360, &[40_000]).is_none());
        for (width, height, stride) in [
            (0, 1, 4),
            (1, 0, 4),
            (2, 1, 4),
            (1, 1, 7),
            (u32::MAX, 1, u32::MAX),
            (1024, 32_767, 4096),
            (1, u32::MAX, 4),
        ] {
            assert!(GpuDmaBackingLayoutV1::for_framebuffer(width, height, stride).is_none());
        }
    }

    #[test]
    fn gpu_backing_actual_owned_helper_retains_one_whole_allocation_and_exact_layout() {
        let global = spin::Mutex::new(None);
        let owner = crate::spawn_policy::DISPLAYOS_PID;
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1280, 720, 5120).unwrap();
        let plan = OwnedRamPlanV1::GpuBacking(layout);
        let allocations = Cell::new(0);
        let mut lease = lease_owned_with(
            &global,
            owner,
            plan,
            |count| {
                assert_eq!(count, 902);
                allocations.set(allocations.get() + 1);
                FIRST as isize
            },
            exact_observation,
        )
        .unwrap();
        assert_eq!(lease.role(), DmaCapabilityRoleV1::GpuDeviceBacking);
        let caps = lease.page_caps().unwrap();
        assert_eq!(caps.len(), layout.total_pages());
        let first_queue_resource = caps[layout.framebuffer_pages()].res_id;
        let last_queue_resource = caps.last().unwrap().res_id;
        assert_eq!(first_queue_resource, FIRST + 900);
        assert_eq!(last_queue_resource, FIRST + 901);
        assert!(matches!(
            lease_owned_with(
                &global,
                owner,
                plan,
                |_| panic!("second allocation"),
                exact_observation
            ),
            Err(DmaArenaError::AlreadyLeased)
        ));
        let changed = OwnedRamPlanV1::GpuBacking(
            GpuDmaBackingLayoutV1::for_framebuffer(640, 720, 5120).unwrap(),
        );
        assert!(matches!(
            lease_owned_with(
                &global,
                owner,
                changed,
                |_| panic!("same-size layout substitution"),
                exact_observation
            ),
            Err(DmaArenaError::StaleProvenance)
        ));
        lease.return_exact().unwrap();
        let again = lease_owned_with(
            &global,
            owner,
            plan,
            |_| panic!("reallocation"),
            |_, _, _| panic!("reobservation"),
        )
        .unwrap();
        assert_ne!(lease.lease_id, again.lease_id);
        assert!(again.split_input_queues().is_err());
        assert_eq!(allocations.get(), 1);
        let guard = global.lock();
        let inner = guard.as_ref().unwrap().inner.lock();
        let ram = inner.owned_ram.as_ref().unwrap();
        assert_eq!(ram.observed, 902);
        assert_eq!(ram.receipts.len(), 902);
        assert!(inner.roles[0].active_lease.is_none());
    }

    #[test]
    fn gpu_backing_wrong_owner_or_invalid_layout_has_no_allocation_effect() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1, 1, 4).unwrap();
        for owner in [0, 1, 3, 2 | (1 << abi::proc::PID_INDEX_BITS_V1)] {
            let global = spin::Mutex::new(None);
            assert!(matches!(
                lease_owned_with(
                    &global,
                    owner,
                    OwnedRamPlanV1::GpuBacking(layout),
                    |_| panic!("wrong owner allocation"),
                    exact_observation
                ),
                Err(DmaArenaError::PermissionDenied)
            ));
            assert!(global.lock().is_none());
        }
        let mut malformed = layout;
        malformed.total_pages += 1;
        let global = spin::Mutex::new(None);
        assert!(matches!(
            lease_owned_with(
                &global,
                2,
                OwnedRamPlanV1::GpuBacking(malformed),
                |_| panic!("malformed layout allocation"),
                exact_observation
            ),
            Err(DmaArenaError::InvalidPartition)
        ));
        assert!(global.lock().is_none());
    }

    #[test]
    fn gpu_backing_partial_or_interrupted_claims_preserve_prefix_and_deny_reallocation() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1280, 720, 5120).unwrap();
        let plan = OwnedRamPlanV1::GpuBacking(layout);
        for failed in [0, layout.framebuffer_pages(), layout.total_pages() - 1] {
            let global = spin::Mutex::new(None);
            let calls = Cell::new(0);
            let result = lease_owned_with(
                &global,
                2,
                plan,
                |_| FIRST as isize,
                |res, rights, receipt| {
                    exact_observation(res, rights, receipt);
                    let ordinal = calls.get();
                    calls.set(ordinal + 1);
                    if ordinal == failed {
                        -abi::errno::EFAULT
                    } else {
                        0
                    }
                },
            );
            assert!(matches!(
                result,
                Err(DmaArenaError::RamClaimObservationInvalid)
            ));
            assert!(matches!(
                lease_owned_with(
                    &global,
                    2,
                    plan,
                    |_| panic!("retry allocation"),
                    exact_observation
                ),
                Err(DmaArenaError::RamPreparationIncomplete)
            ));
            let guard = global.lock();
            let inner = guard.as_ref().unwrap().inner.lock();
            let ram = inner.owned_ram.as_ref().unwrap();
            assert_eq!(calls.get(), failed + 1);
            assert_eq!(ram.observed, failed + 1);
            assert_eq!(inner.roles[0].caps.len(), failed);
            assert_eq!(ram.first_resource, Some(FIRST));
            assert_eq!(ram.observation_results[failed], Some(-abi::errno::EFAULT));
            let observed_resource = ram.receipts[failed].capability.res_id;
            assert_eq!(observed_resource, FIRST + failed as u32);
        }
        let global = spin::Mutex::new(None);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = lease_owned_with(
                    &global,
                    2,
                    plan,
                    |_| FIRST as isize,
                    |_, _, _| panic!("GPU claim interrupted"),
                );
            }))
            .is_err()
        );
        assert!(matches!(
            lease_owned_with(
                &global,
                2,
                plan,
                |_| panic!("retry interruption"),
                exact_observation
            ),
            Err(DmaArenaError::RamPreparationIncomplete)
        ));
    }

    #[test]
    fn gpu_backing_unknown_registration_quarantines_whole_lease_without_new_allocation() {
        let global = spin::Mutex::new(None);
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1, 1, 4).unwrap();
        let plan = OwnedRamPlanV1::GpuBacking(layout);
        let binding = Capability {
            res_id: 0xf000_0010,
            rights: abi::iommu_control::RIGHTS,
            mac: 7,
        };
        let lease = lease_owned_with(&global, 2, plan, |_| FIRST as isize, exact_observation)
            .unwrap()
            .with_iommu_binding(binding)
            .unwrap();
        let result = register_dma_lease_with(lease, |pages, selected| {
            assert_eq!(pages.len(), 3);
            assert_eq!(selected, Some(binding));
            Err(Error::IOError)
        });
        assert!(matches!(result, Err(Error::IOError)));
        assert!(matches!(
            lease_owned_with(
                &global,
                2,
                plan,
                |_| panic!("DMA unknown reallocation"),
                exact_observation
            ),
            Err(DmaArenaError::UseAfterRetire)
        ));
        let guard = global.lock();
        let inner = guard.as_ref().unwrap().inner.lock();
        assert_eq!(inner.roles[0].caps.len(), 3);
        assert_eq!(inner.roles[0].quarantined_parts, 1);
    }
}

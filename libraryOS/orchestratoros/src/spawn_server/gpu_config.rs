//! One-shot creator-owned config RAM, separate from the GPU DMA run.
//! The writable parent alias is removed before the child RO projection.
use abi::capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1};
use alloc::sync::Arc;
use libos_common::virtio::gpu_probe::{CONFIG_VA, ExecutionDataV3};
use spin::Mutex;
const PARENT_VA: usize = 0x0000_0003_3f00_1000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Preparing,
    ParentMapped,
    ParentRemoved,
    ChildProjected,
    Reclaiming,
    Retired,
    Retained,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Allocate = 1,
    Claim,
    ParentMap,
    Initialize,
    ParentUnmap,
    ChildMap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attempt {
    NotAttempted,
    InFlight,
    Returned(isize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Checkpoint {
    operation: Operation,
    attempt: Attempt,
    pid: u32,
    resource: Option<u32>,
}
type Observer<'a> = dyn FnMut(Checkpoint) + 'a;
struct Owner {
    phase: Phase,
    data: ExecutionDataV3,
    allocation: Option<isize>,
    receipt: ClaimReceiptV1,
    observed: Option<isize>,
    parent_map: Option<isize>,
    parent_unmap: Option<isize>,
    child_map: Option<isize>,
    attempts: [Attempt; 6],
    first_failure: Option<Operation>,
}
type Cell = Mutex<Option<Arc<Mutex<Owner>>>>;
static OWNER: Cell = Mutex::new(None);
fn retain(owner: &Arc<Mutex<Owner>>, status: isize) -> isize {
    owner.lock().phase = Phase::Retained;
    if status < 0 { status } else { -abi::errno::EIO }
}
fn checkpoint(
    owner: &Arc<Mutex<Owner>>,
    operation: Operation,
    attempt: Attempt,
    observe: &mut Observer<'_>,
) {
    let value = {
        let mut held = owner.lock();
        held.attempts[operation as usize - 1] = attempt;
        if matches!(attempt, Attempt::Returned(status) if status < 0)
            && held.first_failure.is_none()
        {
            held.first_failure = Some(operation);
        }
        Checkpoint {
            operation,
            attempt,
            pid: held.data.pid,
            resource: held
                .allocation
                .and_then(|n| u32::try_from(n).ok())
                .filter(|id| *id != 0 && *id >> 28 == 0),
        }
    };
    observe(value);
}
fn deliver_with(
    cell: &Cell,
    data: ExecutionDataV3,
    progress: &mut Observer<'_>,
    allocate: impl FnOnce() -> isize,
    observe: impl FnOnce(u32, u32, &mut ClaimReceiptV1) -> isize,
    map_parent: impl FnOnce(CapToken) -> isize,
    initialize: impl FnOnce(&[u8; 160]) -> bool,
    remove_parent: impl FnOnce() -> isize,
    map_child: impl FnOnce(CapToken) -> isize,
) -> Result<(), isize> {
    if !data.canonical() {
        return Err(-abi::errno::EINVAL);
    }
    let owner = {
        let mut slot = cell.lock();
        if slot.is_some() {
            return Err(-abi::errno::EBUSY);
        }
        let owner = Arc::new(Mutex::new(Owner {
            phase: Phase::Preparing,
            data,
            allocation: None,
            receipt: ClaimReceiptV1::default(),
            observed: None,
            parent_map: None,
            parent_unmap: None,
            child_map: None,
            attempts: [Attempt::NotAttempted; 6],
            first_failure: None,
        }));
        *slot = Some(Arc::clone(&owner));
        owner
    };
    checkpoint(&owner, Operation::Allocate, Attempt::InFlight, progress);
    let allocated = allocate();
    owner.lock().allocation = Some(allocated);
    checkpoint(
        &owner,
        Operation::Allocate,
        Attempt::Returned(allocated),
        progress,
    );
    let Some(resource) = u32::try_from(allocated)
        .ok()
        .filter(|r| *r != 0 && *r >> 28 == 0)
    else {
        return Err(retain(&owner, allocated));
    };
    let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
    let mut receipt = ClaimReceiptV1::default();
    checkpoint(&owner, Operation::Claim, Attempt::InFlight, progress);
    let status = observe(resource, rights, &mut receipt);
    {
        let mut held = owner.lock();
        held.receipt = receipt;
        held.observed = Some(status);
    }
    checkpoint(
        &owner,
        Operation::Claim,
        Attempt::Returned(status),
        progress,
    );
    if status != 0
        || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
        || receipt.capability.res_id != resource
        || receipt.capability.rights != rights
    {
        return Err(retain(&owner, status));
    }
    checkpoint(&owner, Operation::ParentMap, Attempt::InFlight, progress);
    let status = map_parent(receipt.capability);
    owner.lock().parent_map = Some(status);
    checkpoint(
        &owner,
        Operation::ParentMap,
        Attempt::Returned(status),
        progress,
    );
    if status != 0 {
        return Err(retain(&owner, status));
    }
    owner.lock().phase = Phase::ParentMapped;
    checkpoint(&owner, Operation::Initialize, Attempt::InFlight, progress);
    let initialized = initialize(&data.encode());
    checkpoint(
        &owner,
        Operation::Initialize,
        Attempt::Returned(if initialized { 0 } else { -abi::errno::EIO }),
        progress,
    );
    if !initialized {
        return Err(retain(&owner, -abi::errno::EIO));
    }
    checkpoint(&owner, Operation::ParentUnmap, Attempt::InFlight, progress);
    let status = remove_parent();
    owner.lock().parent_unmap = Some(status);
    checkpoint(
        &owner,
        Operation::ParentUnmap,
        Attempt::Returned(status),
        progress,
    );
    if status != 0 {
        return Err(retain(&owner, status));
    }
    owner.lock().phase = Phase::ParentRemoved;
    checkpoint(&owner, Operation::ChildMap, Attempt::InFlight, progress);
    let status = map_child(receipt.capability);
    owner.lock().child_map = Some(status);
    checkpoint(
        &owner,
        Operation::ChildMap,
        Attempt::Returned(status),
        progress,
    );
    if status != 0 {
        return Err(retain(&owner, status));
    }
    owner.lock().phase = Phase::ChildProjected;
    Ok(())
}
pub(super) fn deliver(
    proc: &ioos::proc::ProcCap,
    data: ExecutionDataV3,
    progress: &mut super::gpu_progress::Observer<'_>,
) -> Result<(), isize> {
    let target = proc
        .bind_exact_mapping_target(data.pid)
        .map_err(|_| -abi::errno::EPERM)?;
    target.revalidate_exact().map_err(|_| -abi::errno::EPERM)?;
    deliver_with(
        &OWNER,
        data,
        &mut |value| {
            let point = match value.attempt {
                Attempt::InFlight => super::gpu_progress::Point::enter(
                    abi::gpu_progress::CONFIG,
                    value.operation as u32,
                ),
                Attempt::Returned(status) => super::gpu_progress::Point::returned(
                    abi::gpu_progress::CONFIG,
                    value.operation as u32,
                    status,
                ),
                Attempt::NotAttempted => return,
            };
            progress(point);
        },
        || {
            native3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                1,
                abi::syscall::UnmappedRamModeV1::SharedData as usize,
                0,
            )
        },
        |resource, rights, receipt| {
            native3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                receipt as *mut ClaimReceiptV1 as usize,
            )
        },
        |cap| {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                kagiroi_compat_rt::map_caps_slice(
                    &[cap],
                    PARENT_VA,
                    libos_common::cap::Perm::R | libos_common::cap::Perm::W,
                )
                .map(|()| 0)
                .unwrap_or_else(|error| super::gpu_progress::libos_status(&Err(error)))
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                let _ = cap;
                -abi::errno::ENOSYS
            }
        },
        |bytes| {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                for offset in 0..4096 {
                    unsafe {
                        core::ptr::write_volatile(
                            (PARENT_VA + offset) as *mut u8,
                            bytes.get(offset).copied().unwrap_or(0),
                        );
                    }
                }
                bytes.iter().enumerate().all(|(offset,value)|
                    unsafe { core::ptr::read_volatile((PARENT_VA+offset) as *const u8) } == *value)
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                let _ = bytes;
                false
            }
        },
        || {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                kagiroi_compat_rt::sys_munmap(PARENT_VA, 4096)
                    .map(|()| 0)
                    .unwrap_or_else(|error| super::gpu_progress::libos_status(&Err(error)))
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                -abi::errno::ENOSYS
            }
        },
        |cap| {
            ioos::proc::map_page(proc, &cap, CONFIG_VA as *mut u8, ioos::mem::PagePerm::R)
                .map(|()| 0)
                .unwrap_or_else(|error| super::gpu_progress::libos_status(&Err(error)))
        },
    )
}
fn native3(number: usize, a: usize, b: usize, c: usize) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe { kagiroi_rt::sys::raw_syscall3(number, a, b, c) }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (number, a, b, c);
        -abi::errno::ENOSYS
    }
}

fn retire_with(
    cell: &Cell,
    job: &super::gpu_endpoint::RetirementJob,
    revoke: impl FnOnce(CapToken) -> isize,
) -> Result<(), isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    let cap = {
        let mut held = owner.lock();
        if held.data != *job.data() {
            return Err(-abi::errno::EPERM);
        }
        if held.phase == Phase::Retired {
            return Ok(());
        }
        if held.phase != Phase::ChildProjected {
            return Err(-abi::errno::EIO);
        }
        held.phase = Phase::Reclaiming;
        held.receipt.capability
    };
    let status = revoke(cap);
    let mut held = owner.lock();
    if status == 0 {
        held.phase = Phase::Retired;
        Ok(())
    } else if status == -abi::errno::EBUSY {
        held.phase = Phase::ChildProjected;
        Err(status)
    } else {
        held.phase = Phase::Retained;
        Err(if status < 0 { status } else { -abi::errno::EIO })
    }
}
pub(super) fn retire(job: &super::gpu_endpoint::RetirementJob) -> Result<(), isize> {
    retire_with(&OWNER, job, |cap| {
        native3(
            abi::syscall::SYS_EXO_REVOKE,
            &cap as *const _ as usize,
            0,
            0,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell as Counter;
    fn data() -> ExecutionDataV3 {
        ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        }
    }
    fn observe(resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
        *receipt = ClaimReceiptV1::new(
            CapToken {
                res_id: resource,
                rights,
                mac: 1,
            },
            ClaimDispositionV1::AlreadyOwnedByCaller,
        );
        0
    }
    fn unlocked(cell: &Cell) {
        let slot = cell.try_lock().expect("global lock across effect");
        assert!(slot.as_ref().unwrap().try_lock().is_some());
    }
    #[test]
    fn config_parent_alias_is_removed_before_child_ro_projection() {
        let cell = Cell::new(None);
        let step = Counter::new(0);
        let checkpoints = core::cell::RefCell::new(alloc::vec::Vec::new());
        deliver_with(
            &cell,
            data(),
            &mut |point| {
                unlocked(&cell);
                checkpoints.borrow_mut().push(point);
            },
            || {
                unlocked(&cell);
                17
            },
            observe,
            |cap| {
                unlocked(&cell);
                let rights = cap.rights;
                assert_eq!(rights, abi::syscall::UnmappedRamModeV1::SharedData.rights());
                step.set(1);
                0
            },
            |bytes| {
                unlocked(&cell);
                assert_eq!(step.get(), 1);
                assert_eq!(ExecutionDataV3::decode(bytes), Some(data()));
                step.set(2);
                true
            },
            || {
                unlocked(&cell);
                assert_eq!(step.get(), 2);
                step.set(3);
                0
            },
            |_| {
                unlocked(&cell);
                assert_eq!(step.get(), 3);
                0
            },
        )
        .unwrap();
        assert_eq!(
            cell.lock().as_ref().unwrap().lock().phase,
            Phase::ChildProjected
        );
        assert_eq!(cell.lock().as_ref().unwrap().lock().data, data());
        let points = checkpoints.borrow();
        assert_eq!(points.len(), 12);
        for (index, pair) in points.chunks_exact(2).enumerate() {
            assert_eq!(pair[0].operation as usize, index + 1);
            assert_eq!(pair[0].attempt, Attempt::InFlight);
            assert!(matches!(pair[1].attempt, Attempt::Returned(_)));
            assert_eq!(pair[1].pid, data().pid);
            assert_eq!(pair[1].resource, Some(17));
        }
        assert_eq!(points[1].attempt, Attempt::Returned(17)); // actual raw allocation
        assert!(
            cell.lock()
                .as_ref()
                .unwrap()
                .lock()
                .attempts
                .iter()
                .all(|a| matches!(a, Attempt::Returned(_)))
        );
    }

    #[test]
    fn config_revoke_busy_retains_cap_unknown_never_replays_and_success_is_terminal() {
        for result in [0, -abi::errno::EBUSY, -abi::errno::EIO] {
            let cell = Cell::new(None);
            deliver_with(
                &cell,
                data(),
                &mut |_| {},
                || 17,
                observe,
                |_| 0,
                |_| true,
                || 0,
                |_| 0,
            )
            .unwrap();
            let job = super::super::gpu_endpoint::RetirementJob::for_test(
                data(),
                Default::default(),
                Default::default(),
                true,
            );
            assert_eq!(
                retire_with(&cell, &job, |_| {
                    unlocked(&cell);
                    result
                }),
                if result == 0 { Ok(()) } else { Err(result) }
            );
            if result == -abi::errno::EBUSY {
                retire_with(&cell, &job, |_| {
                    unlocked(&cell);
                    0
                })
                .unwrap();
            } else if result != 0 {
                assert!(retire_with(&cell, &job, |_| panic!("unknown revoke replay")).is_err());
                continue;
            }
            retire_with(&cell, &job, |_| panic!("successful revoke replay")).unwrap();
            assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retired);
        }
    }
    #[test]
    fn unknown_map_or_unmap_and_corrupt_write_retain_owner_without_replay() {
        for failure in 0..5 {
            let cell = Cell::new(None);
            let child_called = Counter::new(false);
            let result = deliver_with(
                &cell,
                data(),
                &mut |_| {},
                || 17,
                |r, w, out| {
                    let status = observe(r, w, out);
                    if failure == 0 {
                        -abi::errno::EIO
                    } else {
                        status
                    }
                },
                |_| if failure == 1 { -abi::errno::EIO } else { 0 },
                |_| failure != 2,
                || if failure == 3 { -abi::errno::EIO } else { 0 },
                |_| {
                    child_called.set(true);
                    -abi::errno::EIO
                },
            );
            assert!(result.is_err());
            assert_eq!(child_called.get(), failure == 4);
            assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retained);
            assert_eq!(
                deliver_with(
                    &cell,
                    data(),
                    &mut |_| {},
                    || panic!("allocate replay"),
                    |_, _, _| panic!("claim replay"),
                    |_| panic!("map replay"),
                    |_| panic!("write replay"),
                    || panic!("unmap replay"),
                    |_| panic!("child replay")
                ),
                Err(-abi::errno::EBUSY)
            );
        }
    }

    #[test]
    fn raw_claim_success_is_preserved_when_receipt_validation_fails_and_later_steps_are_unattempted()
     {
        let cell = Cell::new(None);
        let points = core::cell::RefCell::new(alloc::vec::Vec::new());
        let result = deliver_with(
            &cell,
            data(),
            &mut |p| points.borrow_mut().push(p),
            || 17,
            |_, _, _| 0,
            |_| panic!("map after invalid receipt"),
            |_| panic!("init after invalid receipt"),
            || panic!("unmap after invalid receipt"),
            |_| panic!("child after invalid receipt"),
        );
        assert_eq!(result, Err(-abi::errno::EIO));
        let slot = cell.lock();
        let held = slot.as_ref().unwrap().lock();
        assert_eq!(held.attempts[1], Attempt::Returned(0));
        assert!(
            held.attempts[2..]
                .iter()
                .all(|a| *a == Attempt::NotAttempted)
        );
        assert_eq!(held.phase, Phase::Retained);
        assert_eq!(points.borrow().len(), 4);
    }
}

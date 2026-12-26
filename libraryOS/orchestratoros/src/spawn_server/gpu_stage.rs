//! Separate parent-W/child-R stage page. Retained until child CPU retirement.
use abi::capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1};
use alloc::sync::Arc;
use libos_common::virtio::gpu_probe::{
    ExecutionDataV3,
    stage::{CHILD_VA, StageV2, WORDS},
};
use spin::Mutex;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const PARENT_VA: usize = 0x0000_0003_3f00_3000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Preparing,
    Waiting,
    Armed,
    Publishing,
    Closed,
    Unmapping,
    AliasRemoved,
    Reclaiming,
    Retired,
    Retained,
}
struct Owner {
    phase: Phase,
    data: ExecutionDataV3,
    allocation: Option<isize>,
    claim: ClaimReceiptV1,
    claim_status: Option<isize>,
    parent_status: Option<isize>,
    child_status: Option<isize>,
    publication: Option<StageV2>,
    publication_status: Option<isize>,
}
type Cell = Mutex<Option<Arc<Mutex<Owner>>>>;
static OWNER: Cell = Mutex::new(None);
fn retain(owner: &Arc<Mutex<Owner>>, status: isize) -> isize {
    owner.lock().phase = Phase::Retained;
    if status < 0 { status } else { -abi::errno::EIO }
}
fn deliver_with(
    cell: &Cell,
    data: ExecutionDataV3,
    allocate: impl FnOnce() -> isize,
    claim: impl FnOnce(u32, u32, &mut ClaimReceiptV1) -> isize,
    map_parent: impl FnOnce(CapToken) -> isize,
    initialize: impl FnOnce(&[u64; WORDS]) -> bool,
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
            claim: ClaimReceiptV1::default(),
            claim_status: None,
            parent_status: None,
            child_status: None,
            publication: None,
            publication_status: None,
        }));
        *slot = Some(Arc::clone(&owner));
        owner
    };
    let allocated = allocate();
    owner.lock().allocation = Some(allocated);
    let Some(resource) = u32::try_from(allocated)
        .ok()
        .filter(|r| *r != 0 && *r >> 28 == 0)
    else {
        return Err(retain(&owner, allocated));
    };
    let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
    let mut receipt = ClaimReceiptV1::default();
    let status = claim(resource, rights, &mut receipt);
    {
        let mut held = owner.lock();
        held.claim = receipt;
        held.claim_status = Some(status);
    }
    if status != 0
        || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
        || receipt.capability.res_id != resource
        || receipt.capability.rights != rights
    {
        return Err(retain(&owner, status));
    }
    let status = map_parent(receipt.capability);
    owner.lock().parent_status = Some(status);
    if status != 0 {
        return Err(retain(&owner, status));
    }
    if !initialize(
        &StageV2 {
            guard_iova: 0,
            data,
            nonce: 0,
            projection_generation: 0,
        }
        .encode(),
    ) {
        return Err(retain(&owner, -abi::errno::EIO));
    }
    let status = map_child(receipt.capability);
    owner.lock().child_status = Some(status);
    if status != 0 {
        return Err(retain(&owner, status));
    }
    owner.lock().phase = Phase::Waiting;
    Ok(())
}
fn publish_with(
    cell: &Cell,
    data: ExecutionDataV3,
    nonce: u64,
    projection: u64,
    write: impl FnOnce(&[u64; WORDS]) -> isize,
) -> Result<(), isize> {
    publish_stage_with(cell, data, nonce, projection, 0, write)
}
fn publish_stage_with(
    cell: &Cell,
    data: ExecutionDataV3,
    nonce: u64,
    projection: u64,
    guard_iova: u64,
    write: impl FnOnce(&[u64; WORDS]) -> isize,
) -> Result<(), isize> {
    let stage = StageV2 {
        guard_iova,
        data,
        nonce,
        projection_generation: projection,
    };
    if nonce == 0 || !stage.canonical() {
        return Err(-abi::errno::EINVAL);
    }
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    {
        let mut held = owner.lock();
        if held.data != data
            || !(held.phase == Phase::Waiting
                || (held.phase == Phase::Armed
                    && guard_iova == 0
                    && held.publication.is_some_and(|p| {
                        p.nonce == nonce && p.projection_generation == projection
                    })))
        {
            return Err(-abi::errno::EPERM);
        }
        held.phase = Phase::Publishing;
        held.publication = Some(stage);
    }
    let status = write(&stage.encode());
    owner.lock().publication_status = Some(status);
    if status != 0 {
        return Err(retain(&owner, status));
    }
    owner.lock().phase = if guard_iova != 0 {
        Phase::Armed
    } else {
        Phase::Closed
    };
    Ok(())
}
pub(super) fn deliver(proc: &ioos::proc::ProcCap, data: ExecutionDataV3) -> Result<(), isize> {
    let target = proc
        .bind_exact_mapping_target(data.pid)
        .map_err(|_| -abi::errno::EPERM)?;
    target.revalidate_exact().map_err(|_| -abi::errno::EPERM)?;
    deliver_with(
        &OWNER,
        data,
        || {
            native3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                1,
                abi::syscall::UnmappedRamModeV1::SharedData as usize,
                0,
            )
        },
        |r, w, out| {
            native3(
                abi::syscall::SYS_EXO_CLAIM,
                r as usize,
                w as usize,
                out as *mut _ as usize,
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
        |words| {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                initialize_atomic(
                    unsafe { &*(PARENT_VA as *const [core::sync::atomic::AtomicU64; 512]) },
                    words,
                )
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                let _ = words;
                false
            }
        },
        |cap| {
            ioos::proc::map_page(proc, &cap, CHILD_VA as *mut u8, ioos::mem::PagePerm::R)
                .map(|()| 0)
                .unwrap_or_else(|error| super::gpu_progress::libos_status(&Err(error)))
        },
    )
}
pub(super) fn publish_armed(
    data: ExecutionDataV3,
    nonce: u64,
    projection: u64,
    guard_iova: u64,
) -> Result<(), isize> {
    if !data.mode.has_arm() || guard_iova == 0 {
        return Err(-abi::errno::EINVAL);
    }
    publish_stage_with(&OWNER, data, nonce, projection, guard_iova, |words| {
        native_publish(words)
    })
}
fn native_publish(words: &[u64; WORDS]) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        publish_atomic(
            unsafe { &*(PARENT_VA as *const [core::sync::atomic::AtomicU64; 512]) },
            words,
        )
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = words;
        -abi::errno::ENOSYS
    }
}
pub(super) fn publish_closed(
    data: ExecutionDataV3,
    nonce: u64,
    projection: u64,
) -> Result<(), isize> {
    publish_with(&OWNER, data, nonce, projection, |words| {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            publish_atomic(
                unsafe { &*(PARENT_VA as *const [core::sync::atomic::AtomicU64; 512]) },
                words,
            )
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            let _ = words;
            -abi::errno::ENOSYS
        }
    })
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn initialize_atomic(page: &[core::sync::atomic::AtomicU64; 512], words: &[u64; WORDS]) -> bool {
    use core::sync::atomic::Ordering;
    for word in page {
        word.store(0, Ordering::Relaxed);
    }
    for index in 1..WORDS {
        page[index].store(words[index], Ordering::Relaxed);
    }
    page[0].store(0, Ordering::Release);
    readback_atomic(page, words)
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn publish_atomic(page: &[core::sync::atomic::AtomicU64; 512], words: &[u64; WORDS]) -> isize {
    use core::sync::atomic::Ordering;
    let expected = page[0].load(Ordering::Acquire);
    if !matches!(words[0], 2 | 4)
        || (words[0] == 2 && expected != 0)
        || (words[0] == 4 && !matches!(expected, 0 | 2))
    {
        return -abi::errno::EIO;
    }
    if page[0]
        .compare_exchange(expected, words[0] - 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return -abi::errno::EIO;
    }
    for index in 1..WORDS {
        page[index].store(words[index], Ordering::Relaxed);
    }
    page[0].store(words[0], Ordering::Release);
    if readback_atomic(page, words) {
        0
    } else {
        -abi::errno::EIO
    }
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn readback_atomic(page: &[core::sync::atomic::AtomicU64; 512], words: &[u64; WORDS]) -> bool {
    use core::sync::atomic::Ordering;
    if page[0].load(Ordering::Acquire) != words[0] {
        return false;
    }
    let matches = words
        .iter()
        .enumerate()
        .all(|(index, value)| page[index].load(Ordering::Relaxed) == *value);
    core::sync::atomic::fence(Ordering::Acquire);
    matches && page[0].load(Ordering::Acquire) == words[0]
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
    unmap: impl FnOnce() -> isize,
    revoke: impl FnOnce(CapToken) -> isize,
) -> Result<(), isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    let remove_alias = {
        let mut held = owner.lock();
        if held.data != *job.data() {
            return Err(-abi::errno::EPERM);
        }
        match held.phase {
            Phase::Retired => return Ok(()),
            Phase::Closed => {
                held.phase = Phase::Unmapping;
                true
            }
            Phase::Waiting if !job.probe_closed() => {
                held.phase = Phase::Unmapping;
                true
            }
            Phase::AliasRemoved => false,
            _ => return Err(-abi::errno::EIO),
        }
    };
    if remove_alias {
        let status = unmap();
        if status != 0 {
            return Err(retain(&owner, -abi::errno::EIO));
        }
        owner.lock().phase = Phase::AliasRemoved;
    }
    let cap = {
        let mut held = owner.lock();
        held.phase = Phase::Reclaiming;
        held.claim.capability
    };
    let status = revoke(cap);
    let mut held = owner.lock();
    if status == 0 {
        held.phase = Phase::Retired;
        Ok(())
    } else if status == -abi::errno::EBUSY {
        held.phase = Phase::AliasRemoved;
        Err(status)
    } else {
        held.phase = Phase::Retained;
        Err(if status < 0 { status } else { -abi::errno::EIO })
    }
}
pub(super) fn retire(job: &super::gpu_endpoint::RetirementJob) -> Result<(), isize> {
    retire_with(
        &OWNER,
        job,
        || {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                kagiroi_compat_rt::sys_munmap(PARENT_VA, 4096)
                    .map(|()| 0)
                    .unwrap_or(-abi::errno::EIO)
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                -abi::errno::ENOSYS
            }
        },
        |cap| {
            native3(
                abi::syscall::SYS_EXO_REVOKE,
                &cap as *const _ as usize,
                0,
                0,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    #[test]
    fn mapped_stage_actual_owner_waiting_armed_closed_never_replays_publication() {
        let data = ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::MappedDmaClose,
            ..data()
        };
        let cell = Cell::new(None);
        let page: [AtomicU64; 512] = core::array::from_fn(|_| AtomicU64::new(0));
        deliver_with(
            &cell,
            data,
            || 17,
            claim,
            |_| 0,
            |words| initialize_atomic(&page, words),
            |_| 0,
        )
        .unwrap();
        assert_eq!(page[0].load(Ordering::Acquire), 0);
        publish_stage_with(&cell, data, 71, 7, 0x1000, |words| {
            publish_atomic(&page, words)
        })
        .unwrap();
        assert_eq!(page[0].load(Ordering::Acquire), 2);
        assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Armed);
        assert!(publish_stage_with(&cell, data, 71, 7, 0x1000, |_| panic!("ARM replay")).is_err());
        assert!(publish_with(&cell, data, 72, 7, |_| panic!("wrong nonce")).is_err());
        assert!(publish_with(&cell, data, 71, 8, |_| panic!("wrong projection")).is_err());
        publish_with(&cell, data, 71, 7, |words| publish_atomic(&page, words)).unwrap();
        assert_eq!(page[0].load(Ordering::Acquire), 4);
        assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Closed);
        assert!(publish_with(&cell, data, 71, 7, |_| panic!("CLOSE replay")).is_err());
    }
    fn data() -> ExecutionDataV3 {
        ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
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
    fn claim(resource: u32, rights: u32, out: &mut ClaimReceiptV1) -> isize {
        *out = ClaimReceiptV1::new(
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
        let held = cell.try_lock().unwrap();
        assert!(held.as_ref().unwrap().try_lock().is_some());
    }
    #[test]
    fn actual_atomic_publisher_changes_waiting_to_closed_once_and_preserves_page_tail() {
        let page: [AtomicU64; 512] = core::array::from_fn(|_| AtomicU64::new(u64::MAX));
        let waiting = StageV2 {
            guard_iova: 0,
            data: data(),
            nonce: 0,
            projection_generation: 0,
        }
        .encode();
        let closed = StageV2 {
            guard_iova: 0,
            data: data(),
            nonce: 71,
            projection_generation: 7,
        }
        .encode();
        assert!(initialize_atomic(&page, &waiting));
        assert_eq!(publish_atomic(&page, &closed), 0);
        assert!(readback_atomic(&page, &closed));
        assert!(
            page[WORDS..]
                .iter()
                .all(|word| word.load(Ordering::Relaxed) == 0)
        );
        assert_eq!(publish_atomic(&page, &closed), -abi::errno::EIO);
        assert!(readback_atomic(&page, &closed));
        let partial: [AtomicU64; 512] = core::array::from_fn(|_| AtomicU64::new(0));
        assert!(initialize_atomic(&partial, &waiting));
        partial[0].store(1, Ordering::Release);
        partial[3].store(71, Ordering::Relaxed);
        assert_eq!(publish_atomic(&partial, &closed), -abi::errno::EIO);
        assert_eq!(
            partial[0].load(Ordering::Acquire),
            1,
            "unknown partial writer is not restarted"
        );
    }
    #[test]
    fn stage_projection_and_partial_publication_hold_resources_without_replay() {
        for failure in 0..=4 {
            let cell = Cell::new(None);
            let result = deliver_with(
                &cell,
                data(),
                || {
                    unlocked(&cell);
                    17
                },
                claim,
                |_| {
                    unlocked(&cell);
                    if failure == 1 { -abi::errno::EIO } else { 0 }
                },
                |words| {
                    unlocked(&cell);
                    assert_eq!(StageV2::decode(words).unwrap().nonce, 0);
                    failure != 2
                },
                |_| {
                    unlocked(&cell);
                    if failure == 3 { -abi::errno::EIO } else { 0 }
                },
            );
            if (1..=3).contains(&failure) {
                assert!(result.is_err());
            } else {
                result.unwrap();
                let published = publish_with(&cell, data(), 71, 7, |words| {
                    unlocked(&cell);
                    assert_eq!(StageV2::decode(words).unwrap().nonce, 71);
                    if failure == 4 { -abi::errno::EIO } else { 0 }
                });
                if failure == 0 {
                    assert!(published.is_ok());
                } else {
                    assert!(published.is_err());
                }
            }
            let held = cell.lock();
            let owner = held.as_ref().unwrap().lock();
            assert_eq!(
                owner.phase,
                if failure == 0 {
                    Phase::Closed
                } else {
                    Phase::Retained
                }
            );
            assert_ne!(owner.claim.capability, CapToken::default());
            drop(owner);
            drop(held);
            assert!(
                deliver_with(
                    &cell,
                    data(),
                    || panic!("allocation replay"),
                    |_, _, _| panic!(),
                    |_| panic!(),
                    |_| panic!(),
                    |_| panic!()
                )
                .is_err()
            );
            assert!(publish_with(&cell, data(), 71, 7, |_| panic!("publication replay")).is_err());
        }
    }
    #[test]
    fn wrong_job_or_zero_nonce_never_writes_stage_page() {
        let cell = Cell::new(None);
        deliver_with(&cell, data(), || 17, claim, |_| 0, |_| true, |_| 0).unwrap();
        for (d, n, p) in [
            (
                ExecutionDataV3 {
                    mode: abi::gpu_arm::Mode::CpuClose,
                    spawn_seq: 3,
                    ..data()
                },
                71,
                7,
            ),
            (data(), 0, 7),
            (data(), 71, 0),
        ] {
            assert!(publish_with(&cell, d, n, p, |_| panic!("wrong publication")).is_err());
        }
        assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Waiting);
    }

    #[test]
    fn stage_parent_alias_is_removed_once_before_guarded_ram_revoke() {
        for closed in [false, true] {
            let cell = Cell::new(None);
            deliver_with(&cell, data(), || 17, claim, |_| 0, |_| true, |_| 0).unwrap();
            if closed {
                publish_with(&cell, data(), 71, 7, |_| 0).unwrap();
            }
            let job = super::super::gpu_endpoint::RetirementJob::for_test(
                data(),
                Default::default(),
                Default::default(),
                closed,
            );
            assert_eq!(
                retire_with(
                    &cell,
                    &job,
                    || {
                        unlocked(&cell);
                        0
                    },
                    |_| {
                        unlocked(&cell);
                        -abi::errno::EBUSY
                    }
                ),
                Err(-abi::errno::EBUSY)
            );
            assert_eq!(
                cell.lock().as_ref().unwrap().lock().phase,
                Phase::AliasRemoved
            );
            retire_with(
                &cell,
                &job,
                || panic!("known munmap replay"),
                |_| {
                    unlocked(&cell);
                    0
                },
            )
            .unwrap();
            retire_with(
                &cell,
                &job,
                || panic!("alias replay"),
                |_| panic!("revoke replay"),
            )
            .unwrap();
        }
        let cell = Cell::new(None);
        deliver_with(&cell, data(), || 17, claim, |_| 0, |_| true, |_| 0).unwrap();
        let job = super::super::gpu_endpoint::RetirementJob::for_test(
            data(),
            Default::default(),
            Default::default(),
            false,
        );
        assert!(
            retire_with(
                &cell,
                &job,
                || -abi::errno::EBUSY,
                |_| panic!("unknown alias permits revoke")
            )
            .is_err()
        );
        assert!(
            retire_with(
                &cell,
                &job,
                || panic!("unknown munmap replay"),
                |_| panic!()
            )
            .is_err()
        );
    }
}

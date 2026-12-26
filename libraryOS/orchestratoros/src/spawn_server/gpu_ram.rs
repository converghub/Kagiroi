//! Parent-owned RAM preparation before GPU DMA/activation. The retained owner
//! is installed before allocation; partial output never permits another attempt.
#![allow(unsafe_code)]
use abi::{
    capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1},
    iommu_control as wire,
};
use alloc::{sync::Arc, vec::Vec};
use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Reserved,
    Allocating,
    Observing,
    Projecting,
    Mapping,
    Mapped,
    MappingRelease,
    Unmapping,
    Unmapped,
    CpuRetiring,
    PageRevoke,
    Retired,
    Retained,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Invalid,
    AlreadyAttempted,
    Allocation,
    Observation,
    Projection,
    Mapping,
    Reply,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub(super) target_pid: u32,
    pub(super) cpu_base: u64,
    pub(super) iova: u64,
    pub(super) page_count: u32,
    pub(super) mapping_generation: u64,
}

struct Owner {
    phase: Phase,
    target_pid: u32,
    target_root: CapToken, // borrowed from the actual still-owned ProcCap
    cpu_base: u64,
    root: wire::Reply,
    binding: wire::Reply,
    allocation: Option<isize>,
    receipts: Vec<ClaimReceiptV1>,
    observations: Vec<Option<isize>>,
    caps: Vec<CapToken>,
    projections: Vec<Option<libos_common::Result<()>>>,
    request: Option<wire::MapRunRequestV2>,
    map_status: Option<isize>,
    map_reply: wire::MapRunReplyV2,
    retired_pages: usize,
}
type Cell = Mutex<Option<Arc<Mutex<Owner>>>>;
static OWNER: Cell = Mutex::new(None);

fn control_shape(reply: &wire::Reply, kind: u32) -> bool {
    reply.canonical()
        && reply.kind == kind
        && reply.capability.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
        && reply.capability.res_id & 0x0fff_ffff != 0
        && reply.capability.rights == wire::RIGHTS
        && reply.capability.mac != 0
}
impl Owner {
    fn reserve(
        pid: u32,
        target: CapToken,
        count: usize,
        cpu_base: u64,
        root: wire::Reply,
        binding: wire::Reply,
    ) -> Result<Self, Error> {
        if !abi::proc::is_dynamic_pid_v1(pid)
            || target.res_id
                != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0
            || target.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || target.mac == 0
            || count == 0
            || count > abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1
            || cpu_base % 4096 != 0
            || cpu_base < 0x0000_0003_0000_0000
            || cpu_base
                .checked_add(count as u64 * 4096)
                .is_none_or(|end| end > 0x0000_0003_8000_0000)
            || !control_shape(&root, wire::KIND_ROOT)
            || !control_shape(&binding, wire::KIND_BINDING)
            || binding.endpoint_generation == 0
            || binding.domain_generation == 0
            || binding.binding_generation == 0
            || binding.hardware_domain == 0
        {
            return Err(Error::Invalid);
        }
        let mut receipts = Vec::new();
        receipts
            .try_reserve_exact(count)
            .map_err(|_| Error::Allocation)?;
        receipts.resize(count, ClaimReceiptV1::default());
        let mut observations = Vec::new();
        observations
            .try_reserve_exact(count)
            .map_err(|_| Error::Allocation)?;
        observations.resize(count, None);
        let mut caps = Vec::new();
        caps.try_reserve_exact(count)
            .map_err(|_| Error::Allocation)?;
        let mut projections = Vec::new();
        projections
            .try_reserve_exact(count)
            .map_err(|_| Error::Allocation)?;
        projections.resize(count, None);
        Ok(Self {
            phase: Phase::Reserved,
            target_pid: pid,
            target_root: target,
            cpu_base,
            root,
            binding,
            allocation: None,
            receipts,
            observations,
            caps,
            projections,
            request: None,
            map_status: None,
            map_reply: wire::MapRunReplyV2::default(),
            retired_pages: 0,
        })
    }
    fn retain(&mut self, error: Error) -> Result<View, Error> {
        self.phase = Phase::Retained;
        Err(error)
    }
    fn view(&self) -> Result<View, Error> {
        if self.phase != Phase::Mapped {
            return Err(Error::AlreadyAttempted);
        }
        Ok(View {
            target_pid: self.target_pid,
            cpu_base: self.cpu_base,
            iova: self.map_reply.iova,
            page_count: self.map_reply.page_count,
            mapping_generation: self.map_reply.mapping_generation,
        })
    }
}

// The input target authority is supplied only by the production ProcCap adapter
// below. Test callbacks observe protocol decisions, never prove MAC authority.
fn prepare_with(
    global: &Cell,
    pid: u32,
    target: CapToken,
    count: usize,
    cpu_base: u64,
    root: wire::Reply,
    binding: wire::Reply,
    allocate: impl FnOnce(usize) -> isize,
    mut observe: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
    mut project: impl FnMut(CapToken, u64) -> libos_common::Result<()>,
    map: impl FnOnce(&wire::MapRunRequestV2, &mut wire::MapRunReplyV2) -> isize,
) -> Result<View, Error> {
    let owner = {
        let mut slot = global.lock();
        if slot.is_some() {
            return Err(Error::AlreadyAttempted);
        }
        let owner = Arc::new(Mutex::new(Owner::reserve(
            pid, target, count, cpu_base, root, binding,
        )?));
        *slot = Some(Arc::clone(&owner));
        owner
    };
    owner.lock().phase = Phase::Allocating;
    let allocated = allocate(count);
    owner.lock().allocation = Some(allocated);
    let first = u32::try_from(allocated).ok().filter(|first| {
        *first != 0
            && *first >> 28 == 0
            && first
                .checked_add(count as u32 - 1)
                .is_some_and(|last| last >> 28 == 0)
    });
    let Some(first) = first else {
        return owner.lock().retain(Error::Allocation);
    };
    owner.lock().phase = Phase::Observing;
    let rights = abi::syscall::UnmappedRamModeV1::Shared.rights();
    for ordinal in 0..count {
        let mut receipt = ClaimReceiptV1::default();
        let result = observe(first + ordinal as u32, rights, &mut receipt);
        let mut held = owner.lock();
        held.receipts[ordinal] = receipt;
        held.observations[ordinal] = Some(result);
        if result != 0
            || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || receipt.capability.res_id != first + ordinal as u32
            || receipt.capability.rights != rights
        {
            return held.retain(Error::Observation);
        }
        held.caps.push(receipt.capability);
    }
    owner.lock().phase = Phase::Projecting;
    for ordinal in 0..count {
        let cap = owner.lock().caps[ordinal];
        let result = project(cap, cpu_base + ordinal as u64 * 4096);
        let ok = result.is_ok();
        let mut held = owner.lock();
        held.projections[ordinal] = Some(result);
        if !ok {
            return held.retain(Error::Projection);
        }
    }
    let request = {
        let mut held = owner.lock();
        held.phase = Phase::Mapping;
        // The global owner keeps this heap address stable. Its fixed-capacity
        // vector is frozen before the syscall; no lock crosses any syscall.
        let request = wire::MapRunRequestV2 {
            version: wire::VERSION,
            size: 56,
            flags: 0,
            root: held.root.capability,
            binding: held.binding.capability,
            page_caps_ptr: held.caps.as_ptr() as u64,
            page_count: count as u32,
            reserved0: 0,
        };
        held.request = Some(request);
        request
    };
    let mut reply = wire::MapRunReplyV2::default();
    let status = map(&request, &mut reply);
    let mut held = owner.lock();
    held.map_status = Some(status);
    held.map_reply = reply;
    if status != 0 {
        return held.retain(Error::Mapping);
    }
    let control = reply.control;
    if !reply.canonical()
        || reply.page_count as usize != count
        || reply.iova != u64::from(first) * 4096
        || control.endpoint != binding.endpoint
        || control.endpoint_generation != binding.endpoint_generation
        || control.hardware_domain != binding.hardware_domain
        || control.domain_generation != binding.domain_generation
        || control.binding_generation != binding.binding_generation
    {
        return held.retain(Error::Reply);
    }
    held.phase = Phase::Mapped;
    held.view()
}

/// Called with a committed, still-owned actual child before scheduler publish.
/// Root/binding remain owned by the creator. This returns CPU/IOVA data only;
/// GPU admission and activation are separate requirements.
pub(super) fn prepare_for_child(
    proc: &ioos::proc::ProcCap,
    count: usize,
    cpu_base: u64,
    root: wire::Reply,
    binding: wire::Reply,
    progress: &mut super::gpu_progress::Observer<'_>,
) -> Result<View, Error> {
    let target = proc
        .bind_exact_mapping_target(proc.pid())
        .map_err(|_| Error::Invalid)?;
    target.revalidate_exact().map_err(|_| Error::Invalid)?;
    let progress = core::cell::RefCell::new(progress);
    let claim_ordinal = core::cell::Cell::new(0u32);
    use super::gpu_progress::{Point, sampled};
    use abi::gpu_progress as gp;
    prepare_with(
        &OWNER,
        target.pid(),
        *target.root_authority(),
        count,
        cpu_base,
        root,
        binding,
        |count| {
            progress.borrow_mut()(Point::enter(gp::ALLOCATE, 0));
            let result = native3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                count,
                abi::syscall::UnmappedRamModeV1::Shared as usize,
                0,
            );
            progress.borrow_mut()(Point::returned(gp::ALLOCATE, 0, result));
            result
        },
        |resource, rights, receipt| {
            let ordinal = claim_ordinal.get();
            claim_ordinal.set(ordinal + 1);
            if sampled(ordinal, count) {
                progress.borrow_mut()(Point::enter(gp::CLAIM, ordinal));
            }
            let result = native3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                receipt as *mut ClaimReceiptV1 as usize,
            );
            if sampled(ordinal, count) || result != 0 {
                progress.borrow_mut()(Point::returned(gp::CLAIM, ordinal, result));
            }
            result
        },
        |cap, address| {
            let ordinal = ((address - cpu_base) / 4096) as u32;
            if sampled(ordinal, count) {
                progress.borrow_mut()(Point::enter(gp::CPU_MAP, ordinal));
            }
            let result = ioos::proc::map_page(
                proc,
                &cap,
                address as *mut u8,
                ioos::mem::PagePerm::R | ioos::mem::PagePerm::W,
            );
            if sampled(ordinal, count) || result.is_err() {
                progress.borrow_mut()(Point::returned(
                    gp::CPU_MAP,
                    ordinal,
                    super::gpu_progress::libos_status(&result),
                ));
            }
            result
        },
        |request, reply| {
            progress.borrow_mut()(Point::enter(gp::MAP_RUN, 0));
            let result = native3(
                abi::syscall::SYS_EXO_IOMMU_MAP_RUN_V2,
                request as *const wire::MapRunRequestV2 as usize,
                reply as *mut wire::MapRunReplyV2 as usize,
                0,
            );
            progress.borrow_mut()(Point::returned(gp::MAP_RUN, 0, result));
            result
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

fn matches_job(held: &Owner, job: &super::gpu_endpoint::RetirementJob) -> bool {
    let data = job.data();
    held.target_pid == data.pid
        && held.cpu_base == super::gpu_endpoint::RAM_BASE
        && held.map_reply.iova == data.ram_iova
        && held.map_reply.page_count == data.ram_pages
        && held.map_reply.mapping_generation == data.ram_mapping_generation
        && job.matches_control(&held.root, &held.binding)
}
fn retire_mapping_with(
    cell: &Cell,
    job: &super::gpu_endpoint::RetirementJob,
    mut release: impl FnMut(&wire::Request) -> (isize, wire::Reply),
) -> Result<(), isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    let unmap = {
        let mut held = owner.lock();
        if !matches_job(&held, job) {
            return Err(-abi::errno::EPERM);
        }
        if held.phase == Phase::Mapped && !job.probe_closed() {
            held.phase = Phase::Unmapping;
            let mut request = wire::Request::new(wire::UNMAP_PAGE);
            request.root = held.root.capability;
            request.first = held.map_reply.control.capability;
            Some(request)
        } else {
            None
        }
    };
    if let Some(request) = unmap {
        let (status, reply) = release(&request);
        let mut held = owner.lock();
        if status == -abi::errno::EBUSY {
            held.phase = Phase::Mapped;
            return Err(status);
        }
        if status != 0 || !reply.canonical() || reply.kind != wire::KIND_MAPPING {
            held.phase = Phase::Retained;
            return Err(if status < 0 { status } else { -abi::errno::EIO });
        }
        held.phase = Phase::Unmapped;
    }
    let request = {
        let mut held = owner.lock();
        if !matches_job(&held, job) {
            return Err(-abi::errno::EPERM);
        }
        if matches!(
            held.phase,
            Phase::CpuRetiring | Phase::PageRevoke | Phase::Retired
        ) {
            return Ok(());
        }
        if !(held.phase == Phase::Unmapped || held.phase == Phase::Mapped && job.probe_closed()) {
            return Err(-abi::errno::EIO);
        }
        held.phase = Phase::MappingRelease;
        let mut request = wire::Request::new(wire::RELEASE);
        request.root = held.root.capability;
        request.first = held.map_reply.control.capability;
        request
    };
    let (status, reply) = release(&request);
    let mut held = owner.lock();
    if status == -abi::errno::EBUSY {
        held.phase = Phase::Unmapped;
        return Err(status);
    }
    if status != 0 || !reply.canonical() || reply.kind != wire::KIND_MAPPING {
        held.phase = Phase::Retained;
        return Err(if status < 0 { status } else { -abi::errno::EIO });
    }
    held.phase = Phase::CpuRetiring;
    Ok(())
}
fn retire_pages_with(
    cell: &Cell,
    job: &super::gpu_endpoint::RetirementJob,
    mut revoke: impl FnMut(CapToken) -> isize,
) -> Result<(), isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    loop {
        let cap = {
            let mut held = owner.lock();
            if !matches_job(&held, job) {
                return Err(-abi::errno::EPERM);
            }
            if held.phase == Phase::Retired {
                return Ok(());
            }
            if held.phase != Phase::CpuRetiring {
                return Err(-abi::errno::EIO);
            }
            let Some(cap) = held.caps.get(held.retired_pages).copied() else {
                held.phase = Phase::Retired;
                return Ok(());
            };
            held.phase = Phase::PageRevoke;
            cap
        };
        let status = revoke(cap);
        let mut held = owner.lock();
        if status == 0 {
            held.retired_pages += 1;
            held.phase = Phase::CpuRetiring;
        } else if status == -abi::errno::EBUSY {
            held.phase = Phase::CpuRetiring;
            return Err(status);
        } else {
            held.phase = Phase::Retained;
            return Err(if status < 0 { status } else { -abi::errno::EIO });
        }
    }
}
pub(super) fn retire_mapping(job: &super::gpu_endpoint::RetirementJob) -> Result<(), isize> {
    retire_mapping_with(&OWNER, job, |request| {
        let mut reply = wire::Reply::empty();
        let status = native3(
            abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
            request as *const _ as usize,
            &mut reply as *mut _ as usize,
            0,
        );
        (status, reply)
    })
}
pub(super) fn retire_pages(job: &super::gpu_endpoint::RetirementJob) -> Result<(), isize> {
    retire_pages_with(&OWNER, job, |cap| {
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
    const PID: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 27;
    const BASE: u64 = 0x0000_0003_5000_0000;
    const FIRST: u32 = 0x12340;
    fn target() -> CapToken {
        CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, PID).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 91,
        }
    }
    fn control(kind: u32, resource: u32) -> wire::Reply {
        let mut reply = wire::Reply::empty();
        reply.kind = kind;
        reply.capability = CapToken {
            res_id: 0xf0000000 | resource,
            rights: wire::RIGHTS,
            mac: u64::from(resource) + 11,
        };
        if kind == wire::KIND_BINDING {
            reply.endpoint = 24;
            reply.endpoint_generation = 2;
            reply.hardware_domain = 7;
            reply.domain_generation = 3;
            reply.binding_generation = 4;
        }
        reply
    }
    fn observe(resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
        *receipt = ClaimReceiptV1::new(
            CapToken {
                res_id: resource,
                rights,
                mac: u64::from(resource) + 17,
            },
            ClaimDispositionV1::AlreadyOwnedByCaller,
        );
        0
    }
    fn mapped(request: &wire::MapRunRequestV2, reply: &mut wire::MapRunReplyV2) -> isize {
        assert!(request.canonical());
        let mut info = control(wire::KIND_BINDING, 2);
        info.kind = wire::KIND_MAPPING;
        info.capability = control(wire::KIND_MAPPING, 3).capability;
        info.backend_incarnation = 5;
        *reply = wire::MapRunReplyV2 {
            control: info,
            iova: u64::from(FIRST) * 4096,
            page_count: request.page_count,
            reserved0: 0,
            mapping_generation: 6,
        };
        0
    }
    fn retirement_fixture(closed: bool) -> (Cell, super::super::gpu_endpoint::RetirementJob) {
        let cell = Cell::new(None);
        let root = control(wire::KIND_ROOT, 1);
        let binding = control(wire::KIND_BINDING, 2);
        let view = prepare_with(
            &cell,
            PID,
            target(),
            1024,
            BASE,
            root,
            binding,
            |_| FIRST as isize,
            observe,
            |_, _| Ok(()),
            mapped,
        )
        .unwrap();
        let data = libos_common::virtio::gpu_probe::ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: PID,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: view.iova,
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
            ram_mapping_generation: view.mapping_generation,
        };
        let job = super::super::gpu_endpoint::RetirementJob::for_test(data, root, binding, closed);
        (cell, job)
    }
    #[test]
    fn ram_unmap_release_and_page_cursors_never_repeat_successful_effects() {
        for closed in [false, true] {
            let (cell, job) = retirement_fixture(closed);
            let mut operations = alloc::vec::Vec::new();
            let result = retire_mapping_with(&cell, &job, |request| {
                unlocked(&cell);
                operations.push(request.operation);
                (
                    if request.operation == wire::RELEASE {
                        -abi::errno::EBUSY
                    } else {
                        0
                    },
                    control(wire::KIND_MAPPING, 3),
                )
            });
            assert_eq!(result, Err(-abi::errno::EBUSY));
            assert_eq!(
                operations,
                if closed {
                    alloc::vec![wire::RELEASE]
                } else {
                    alloc::vec![wire::UNMAP_PAGE, wire::RELEASE]
                }
            );
            retire_mapping_with(&cell, &job, |request| {
                unlocked(&cell);
                assert_eq!(request.operation, wire::RELEASE);
                (0, control(wire::KIND_MAPPING, 3))
            })
            .unwrap();
            retire_mapping_with(&cell, &job, |_| panic!("mapping release replay")).unwrap();
            let mut revoked = alloc::vec::Vec::new();
            assert_eq!(
                retire_pages_with(&cell, &job, |cap| {
                    unlocked(&cell);
                    revoked.push(cap.res_id);
                    if cap.res_id == FIRST + 1 {
                        -abi::errno::EBUSY
                    } else {
                        0
                    }
                }),
                Err(-abi::errno::EBUSY)
            );
            assert_eq!(revoked, [FIRST, FIRST + 1]);
            retire_pages_with(&cell, &job, |cap| {
                unlocked(&cell);
                let resource = cap.res_id;
                assert_ne!(resource, FIRST);
                revoked.push(resource);
                0
            })
            .unwrap();
            assert_eq!(revoked.len(), 1025);
            assert_eq!(cell.lock().as_ref().unwrap().lock().retired_pages, 1024);
            retire_pages_with(&cell, &job, |_| panic!("page revoke replay")).unwrap();
        }
    }
    #[test]
    fn ram_unknown_revoke_preserves_remaining_pages_without_replay() {
        let (cell, job) = retirement_fixture(true);
        retire_mapping_with(&cell, &job, |_| (0, control(wire::KIND_MAPPING, 3))).unwrap();
        assert!(
            retire_pages_with(&cell, &job, |cap| if cap.res_id == FIRST + 1 {
                -abi::errno::EIO
            } else {
                0
            })
            .is_err()
        );
        {
            let slot = cell.lock();
            let held = slot.as_ref().unwrap().lock();
            assert_eq!(held.retired_pages, 1);
            assert_eq!(held.caps.len(), 1024);
        }
        assert!(retire_pages_with(&cell, &job, |_| panic!("unknown page revoke replay")).is_err());
    }
    fn unlocked(global: &Cell) {
        let slot = global
            .try_lock()
            .expect("global lock must not cross a callback");
        let owner = slot.as_ref().expect("owner installed before effects");
        assert!(
            owner.try_lock().is_some(),
            "inner lock must not cross a callback"
        );
    }
    #[test]
    fn all_pages_are_observed_and_cpu_projected_before_one_run_submission() {
        for count in [2, 900, abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1] {
            let global = Cell::new(None);
            let observations = Counter::new(0);
            let projections = Counter::new(0);
            let view = prepare_with(
                &global,
                PID,
                target(),
                count,
                BASE,
                control(wire::KIND_ROOT, 1),
                control(wire::KIND_BINDING, 2),
                |requested| {
                    unlocked(&global);
                    assert_eq!(requested, count);
                    isize::try_from(FIRST).unwrap()
                },
                |resource, rights, receipt| {
                    unlocked(&global);
                    assert_eq!(resource, FIRST + observations.get() as u32);
                    observations.set(observations.get() + 1);
                    observe(resource, rights, receipt)
                },
                |cap, address| {
                    unlocked(&global);
                    let resource = cap.res_id;
                    assert_eq!(resource, FIRST + projections.get() as u32);
                    assert_eq!(address, BASE + projections.get() as u64 * 4096);
                    projections.set(projections.get() + 1);
                    Ok(())
                },
                |request, reply| {
                    unlocked(&global);
                    assert_eq!(observations.get(), count);
                    assert_eq!(projections.get(), count);
                    mapped(request, reply)
                },
            )
            .unwrap();
            assert_eq!(view.page_count as usize, count);
            assert_eq!(view.cpu_base, BASE);
            let slot = global.lock();
            let owner = slot.as_ref().unwrap().lock();
            assert_eq!(owner.phase, Phase::Mapped);
            assert_eq!(owner.caps.len(), count);
            assert_eq!(owner.target_root, target());
        }
    }
    #[test]
    fn each_partial_outcome_is_retained_and_cannot_allocate_or_submit_again() {
        for failure in 0..6 {
            let global = Cell::new(None);
            let allocation_calls = Counter::new(0);
            let projected = Counter::new(0);
            let map_calls = Counter::new(0);
            let result = prepare_with(
                &global,
                PID,
                target(),
                2,
                BASE,
                control(wire::KIND_ROOT, 1),
                control(wire::KIND_BINDING, 2),
                |_| {
                    allocation_calls.set(allocation_calls.get() + 1);
                    if failure == 0 {
                        -abi::errno::EIO
                    } else {
                        FIRST as isize
                    }
                },
                |res, rights, receipt| {
                    let status = observe(res, rights, receipt);
                    if failure == 1 && res == FIRST + 1 {
                        receipt.capability.res_id += 1;
                    }
                    if failure == 2 && res == FIRST + 1 {
                        -abi::errno::EIO
                    } else {
                        status
                    }
                },
                |_, _| {
                    projected.set(projected.get() + 1);
                    if failure == 3 && projected.get() == 2 {
                        Err(libos_common::Error::IOError)
                    } else {
                        Ok(())
                    }
                },
                |req, reply| {
                    map_calls.set(map_calls.get() + 1);
                    mapped(req, reply);
                    if failure == 4 {
                        -abi::errno::EIO
                    } else {
                        reply.iova += 4096;
                        0
                    }
                },
            );
            assert!(result.is_err());
            assert_eq!(allocation_calls.get(), 1);
            let slot = global.lock();
            let owner = slot.as_ref().unwrap().lock();
            assert_eq!(owner.phase, Phase::Retained);
            assert!(owner.allocation.is_some());
            if failure >= 3 {
                assert_eq!(owner.caps.len(), 2);
            }
            if failure >= 4 {
                assert_eq!(owner.map_status.is_some(), true);
                assert!(owner.map_reply.control.capability != CapToken::default());
            }
            drop(owner);
            drop(slot);
            let retry = prepare_with(
                &global,
                PID,
                target(),
                2,
                BASE,
                control(wire::KIND_ROOT, 1),
                control(wire::KIND_BINDING, 2),
                |_| panic!("allocation replay"),
                |_, _, _| panic!("observation replay"),
                |_, _| panic!("projection replay"),
                |_, _| panic!("MAP replay"),
            );
            assert_eq!(retry, Err(Error::AlreadyAttempted));
            assert_eq!(map_calls.get(), usize::from(failure >= 4));
        }
    }
    #[test]
    fn invalid_shape_never_installs_or_allocates_an_owner() {
        for count in [0, abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 + 1] {
            let global = Cell::new(None);
            assert_eq!(
                prepare_with(
                    &global,
                    PID,
                    target(),
                    count,
                    BASE,
                    control(wire::KIND_ROOT, 1),
                    control(wire::KIND_BINDING, 2),
                    |_| panic!("invalid allocation"),
                    |_, _, _| 0,
                    |_, _| Ok(()),
                    |_, _| 0
                ),
                Err(Error::Invalid)
            );
            assert!(global.lock().is_none());
        }
    }
}

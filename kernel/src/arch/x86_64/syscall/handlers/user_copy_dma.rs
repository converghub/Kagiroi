fn copy_bytes_from_user(
    phys_off: VirtAddr,
    src_uva: usize,
    offset: usize,
    buf: &mut [u8],
) -> Result<(), ()> {
    let (root, _) = x86_64::registers::control::Cr3::read();
    crate::arch::x86_64::paging::copy_bytes_from_user_at_checked(
        root.start_address(),
        phys_off,
        src_uva,
        offset,
        buf,
    )
}

fn copy_bytes_to_user_at(
    phys_off: VirtAddr,
    root_cr3: PhysAddr,
    dst_uva: usize,
    offset: usize,
    bytes: &[u8],
) -> Result<(), ()> {
    crate::arch::x86_64::paging::copy_bytes_to_user_at_checked(
        root_cr3, phys_off, dst_uva, offset, bytes,
    )
}

fn copy_bytes_from_user_at(
    phys_off: VirtAddr,
    root_cr3: PhysAddr,
    src_uva: usize,
    offset: usize,
    buf: &mut [u8],
) -> Result<(), ()> {
    crate::arch::x86_64::paging::copy_bytes_from_user_at_checked(
        root_cr3, phys_off, src_uva, offset, buf,
    )
}

pub(super) fn sys_exo_reclaim_poll(
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if out_ptr == 0 || out_len < core::mem::size_of::<ExoReclaimRequestV1>() {
        return (-EINVAL) as usize;
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    match crate::memory::reclaim::poll_request() {
        Ok(req) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &req as *const ExoReclaimRequestV1 as *const u8,
                    core::mem::size_of::<ExoReclaimRequestV1>(),
                )
            };
            if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
                return (-EINVAL) as usize;
            }
            0
        }
        Err(crate::memory::reclaim::PollError::NoRequest) => (-EAGAIN) as usize,
    }
}

pub(super) fn sys_exo_reclaim_release(
    session_id: usize,
    entries_ptr: usize,
    count: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if count > 0 && entries_ptr == 0 {
        return (-EINVAL) as usize;
    }
    if count > 4096 {
        return (-EINVAL) as usize;
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);

    let mut entries = Vec::with_capacity(count);
    entries.resize(
        count,
        ExoReclaimReleaseV1 {
            res_id: 0,
            flags: 0,
            swap_token: 0,
        },
    );

    if count > 0 {
        let (parent_cr3_frame, _) = x86_64::registers::control::Cr3::read();
        let parent_cr3 = parent_cr3_frame.start_address();
        let raw = unsafe {
            core::slice::from_raw_parts_mut(
                entries.as_mut_ptr() as *mut u8,
                count * core::mem::size_of::<ExoReclaimReleaseV1>(),
            )
        };
        if copy_from_parent_uva(parent_cr3, phys_off, entries_ptr, raw).is_err() {
            return (-EINVAL) as usize;
        }
    }

    let Some(caller_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    match crate::memory::reclaim::release_pages(session_id as u32, &entries, caller_pid) {
        Ok(released) => released as usize,
        Err(crate::memory::reclaim::ReleaseError::NoSession) => (-EAGAIN) as usize,
        Err(crate::memory::reclaim::ReleaseError::InvalidSession) => (-EINVAL) as usize,
        Err(crate::memory::reclaim::ReleaseError::InvalidResource) => (-EINVAL) as usize,
        Err(crate::memory::reclaim::ReleaseError::NotOwner) => (-EPERM) as usize,
    }
}

pub(super) fn sys_exo_reclaim_status(
    session_id: usize,
    status_flags: usize,
    released_pages: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    match crate::memory::reclaim::update_status(
        session_id as u32,
        status_flags as u32,
        released_pages as u32,
    ) {
        Ok(()) => 0,
        Err(crate::memory::reclaim::StatusError::NoSession) => (-EAGAIN) as usize,
        Err(crate::memory::reclaim::StatusError::InvalidSession) => (-EINVAL) as usize,
    }
}

pub(super) fn sys_exo_proc_stats(
    header_uva: usize,
    entries_uva: usize,
    capacity: usize,
    mode: usize,
    reserved0: usize,
    reserved1: usize,
) -> usize {
    if reserved0 != 0 || reserved1 != 0 {
        return (-(abi::errno::EINVAL as isize)) as usize;
    }
    // The x86 selector does not produce this observation. An unsupported
    // mode must never succeed with a zero-filled or inferred guard tuple.
    if mode as u64 != abi::dispatch_wait::PROC_STATS_MODE_V1 {
        return (-(abi::errno::ENOSYS as isize)) as usize;
    }
    use crate::arch::x86_64::cpu::MAX_CORE;
    use crate::sched::{ProcRuntimeStats, pid_runtime_stats};
    use abi::proc::{ProcStatEntryV1, ProcStateV1, ProcStatsSnapshotV1, SNAPSHOT_VERSION_V1};

    let log_snapshot = !PROC_STATS_LOGGED.load(AtomicOrdering::Acquire);
    let log_count = PROC_STATS_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let log_header = log_snapshot || (log_count % PROC_STATS_LOG_INTERVAL == 0);
    if log_header {
        serial_println!(
            "[PROC] sys_exo_proc_stats header=0x{:x} entries=0x{:x} cap={}",
            header_uva,
            entries_uva,
            capacity
        );
    }

    if header_uva == 0 {
        return usize::MAX;
    }

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return usize::MAX,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);

    let entry_size = core::mem::size_of::<ProcStatEntryV1>();
    let max_capacity = crate::proc::MAX_ENVS;
    let capped_capacity = core::cmp::min(capacity, max_capacity);

    let mut running_pid_per_core = [0u32; MAX_CORE];
    let mut running_mask = [false; MAX_CORE];
    for core in 0..MAX_CORE {
        if let Some(pid) = crate::proc::current_pid_for_core(core) {
            running_pid_per_core[core] = pid;
            running_mask[core] = true;
        }
    }

    let mut logged_entries = 0usize;
    const LOG_LIMIT: usize = 16;
    let mut total_slots: u32 = 0;

    let mut active_count = 0u32;
    let mut running_count = 0u32;
    let mut returned = 0usize;
    let mut truncated = 0u32;

    x86_64::instructions::interrupts::without_interrupts(|| {
        let table = crate::proc::PROC_TABLE.lock();
        total_slots = table.capacity() as u32;
        table.for_each_active_including_reserved(|pid, entry, _gen, _slot_idx| {
            active_count = active_count.saturating_add(1);
            let mut running_core: i16 = -1;
            for core in 0..MAX_CORE {
                if running_mask[core] && running_pid_per_core[core] == pid {
                    running_core = core as i16;
                    break;
                }
            }
            let stats = pid_runtime_stats(pid).unwrap_or(ProcRuntimeStats::default());
            let wait_blocked = crate::sched::waitset::is_blocked(pid);
            let state = if running_core >= 0 {
                running_count = running_count.saturating_add(1);
                ProcStateV1::Running
            } else if wait_blocked {
                ProcStateV1::Dormant
            } else if stats.ticks_total > 0 {
                ProcStateV1::Runnable
            } else {
                ProcStateV1::Dormant
            };

            if entries_uva == 0 || capped_capacity == 0 || returned >= capped_capacity {
                truncated = truncated.saturating_add(1);
                return;
            }

            let record = ProcStatEntryV1 {
                pid,
                state,
                current_core: running_core,
                reserved0: 0,
                linux_tgid: pid,
                total_ticks: stats.ticks_total,
                last_run_tick: stats.last_run_tick,
                cr3_phys: entry.cr3_phys,
                entry_point: entry.entry,
            };

            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &record as *const ProcStatEntryV1 as *const u8,
                    entry_size,
                )
            };
            if copy_bytes_to_user(phys_off, entries_uva, returned * entry_size, bytes).is_ok() {
                returned += 1;
                if log_snapshot && logged_entries < LOG_LIMIT {
                    logged_entries += 1;
                    serial_println!(
                        "[PROC] pid={} state={:?} core={} ticks={} last={} cr3=0x{:x} entry=0x{:x}",
                        record.pid,
                        record.state,
                        record.current_core,
                        record.total_ticks,
                        record.last_run_tick,
                        record.cr3_phys,
                        record.entry_point
                    );
                }
            } else {
                truncated = truncated.saturating_add(1);
            }
        });
    });

    let snapshot = ProcStatsSnapshotV1 {
        version: SNAPSHOT_VERSION_V1,
        total_slots,
        active_count,
        returned_count: returned as u32,
        running_count,
        truncated_count: truncated,
        scheduler_ticks: SCHED_TICK_COUNT.load(AtomicOrdering::Relaxed),
        reserved0: 0,
    };

    let snapshot_bytes = unsafe {
        core::slice::from_raw_parts(
            &snapshot as *const ProcStatsSnapshotV1 as *const u8,
            core::mem::size_of::<ProcStatsSnapshotV1>(),
        )
    };

    if copy_bytes_to_user(phys_off, header_uva, 0, snapshot_bytes).is_err() {
        return usize::MAX;
    }

    if log_snapshot {
        serial_println!(
            "[PROC] snapshot summary active={} returned={} running={} truncated={} ticks={}",
            active_count,
            returned,
            running_count,
            truncated,
            snapshot.scheduler_ticks
        );
        PROC_STATS_LOGGED.store(true, AtomicOrdering::Release);
        for core in 0..MAX_CORE {
            if running_mask[core] {
                let pid = running_pid_per_core[core];
                if pid != 0 {
                    serial_println!("[PROC] running core={} pid={} ", core, pid);
                }
            }
        }
    }

    returned
}

pub(super) fn sys_cap_query(
    pid: usize,
    out_ptr: usize,
    capacity: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::table;
    use abi::capability::CapabilityInfoV1;

    const EINVAL: isize = 22;
    const ESRCH: isize = 3;

    if out_ptr == 0 || capacity == 0 {
        return (-EINVAL) as usize;
    }

    let target_pid = if pid == 0 {
        let Some(current_pid) = crate::proc::current_pid() else {
            return (-EPERM) as usize;
        };
        current_pid
    } else {
        let Ok(pid) = u32::try_from(pid) else {
            return (-EINVAL) as usize;
        };
        pid
    };

    if target_pid == 0 {
        return (-ESRCH) as usize;
    }

    let (snapshot, total) = match table::snapshot_owned_v1(target_pid, capacity) {
        Ok(snapshot) => snapshot,
        Err(_) => return (-(abi::errno::ENOMEM as isize)) as usize,
    };

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    for (idx, slot) in snapshot.iter().copied().enumerate() {
        let info = CapabilityInfoV1 {
            res_id: slot.cap.res_id,
            rights: slot.cap.rights,
            namespace: slot.namespace,
            domain: slot.domain,
            reserved: 0,
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&info as *const CapabilityInfoV1).cast::<u8>(),
                core::mem::size_of::<CapabilityInfoV1>(),
            )
        };
        let Some(offset) = idx.checked_mul(core::mem::size_of::<CapabilityInfoV1>()) else {
            return (-EINVAL) as usize;
        };
        if copy_bytes_to_user(phys_off, out_ptr, offset, bytes).is_err() {
            return (-EINVAL) as usize;
        }
    }

    total
}

pub(super) fn sys_reenable_irq1(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    trace!("[KERNEL] sys_reenable_irq1 called");
    crate::drivers::keyboard::reenable_irq1();
    trace!("[KERNEL] sys_reenable_irq1 completed");
    0
}

pub(super) fn sys_exo_reset_ring(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    trace!("[KERNEL] sys_exo_reset_ring called");

    let Some(caller_pid) = crate::proc::current_pid() else {
        return 1;
    };
    if !crate::event::exo_reset_keyboard_ring(caller_pid) {
        return 1;
    }

    trace!("[KERNEL] sys_exo_reset_ring completed");
    0
}

pub(super) fn sys_exo_force_rebind_ring(
    ring_uva: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    crate::serial_println!(
        "[KERNEL] sys_exo_force_rebind_ring enter ring_uva=0x{:x}",
        ring_uva
    );

    let Some(caller_pid) = crate::proc::current_pid() else {
        return 1;
    };
    let Some(_runtime_generation) =
        crate::sched::config::begin_runtime_generation_operation(caller_pid)
    else {
        return 1;
    };

    use x86_64::VirtAddr;

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => {
            crate::serial_println!("[KERNEL] sys_exo_force_rebind_ring no boot_info");
            return 1;
        }
    };
    let phys_offset = VirtAddr::new(boot_info.physical_memory_offset);
    if !crate::event::force_rebind_keyboard_ring(caller_pid, ring_uva as u64, phys_offset) {
        return 1;
    }
    crate::serial_println!(
        "[KERNEL] sys_exo_force_rebind_ring exit ring_uva=0x{:x}",
        ring_uva
    );
    0
}

pub(super) fn sys_exo_claim(
    res_id: usize,
    rights: usize,
    receipt_ptr: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::Rights;
    use crate::cap::resid::ResId;
    use crate::exo::{ExoErr, prepare_exo_claim_publication};
    use abi::capability::ClaimReceiptV1;

    const EPERM: isize = 1;
    const EBUSY: isize = 16;

    let (Ok(res_id), Ok(rights)) = (u32::try_from(res_id), u32::try_from(rights)) else {
        return (-EPERM) as usize;
    };
    if receipt_ptr == 0 {
        return (-EPERM) as usize;
    }

    let res = ResId::new(res_id);
    trace!(
        "[DEBUG] sys_exo_claim: res=0x{:x}, rights=0x{:x}",
        res.0, rights
    );
    let Some(rights) = Rights::from_bits(rights) else {
        return (-EPERM) as usize;
    };

    let Some(cur_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-EPERM) as usize;
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let (root, _) = x86_64::registers::control::Cr3::read();
    let user_output = match crate::arch::x86_64::paging::prepare_user_write_at_checked(
        root.start_address(),
        phys_off,
        receipt_ptr,
        core::mem::size_of::<ClaimReceiptV1>(),
    ) {
        Ok(output) => output,
        Err(()) => return (-EPERM) as usize,
    };
    match prepare_exo_claim_publication(res, cur_pid, rights) {
        Ok(publication) => {
            let receipt = publication.receipt();
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&receipt as *const ClaimReceiptV1).cast::<u8>(),
                    core::mem::size_of::<ClaimReceiptV1>(),
                )
            };
            if user_output.copy_exact(bytes).is_err() {
                return (-EPERM) as usize;
            }
            publication.commit();
            0
        }
        Err(ExoErr::Busy) => (-EBUSY) as usize,
        Err(ExoErr::Perm) | Err(ExoErr::NotFound) => (-EPERM) as usize,
        Err(ExoErr::Access) => (-EPERM) as usize,
    }
}

pub(super) fn sys_exo_register_dma(
    request_ptr: usize,
    out_ptr: usize,
    reserved: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::iommu::dma::{DmaError, prepare_register_region};
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use alloc::vec::Vec;

    if request_ptr == 0 || reserved != 0 {
        return (-EINVAL) as usize;
    }
    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let (root_frame, _) = x86_64::registers::control::Cr3::read();
    let mut raw = [0u8; core::mem::size_of::<abi::iommu_control::DmaRegistrationRequestV2>()];
    if copy_bytes_from_user_at(phys_off, root_frame.start_address(), request_ptr, 0, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let request = unsafe {
        core::ptr::read_unaligned(raw.as_ptr().cast::<abi::iommu_control::DmaRegistrationRequestV2>())
    };
    if !request.canonical() {
        return (-EINVAL) as usize;
    }
    let Ok(page_caps_ptr) = usize::try_from(request.page_caps_ptr) else {
        return (-EINVAL) as usize;
    };
    let page_cap_count = request.page_cap_count as usize;

    let capability_size = core::mem::size_of::<crate::cap::Capability>();
    if out_ptr == 0
        || page_caps_ptr == 0
        || page_cap_count == 0
        || page_cap_count > crate::iommu::dma::MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1
        || out_ptr.checked_add(capability_size).is_none()
        || page_cap_count
            .checked_mul(capability_size)
            .and_then(|bytes| page_caps_ptr.checked_add(bytes))
            .is_none()
    {
        return (-EINVAL) as usize;
    }

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let mut page_caps = Vec::new();
    if page_caps.try_reserve_exact(page_cap_count).is_err() {
        return (-EBUSY) as usize;
    }
    for index in 0..page_cap_count {
        let mut raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
        let Some(address) = index
            .checked_mul(capability_size)
            .and_then(|offset| page_caps_ptr.checked_add(offset))
        else {
            return (-EINVAL) as usize;
        };
        if copy_bytes_from_user_at(phys_off, root_frame.start_address(), address, 0, &mut raw)
            .is_err()
        {
            return (-EINVAL) as usize;
        }
        page_caps.push(unsafe {
            core::ptr::read_unaligned(raw.as_ptr().cast::<crate::cap::Capability>())
        });
    }
    // Finish user input copies before taking the exact output/root owner.
    // Its MappingLease and page-table writer remain held through the bounded
    // IOMMU command and final copy; never reacquire an ambient output mapping.
    let output = match crate::arch::x86_64::paging::prepare_user_write_at_checked(
        root_frame.start_address(),
        phys_off,
        out_ptr,
        capability_size,
    ) {
        Ok(output) => output,
        Err(()) => return (-EINVAL) as usize,
    };
    let zero_capability = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if output.copy_exact(&zero_capability).is_err() {
        return (-EINVAL) as usize;
    }
    let registration = match prepare_register_region(pid, page_caps.as_slice(), request.binding) {
        Ok(registration) => registration,
        Err(DmaError::Invalid) | Err(DmaError::Overflow) => return (-EINVAL) as usize,
        Err(DmaError::NotOwned) | Err(DmaError::InvalidPageCapability) => {
            return (-EPERM) as usize;
        }
        Err(DmaError::NonContiguous) | Err(DmaError::Overlap) => return (-EINVAL) as usize,
        Err(DmaError::TableFull) | Err(DmaError::ClaimFailed) => return (-EBUSY) as usize,
    };
    let capability = registration.capability();
    // CapToken is packed ABI data. Copy scalar fields before formatting so the
    // diagnostic path never creates an unaligned reference through fmt args.
    let capability_res_id = capability.res_id;
    let capability_rights = capability.rights;
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &capability as *const crate::cap::Capability as *const u8,
            core::mem::size_of::<crate::cap::Capability>(),
        )
    };
    let registration = match registration.reserve_capability_publication() {
        Ok(registration) => registration,
        Err(_) => return (-EBUSY) as usize,
    };
    if let Err(error) = registration.commit_exact_mapping() {
        return error.syscall_errno() as usize;
    }
    if output.copy_exact(bytes).is_err() {
        dma_register_output_fail_stop();
    }

    crate::serial_println!(
        "[DMA] register diagnostic pid={} pfn=0x{:x} pages={} res=0x{:08x} rights=0x{:x}",
        pid,
        crate::cap::resid::ResId::new(page_caps[0].res_id).payload(),
        page_cap_count,
        capability_res_id,
        capability_rights
    );
    0
}

#[cold]
#[track_caller]
fn dma_register_output_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SyscallStopReason::DmaRegisterOutput,
        &[],
    );
}

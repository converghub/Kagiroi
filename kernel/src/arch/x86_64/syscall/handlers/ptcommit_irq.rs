pub(super) fn sys_exo_pt_commit(
    tx_ptr: usize,
    tx_len: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EACCES, EBUSY, EINVAL, EPERM};
    use abi::maptx::{
        MAPTX_FAILED_INDEX_NONE, MAPTX_OP_MAP, MAPTX_RESULT_VERSION_V1, MAPTX_VERSION_V1,
        MapTxHeaderV1, MapTxOpV1, MapTxRejectReasonV1, MapTxResultV1,
    };
    use x86_64::VirtAddr;

    #[inline(always)]
    fn errno_for_reason(reason: MapTxRejectReasonV1) -> isize {
        match reason {
            MapTxRejectReasonV1::Ok => 0,
            MapTxRejectReasonV1::Invalid
            | MapTxRejectReasonV1::Misaligned
            | MapTxRejectReasonV1::OutOfRange
            | MapTxRejectReasonV1::NotSorted
            | MapTxRejectReasonV1::Overlap
            | MapTxRejectReasonV1::HugePage
            | MapTxRejectReasonV1::Unsupported => EINVAL,
            MapTxRejectReasonV1::Sealed
            | MapTxRejectReasonV1::InvalidCap
            | MapTxRejectReasonV1::FrameNotOwned
            | MapTxRejectReasonV1::PermEscalation => EPERM,
            MapTxRejectReasonV1::Busy => EBUSY,
        }
    }

    let header_size = core::mem::size_of::<MapTxHeaderV1>();
    let op_size = core::mem::size_of::<MapTxOpV1>();
    let out_size = core::mem::size_of::<MapTxResultV1>();

    if tx_ptr == 0 || tx_len < header_size {
        return (-EINVAL) as usize;
    }
    if out_ptr != 0 && out_len < out_size {
        return (-EINVAL) as usize;
    }

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);

    let mut header_bytes = [0u8; core::mem::size_of::<MapTxHeaderV1>()];
    if copy_bytes_from_user(phys_off, tx_ptr, 0, &mut header_bytes).is_err() {
        return (-EINVAL) as usize;
    }
    let header: MapTxHeaderV1 =
        unsafe { core::ptr::read_unaligned(header_bytes.as_ptr() as *const MapTxHeaderV1) };
    if header.version != MAPTX_VERSION_V1 {
        return (-EINVAL) as usize;
    }

    let op_count = header.op_count as usize;
    if op_count > crate::memory::maptx::MAX_OPS_V1 {
        return (-EINVAL) as usize;
    }
    let Some(expected_len) = header_size
        .checked_add(op_count.checked_mul(op_size).unwrap_or(usize::MAX))
        .filter(|v| *v <= tx_len)
    else {
        return (-EINVAL) as usize;
    };

    let mut raw = alloc::vec![0u8; expected_len];
    if copy_bytes_from_user(phys_off, tx_ptr, 0, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }

    let mut ops: alloc::vec::Vec<MapTxOpV1> = alloc::vec::Vec::with_capacity(op_count);
    for i in 0..op_count {
        let off = header_size + i * op_size;
        let op: MapTxOpV1 =
            unsafe { core::ptr::read_unaligned(raw.as_ptr().add(off) as *const MapTxOpV1) };
        ops.push(op);
    }

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let mut result = MapTxResultV1 {
        version: MAPTX_RESULT_VERSION_V1,
        flags: 0,
        failed_index: MAPTX_FAILED_INDEX_NONE,
        reason: MapTxRejectReasonV1::Ok as u32,
    };

    let mut capability_requests = alloc::vec::Vec::new();
    if capability_requests.try_reserve_exact(op_count).is_err() {
        return (-EBUSY) as usize;
    }
    for op in &ops {
        if op.kind != MAPTX_OP_MAP {
            continue;
        }
        capability_requests.push(
            crate::cap::table::ExactCapabilityMutationRequestV1::resident(
                pid,
                crate::cap::Capability {
                    res_id: op.cap_res_id,
                    rights: op.cap_rights,
                    mac: op.cap_mac,
                },
                0,
            ),
        );
    }
    let capability_authority = if capability_requests.is_empty() {
        None
    } else {
        match crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(
            &capability_requests,
        ) {
            Some(authority) => Some(authority),
            None => return (-EPERM) as usize,
        }
    };

    if let Err(rej) =
        crate::memory::maptx::verify_ops_exact(pid, &ops, capability_authority.as_ref())
    {
        result.failed_index = rej.index;
        result.reason = rej.reason as u32;
        if out_ptr != 0 {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&result as *const MapTxResultV1).cast::<u8>(),
                    out_size,
                )
            };
            let _ = copy_bytes_to_user(phys_off, out_ptr, 0, bytes);
        }
        let errno = errno_for_reason(rej.reason);
        return (-(errno)) as usize;
    }

    let target_pml4_phys = {
        use x86_64::registers::control::Cr3;
        Cr3::read().0.start_address().as_u64()
    };

    let apply_res = {
        let Ok(_kernel_cr3) = crate::arch::x86_64::execution::borrow_kernel_cr3_temporarily_v1()
        else {
            return (-EACCES) as usize;
        };
        crate::memory::maptx::apply_ops_exact(
            pid,
            target_pml4_phys,
            &ops,
            phys_off,
            capability_authority.as_ref(),
        )
    };
    if let Err(rej) = apply_res {
        result.failed_index = rej.index;
        result.reason = rej.reason as u32;
        if out_ptr != 0 {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&result as *const MapTxResultV1).cast::<u8>(),
                    out_size,
                )
            };
            let _ = copy_bytes_to_user(phys_off, out_ptr, 0, bytes);
        }
        let errno = errno_for_reason(rej.reason);
        return (-(errno)) as usize;
    }
    drop(capability_authority);

    if out_ptr != 0 {
        let bytes = unsafe {
            core::slice::from_raw_parts((&result as *const MapTxResultV1).cast::<u8>(), out_size)
        };
        if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
            return (-EINVAL) as usize;
        }
    }

    0
}

pub(super) fn sys_exo_grant(
    pid: usize,
    cap_ptr: usize,
    domain_raw: usize,
    out_lease_id_ptr: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::Capability;
    use crate::exo::{ExoErr, exo_grant, exo_grant_with_publication_custody};
    use abi::capability::CapabilityDomain;
    use abi::errno::EINVAL;
    use x86_64::VirtAddr;

    const EPERM: isize = 1;
    const EBUSY: isize = 16;

    let Ok(to_pid) = u32::try_from(pid) else {
        return (-EINVAL) as usize;
    };
    let Ok(domain_raw) = u16::try_from(domain_raw) else {
        return (-EINVAL) as usize;
    };
    let Some(domain) = CapabilityDomain::try_from_raw(domain_raw) else {
        return (-EINVAL) as usize;
    };
    if cap_ptr == 0 || to_pid == 0 || !abi::proc::pid_layout_is_valid_v1(to_pid) {
        return (-EPERM) as usize;
    }
    let Some(boot) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let mut cap_bytes = [0u8; core::mem::size_of::<Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_bytes).is_err() {
        return (-EPERM) as usize;
    }
    let cap = unsafe { core::ptr::read_unaligned(cap_bytes.as_ptr().cast::<Capability>()) };
    let Some(rights) = crate::cap::Rights::from_bits(cap.rights) else {
        return (-EPERM) as usize;
    };

    // fail-closed: current PID must be known.
    let Some(from_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };

    // The exact delegable capability is the protection authority. Service
    // placement and influence policy belong to OrchestratorOS/libOS; the
    // Kernel must not reinterpret generated PID policy during delegation.
    // v0 (opt-in): if the caller requests a lease id, validate the output pointer
    // before mutating kernel state.
    if out_lease_id_ptr != 0 {
        let zero: u32 = 0;
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &zero as *const u32 as *const u8,
                core::mem::size_of::<u32>(),
            )
        };
        if copy_bytes_to_user(phys_off, out_lease_id_ptr, 0, bytes).is_err() {
            return (-EINVAL) as usize;
        }
        // Lease-grant is an absent-to-present publication. The same condition
        // is rechecked under CAP_TABLES by publication custody below.
        if rights.contains(crate::cap::Rights::D) && !rights.contains(crate::cap::Rights::T) {
            let res = crate::cap::resid::ResId::new(cap.res_id);
            if crate::cap::table::contains(to_pid, res) {
                return (-EBUSY) as usize;
            }
        }
    }

    let leased_delegation = out_lease_id_ptr != 0
        && rights.contains(crate::cap::Rights::D)
        && !rights.contains(crate::cap::Rights::T);
    let publication = if leased_delegation {
        match exo_grant_with_publication_custody(to_pid, &cap, from_pid, domain, true) {
            Ok(Some(publication)) => Some(publication),
            Ok(None) => return (-EPERM) as usize,
            Err(ExoErr::Busy) => return (-EBUSY) as usize,
            Err(ExoErr::Perm) | Err(ExoErr::NotFound) | Err(ExoErr::Access) => {
                return (-EPERM) as usize;
            }
        }
    } else {
        match exo_grant(to_pid, &cap, from_pid, domain) {
            Ok(()) => {}
            Err(ExoErr::Busy) => return (-EBUSY) as usize,
            Err(ExoErr::Perm) | Err(ExoErr::NotFound) => return (-EPERM) as usize,
            Err(ExoErr::Access) => return (-EPERM) as usize,
        }
        None
    };

    if leased_delegation {
        let publication = publication.expect("leased D grant must return publication custody");
        let res = crate::cap::resid::ResId::new(cap.res_id);
        let lease_id =
            match crate::cap::lease::create(from_pid, to_pid, res, publication.identity()) {
                Ok(id) => id,
                Err(_) => {
                    drop(publication);
                    return (-EBUSY) as usize;
                }
            };

        let bytes = unsafe {
            core::slice::from_raw_parts(
                &lease_id as *const u32 as *const u8,
                core::mem::size_of::<u32>(),
            )
        };
        if copy_bytes_to_user(phys_off, out_lease_id_ptr, 0, bytes).is_err() {
            drop(publication);
            crate::cap::lease::destroy(lease_id);
            return (-EINVAL) as usize;
        }
        if publication.commit().is_err() {
            crate::cap::lease::destroy(lease_id);
            return (-EBUSY) as usize;
        }
    }

    0
}

pub(super) fn sys_exo_revoke(
    cap_ptr: usize,
    lease_id: usize,
    deadline_ticks: usize,
    flags: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::Capability;
    use crate::exo::{ExoErr, exo_revoke_self};

    use abi::errno::{EBUSY, EINVAL, ENOENT, EPERM};

    if cap_ptr == 0 || flags != 0 {
        return (-EINVAL) as usize;
    }

    let Some(boot) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let mut cap_bytes = [0u8; core::mem::size_of::<Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_bytes).is_err() {
        return (-EINVAL) as usize;
    }
    let cap = unsafe { core::ptr::read_unaligned(cap_bytes.as_ptr().cast::<Capability>()) };
    let Some(cur) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };

    // v0: lease_id==0 keeps the legacy "self revoke" semantics (release owned resource).
    if lease_id == 0 {
        return match exo_revoke_self(&cap, cur) {
            Ok(()) => 0,
            Err(ExoErr::Perm) => (-EPERM) as usize,
            Err(ExoErr::NotFound) => (-ENOENT) as usize,
            Err(ExoErr::Busy) => (-EBUSY) as usize,
            Err(ExoErr::Access) => (-EPERM) as usize,
        };
    }

    let Ok(lease_id) = u32::try_from(lease_id) else {
        return (-EINVAL) as usize;
    };

    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let Some(rights) = crate::cap::Rights::from_bits(cap.rights) else {
        return (-EPERM) as usize;
    };
    if !rights.contains(crate::cap::Rights::S) {
        return (-EPERM) as usize;
    }
    let res = crate::cap::resid::ResId::new(cap.res_id);
    if !crate::cap::table::contains(cur, res) {
        return (-EPERM) as usize;
    }

    let now_tick = crate::cap::lease::now_tick();
    match crate::cap::lease::begin_revoke(cur, lease_id, now_tick, deadline_ticks as u64) {
        Ok(()) => 0,
        Err(crate::cap::lease::LeaseError::NotFound) => (-ENOENT) as usize,
        Err(crate::cap::lease::LeaseError::Perm) => (-EPERM) as usize,
        Err(crate::cap::lease::LeaseError::Busy) => (-EBUSY) as usize,
        Err(crate::cap::lease::LeaseError::Invalid) => (-EINVAL) as usize,
        Err(crate::cap::lease::LeaseError::NoNotice) => (-EINVAL) as usize,
    }
}

pub(super) fn sys_exo_set_pgfault(
    handler: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    crate::serial_println!("[DEBUG] sys_exo_set_pgfault: handler=0x{:x}", handler);
    crate::exo::exo_set_pgfault(handler as u64);
    0
}

pub(super) fn sys_exo_set_pgfault_v1(
    cfg_ptr: usize,
    cfg_len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::pgfault::{ExoPgfaultConfigV1, PGFAULT_CONFIG_VERSION_V1};
    use x86_64::VirtAddr;

    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<ExoPgfaultConfigV1>() {
        return (-EINVAL) as usize;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let mut raw = [0u8; core::mem::size_of::<ExoPgfaultConfigV1>()];
    if copy_bytes_from_user(phys_off, cfg_ptr, 0, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let cfg = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ExoPgfaultConfigV1) };
    if cfg.version != PGFAULT_CONFIG_VERSION_V1 {
        return (-EINVAL) as usize;
    }
    crate::proc::pgfault::set_config(pid, &cfg);
    crate::serial_println!(
        "[PF][upcall] config pid={} handler=0x{:x} stack=0x{:x} flags=0x{:x}",
        pid,
        cfg.handler,
        cfg.stack_top,
        cfg.flags
    );
    0
}

pub(super) fn sys_exo_pgfault_return(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let Some(ctx) = crate::proc::pgfault::take_context(pid) else {
        return (-EINVAL) as usize;
    };
    crate::proc::pgfault::end(pid);
    unsafe { crate::arch::x86_64::usermode::switch_to_user_mode_from_trapframe(&ctx as *const _) }
}

pub(super) fn sys_exo_bind_irq2(
    cap_ptr: usize,
    ring_len: usize,
    out_uva: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::Capability;
    use crate::event::{ExoEvent, IrqRingDoorbell, IrqRingState, prepare_irq_binding_update};
    use abi::bootchk::BootchkRingMeta;
    use core::sync::atomic::Ordering;
    use x86_64::structures::paging::FrameAllocator;

    const EBUSY: isize = 16;
    const PAGE_SIZE: u64 = 4096;
    const IRQ_RING2_UVA_BASE: u64 = 0x0000_0003_3400_0000;
    const IRQ_RING2_STRIDE: u64 = 0x20_000; // 128KiB per IRQ line

    #[cold]
    #[track_caller]
    fn irq_ring2_mapping_fail_stop() -> ! {
        crate::stop::kernel_stop(
            abi::stop_record::StopClass::Invariant,
            crate::stop::SyscallStopReason::X86IrqRing2Mapping,
            &[],
        );
    }

    serial_println!(
        "[IRQ] sys_exo_bind_irq2 enter cap=0x{:x} len={} out=0x{:x}",
        cap_ptr,
        ring_len,
        out_uva
    );
    if cap_ptr == 0 || out_uva == 0 || ring_len < 4 {
        return (-EINVAL) as usize;
    }
    let ring_len_u32 = match u32::try_from(ring_len) {
        Ok(v) => v,
        Err(_) => return (-EINVAL) as usize,
    };
    let cap_va = match VirtAddr::try_new(cap_ptr as u64) {
        Ok(v) => v,
        Err(_) => return (-EPERM) as usize,
    };
    let out_va = match VirtAddr::try_new(out_uva as u64) {
        Ok(v) => v,
        Err(_) => return (-EPERM) as usize,
    };
    if (cap_va.as_u64() & 0xFFFF_8000_0000_0000u64) != 0 {
        return (-EPERM) as usize;
    }
    if (out_va.as_u64() & 0xFFFF_8000_0000_0000u64) != 0 {
        return (-EPERM) as usize;
    }

    let boot_info = match crate::BOOT_INFO.get() {
        Some(b) => b,
        None => return (-EPERM) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);

    let mut cap_raw = Capability {
        res_id: 0,
        rights: 0,
        mac: 0,
    };
    let cap_bytes = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut cap_raw) as *mut Capability as *mut u8,
            core::mem::size_of::<Capability>(),
        )
    };
    if copy_bytes_from_user(phys_off, cap_ptr, 0, cap_bytes).is_err() {
        return (-EPERM) as usize;
    }
    if !crate::cap::verify(&cap_raw) {
        return (-EACCES) as usize;
    }
    let Some(rights) = crate::cap::Rights::from_bits(cap_raw.rights) else {
        return (-EACCES) as usize;
    };
    if !rights.contains(crate::cap::Rights::X) {
        return (-EACCES) as usize;
    }
    let res = crate::cap::resid::ResId::new(cap_raw.res_id);
    if res.ty() != 0x1 {
        return (-EACCES) as usize;
    }
    let irq_line = res.payload();
    if !crate::event::is_valid_irq_line(irq_line) {
        return (-EINVAL) as usize;
    }

    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let owner_cr3 = crate::proc::PROC_TABLE
        .lock()
        .get_opt(owner_pid)
        .map(|e| e.cr3_phys)
        .unwrap_or(0);
    if owner_cr3 == 0 {
        return (-EPERM) as usize;
    }

    let capability_request = crate::cap::table::ExactCapabilityMutationRequestV1::resident(
        owner_pid,
        cap_raw,
        crate::cap::Rights::X.bits(),
    );
    let Some(capability_authority) =
        crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[capability_request])
    else {
        return (-EACCES) as usize;
    };
    let Some(resource_authority) = capability_authority.authority_for(cap_raw) else {
        return (-EACCES) as usize;
    };
    let resource_meta = resource_authority.meta;
    if resource_meta.owner != owner_pid || !capability_authority.revalidate_capability(cap_raw) {
        return (-EACCES) as usize;
    }
    let Some(binding_update) = prepare_irq_binding_update(irq_line, owner_pid) else {
        return (-EBUSY) as usize;
    };
    let observed_irq_owner = binding_update.observed_owner_pid();
    if observed_irq_owner != 0 && observed_irq_owner != owner_pid {
        return (-EBUSY) as usize;
    }

    let snapshot = (observed_irq_owner == owner_pid)
        .then(|| binding_update.ring2_snapshot())
        .flatten();
    if let Some(snapshot) = snapshot {
        if snapshot.len != ring_len_u32 {
            serial_println!(
                "[IRQ] bind2 reuse mismatch line={} req_len={} cur_len={}",
                irq_line,
                ring_len_u32,
                snapshot.len
            );
            return (-EINVAL) as usize;
        }
        let buf_bytes = match (ring_len_u32 as usize).checked_mul(core::mem::size_of::<ExoEvent>())
        {
            Some(v) => v,
            None => return (-EINVAL) as usize,
        };
        let out = [snapshot.state_uva, snapshot.buf_uva, snapshot.doorbell_uva];
        let bytes = unsafe {
            core::slice::from_raw_parts(out.as_ptr() as *const u8, core::mem::size_of::<[u64; 3]>())
        };
        if copy_bytes_to_user(phys_off, out_uva, 0, bytes).is_err() {
            return (-EPERM) as usize;
        }
        unsafe {
            let state = snapshot.state_kva as *mut IrqRingState;
            (*state).write.store(0, Ordering::Release);
            core::ptr::write_volatile(&mut (*state).len, ring_len_u32);
            let doorbell = snapshot.doorbell_kva as *mut IrqRingDoorbell;
            (*doorbell).read.store(0, Ordering::Release);
            let buf = snapshot.buf_kva as *mut u8;
            core::ptr::write_bytes(buf, 0, buf_bytes);
        }
        unsafe {
            let state = snapshot.state_kva as *mut IrqRingState;
            let doorbell = snapshot.doorbell_kva as *mut IrqRingDoorbell;
            let w = (*state).write.load(Ordering::Acquire);
            let r = (*doorbell).read.load(Ordering::Acquire);
            if w.wrapping_sub(r) > ring_len_u32 {
                let meta = BootchkRingMeta {
                    base_uva: snapshot.state_uva,
                    base_kva: snapshot.state_kva,
                    magic: 0,
                    version: 2,
                    entry_count: ring_len_u32,
                    stride: core::mem::size_of::<ExoEvent>() as u32,
                    head: r,
                    tail: w,
                    seq: 0,
                    latch: 0,
                    canary_hdr: 0,
                    canary_tail: 0,
                    owner_pid,
                    expected_magic: 0,
                    expected_version: 2,
                    expected_count: ring_len_u32,
                    expected_stride: core::mem::size_of::<ExoEvent>() as u32,
                    head_status: 0,
                    tail_status: 0,
                };
                crate::bootchk::ring_error("irq_ring2", "overflow", meta);
            }
        }
        binding_update.commit_ring2(
            snapshot.state_kva,
            snapshot.buf_kva,
            snapshot.doorbell_kva,
            ring_len_u32,
            snapshot.state_uva,
            snapshot.buf_uva,
            snapshot.doorbell_uva,
            || (),
        );
        serial_println!(
            "[IRQ] bind2 reuse line={} state=0x{:x} buf=0x{:x} doorbell=0x{:x} len={}",
            irq_line,
            snapshot.state_uva,
            snapshot.buf_uva,
            snapshot.doorbell_uva,
            ring_len_u32
        );
        crate::bootchk::log_ring_bind_ok_once();
        return 0;
    }

    let buf_bytes = match (ring_len_u32 as u64).checked_mul(core::mem::size_of::<ExoEvent>() as u64)
    {
        Some(v) => v,
        None => return (-EINVAL) as usize,
    };
    let buf_pages = match buf_bytes.checked_add(PAGE_SIZE - 1) {
        Some(v) => core::cmp::max(1, v / PAGE_SIZE),
        None => return (-EINVAL) as usize,
    };
    let total_pages = 1u64
        .checked_add(buf_pages)
        .and_then(|v| v.checked_add(1))
        .unwrap_or(0);
    if total_pages == 0 || total_pages * PAGE_SIZE > IRQ_RING2_STRIDE {
        return (-EINVAL) as usize;
    }

    let base = IRQ_RING2_UVA_BASE + (irq_line as u64) * IRQ_RING2_STRIDE;
    let state_uva = base;
    let buf_uva = base + PAGE_SIZE;
    let doorbell_uva = base + PAGE_SIZE * (1 + buf_pages);
    if VirtAddr::try_new(state_uva).is_err()
        || VirtAddr::try_new(buf_uva).is_err()
        || VirtAddr::try_new(doorbell_uva).is_err()
    {
        return (-EINVAL) as usize;
    }

    // Publish the deterministic UVA tuple before acquiring any frame or page-
    // table custody. A user-copy fault therefore leaves no kernel mutation to
    // roll back, while a later kernel-side failure is reported by errno.
    let out = [state_uva, buf_uva, doorbell_uva];
    let bytes = unsafe {
        core::slice::from_raw_parts(out.as_ptr() as *const u8, core::mem::size_of::<[u64; 3]>())
    };
    if copy_bytes_to_user(phys_off, out_uva, 0, bytes).is_err() {
        return (-EPERM) as usize;
    }

    let mut mutation_ranges = alloc::vec::Vec::new();
    if mutation_ranges
        .try_reserve_exact(total_pages as usize)
        .is_err()
    {
        return (-ENOMEM) as usize;
    }
    mutation_ranges.push((state_uva, PAGE_SIZE));
    for i in 0..buf_pages {
        mutation_ranges.push((buf_uva + i * PAGE_SIZE, PAGE_SIZE));
    }
    mutation_ranges.push((doorbell_uva, PAGE_SIZE));
    let mapping_authority =
        match crate::arch::x86_64::paging::acquire_live_page_table_mutation_authority_v1(
            owner_pid,
            &mutation_ranges,
        ) {
            Ok(authority) => authority,
            Err(_) => return (-EBUSY) as usize,
        };
    if mapping_authority.root() != owner_cr3 {
        return (-EBUSY) as usize;
    }

    use crate::arch::x86_64::paging::translate_addr_at;
    let owner_cr3_phys = PhysAddr::new(owner_cr3);
    if translate_addr_at(owner_cr3_phys, VirtAddr::new_truncate(state_uva), phys_off).is_some() {
        return (-EACCES) as usize;
    }
    for i in 0..buf_pages {
        let va = buf_uva + i * PAGE_SIZE;
        if translate_addr_at(owner_cr3_phys, VirtAddr::new_truncate(va), phys_off).is_some() {
            return (-EACCES) as usize;
        }
    }
    if translate_addr_at(
        owner_cr3_phys,
        VirtAddr::new_truncate(doorbell_uva),
        phys_off,
    )
    .is_some()
    {
        return (-EACCES) as usize;
    }

    let mut allocated_frames = alloc::vec::Vec::new();
    if allocated_frames
        .try_reserve_exact(total_pages as usize)
        .is_err()
    {
        return (-ENOMEM) as usize;
    }
    {
        let mut guard = crate::FRAME_ALLOCATOR.lock();
        let fa = match guard.as_mut() {
            Some(a) => a,
            None => return (-ENOMEM) as usize,
        };
        for _ in 0..total_pages {
            let Some(frame) = fa.allocate_frame() else {
                for allocated in allocated_frames.drain(..).rev() {
                    fa.free_frame(allocated);
                }
                return (-ENOMEM) as usize;
            };
            allocated_frames.push(frame);
        }
        let buf_first = allocated_frames[1].start_address().as_u64();
        for i in 1..buf_pages {
            if allocated_frames[1 + i as usize].start_address().as_u64()
                != buf_first + i * PAGE_SIZE
            {
                for allocated in allocated_frames.drain(..).rev() {
                    fa.free_frame(allocated);
                }
                return (-ENOMEM) as usize;
            }
        }
    }
    let state_pa = allocated_frames[0].start_address().as_u64();
    let buf_pa = allocated_frames[1].start_address().as_u64();
    let doorbell_pa = allocated_frames[total_pages as usize - 1]
        .start_address()
        .as_u64();

    let ro_flags =
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    let rw_flags = ro_flags | PageTableFlags::WRITABLE;
    let mapping_receipt = {
        let mut guard = crate::FRAME_ALLOCATOR.lock();
        let Some(fa) = guard.as_mut() else {
            irq_ring2_mapping_fail_stop();
        };
        let Ok(mut transaction) = crate::arch::x86_64::paging::MapLeafTransactionV1::new(
            mapping_authority,
            fa,
            total_pages as usize,
        ) else {
            for allocated in allocated_frames.drain(..).rev() {
                fa.free_frame(allocated);
            }
            return (-ENOMEM) as usize;
        };
        let mut ok = unsafe {
            transaction.map_leaf(
                owner_cr3_phys,
                VirtAddr::new_truncate(state_uva),
                PhysAddr::new(state_pa),
                phys_off,
                ro_flags,
            )
        };
        for i in 0..buf_pages {
            if !ok {
                break;
            }
            ok = unsafe {
                transaction.map_leaf(
                    owner_cr3_phys,
                    VirtAddr::new_truncate(buf_uva + i * PAGE_SIZE),
                    PhysAddr::new(buf_pa + i * PAGE_SIZE),
                    phys_off,
                    ro_flags,
                )
            };
        }
        if ok {
            ok = unsafe {
                transaction.map_leaf(
                    owner_cr3_phys,
                    VirtAddr::new_truncate(doorbell_uva),
                    PhysAddr::new(doorbell_pa),
                    phys_off,
                    rw_flags,
                )
            };
        }
        if ok { Some(transaction.commit()) } else { None }
    };
    let Some(mapping_receipt) = mapping_receipt else {
        let mut guard = crate::FRAME_ALLOCATOR.lock();
        let Some(fa) = guard.as_mut() else {
            irq_ring2_mapping_fail_stop();
        };
        for allocated in allocated_frames.drain(..).rev() {
            fa.free_frame(allocated);
        }
        return (-EACCES) as usize;
    };
    if mapping_receipt.root() != owner_cr3
        || mapping_receipt.page_count() != total_pages as u32
        || mapping_receipt.first_sequence() == 0
        || mapping_receipt.last_sequence() < mapping_receipt.first_sequence()
        || mapping_receipt.target_cpu_bitmap() == 0
    {
        irq_ring2_mapping_fail_stop();
    }

    let binding_kva = unsafe {
        let state_kva = crate::arch::x86_64::paging::phys_to_virt(phys_off, state_pa)
            .as_mut_ptr::<IrqRingState>();
        core::ptr::write_volatile(
            state_kva,
            IrqRingState {
                write: core::sync::atomic::AtomicU32::new(0),
                len: ring_len_u32,
            },
        );
        let doorbell_kva = crate::arch::x86_64::paging::phys_to_virt(phys_off, doorbell_pa)
            .as_mut_ptr::<IrqRingDoorbell>();
        core::ptr::write_volatile(
            doorbell_kva,
            IrqRingDoorbell {
                read: core::sync::atomic::AtomicU32::new(0),
            },
        );
        let buf_kva =
            crate::arch::x86_64::paging::phys_to_virt(phys_off, buf_pa).as_mut_ptr::<u8>();
        core::ptr::write_bytes(buf_kva, 0, (buf_pages * PAGE_SIZE) as usize);
        let w = (*state_kva).write.load(Ordering::Acquire);
        let r = (*doorbell_kva).read.load(Ordering::Acquire);
        if w.wrapping_sub(r) > ring_len_u32 {
            let meta = BootchkRingMeta {
                base_uva: state_uva,
                base_kva: state_kva as u64,
                magic: 0,
                version: 2,
                entry_count: ring_len_u32,
                stride: core::mem::size_of::<ExoEvent>() as u32,
                head: r,
                tail: w,
                seq: 0,
                latch: 0,
                canary_hdr: 0,
                canary_tail: 0,
                owner_pid,
                expected_magic: 0,
                expected_version: 2,
                expected_count: ring_len_u32,
                expected_stride: core::mem::size_of::<ExoEvent>() as u32,
                head_status: 0,
                tail_status: 0,
            };
            crate::bootchk::ring_error("irq_ring2", "overflow", meta);
        }
        (state_kva as u64, buf_kva as u64, doorbell_kva as u64)
    };

    binding_update.commit_ring2(
        binding_kva.0,
        binding_kva.1,
        binding_kva.2,
        ring_len_u32,
        state_uva,
        buf_uva,
        doorbell_uva,
        || (),
    );
    drop(mapping_receipt);
    serial_println!(
        "[IRQ] bind2 line={} state=0x{:x} buf=0x{:x} doorbell=0x{:x} len={}",
        irq_line,
        state_uva,
        buf_uva,
        doorbell_uva,
        ring_len_u32
    );
    crate::bootchk::log_ring_bind_ok_once();
    0
}

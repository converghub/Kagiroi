pub(super) fn sys_mmap(
    addr: usize,
    len: usize,
    prot: usize,
    flags: usize,
    fd: usize,
    offset: usize,
) -> usize {
    let pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => {
            crate::serial_println!(
                "[MMAP] reject missing exact current generation addr=0x{:x} len=0x{:x}",
                addr,
                len
            );
            return (-EPERM) as usize;
        }
    };
    if offset != 0 {
        crate::serial_println!(
            "[MMAP] reject: offset unsupported pid={} offset=0x{:x}",
            pid,
            offset
        );
        return (-ENOSYS) as usize;
    }
    let is_anonymous = (flags & 0x20) != 0;
    if !is_anonymous && fd != usize::MAX && (fd as isize) != -1 {
        crate::serial_println!("[MMAP] reject: fd unsupported pid={} fd={}", pid, fd);
        return (-ENOSYS) as usize;
    }
    let addr_opt = if addr == 0 { None } else { Some(addr as u64) };
    match proc_mem::mmap_anonymous(pid, addr_opt, len, prot as u32, flags as u32) {
        Ok(start) => start as usize,
        Err(errno) => {
            crate::serial_println!(
                "[MMAP] failed pid={} addr=0x{:x} len=0x{:x} prot=0x{:x} flags=0x{:x} errno={}",
                pid,
                addr,
                len,
                prot,
                flags,
                errno
            );
            (-errno) as usize
        }
    }
}

pub(super) fn sys_munmap(addr: usize, len: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    if addr == 0 {
        return (-EINVAL) as usize;
    }
    let pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => return (-EPERM) as usize,
    };
    match proc_mem::munmap(pid, addr as u64, len) {
        Ok(()) => 0,
        Err(errno) => (-errno) as usize,
    }
}

pub(super) fn sys_brk_syscall(
    brk: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    let pid = match crate::proc::current_pid() {
        Some(pid) if pid != 0 => pid,
        _ => {
            crate::serial_println!(
                "[KBRK] reject missing exact current generation request=0x{:x}",
                brk
            );
            return (-EPERM) as usize;
        }
    };
    if brk == 0 {
        let cur = proc_mem::current_brk(pid);
        crate::serial_println!("[KBRK] pid={} current=0x{:x}", pid, cur);
        return cur as usize;
    }
    crate::serial_println!("[KBRK] pid={} request=0x{:x}", pid, brk);
    match proc_mem::brk(pid, brk as u64) {
        Ok(val) => {
            crate::serial_println!("[KBRK] pid={} new=0x{:x}", pid, val);
            val as usize
        }
        Err(proc_mem::BrkError::OutOfRange | proc_mem::BrkError::AllocFailed) => {
            crate::serial_println!("[KBRK] pid={} ENOMEM", pid);
            (-abi::errno::ENOMEM) as usize
        }
        Err(proc_mem::BrkError::Invalid) => {
            crate::serial_println!("[KBRK] pid={} EINVAL", pid);
            (-abi::errno::EINVAL) as usize
        }
    }
}

// ===== Stdout ring / LogSink (EXO-ABI) support =====
// 実装は `crate::log` に集約する（per-process route / sink handle / pin）。

pub(super) fn sys_exo_bind_stdout(
    ring_uva: usize,
    total_len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    crate::log::sys_exo_bind_stdout_current(ring_uva, total_len)
}

pub(super) fn sys_route_set(
    route: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    crate::log::sys_route_set_current(route)
}

pub(super) fn sys_exo_port_in(
    port: usize,
    width: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::exo::ExoErr;
    if port > u16::MAX as usize {
        return (-EINVAL) as usize;
    }
    let width_u8 = match width {
        1 | 2 | 4 => width as u8,
        _ => return (-EINVAL) as usize,
    };
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    match crate::exo::exo_port_in(pid, port as u16, width_u8) {
        Ok(value) => value as usize,
        Err(ExoErr::Perm) => (-EPERM) as usize,
        Err(ExoErr::Access) => (-EACCES) as usize,
        Err(ExoErr::NotFound) => (-ENOENT) as usize,
        Err(ExoErr::Busy) => (-EBUSY) as usize,
    }
}

pub(super) fn sys_exo_port_out(
    port: usize,
    width: usize,
    value: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::exo::ExoErr;
    if port > u16::MAX as usize {
        return (-EINVAL) as usize;
    }
    let width_u8 = match width {
        1 | 2 | 4 => width as u8,
        _ => return (-EINVAL) as usize,
    };
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    match crate::exo::exo_port_out(pid, port as u16, width_u8, value as u32) {
        Ok(()) => 0,
        Err(ExoErr::Perm) => (-EPERM) as usize,
        Err(ExoErr::Access) => (-EACCES) as usize,
        Err(ExoErr::NotFound) => (-ENOENT) as usize,
        Err(ExoErr::Busy) => (-EBUSY) as usize,
    }
}

fn log_sink_capability_bytes(value: &abi::log::LogSinkCapabilityV1) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts(
            (value as *const abi::log::LogSinkCapabilityV1).cast::<u8>(),
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    }
}

fn copy_log_sink_capability_from_user(
    phys_off: VirtAddr,
    cap_ptr: usize,
    cap_len: usize,
) -> Result<abi::log::LogSinkCapabilityV1, ()> {
    if cap_ptr == 0 || cap_len != core::mem::size_of::<abi::log::LogSinkCapabilityV1>() {
        return Err(());
    }
    let mut value = abi::log::LogSinkCapabilityV1::default();
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut value as *mut abi::log::LogSinkCapabilityV1).cast::<u8>(),
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    };
    copy_bytes_from_user(phys_off, cap_ptr, 0, bytes).map_err(|_| ())?;
    Ok(value)
}

// Register a ring-backed log sink and return its sink id (>=1). The optional
// arg3/arg4 pair carries an exact-size LogSinkCapabilityV1 request/output.
pub(super) fn sys_log_register_sink(
    ring_uva: usize,
    total_len: usize,
    cap_ptr: usize,
    cap_len: usize,
    _: usize,
    _: usize,
) -> usize {
    if cap_ptr == 0 {
        return crate::log::sys_log_register_sink_current(ring_uva, total_len);
    }
    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let request = match copy_log_sink_capability_from_user(phys_off, cap_ptr, cap_len) {
        Ok(value) => value,
        Err(()) => return (-EINVAL) as usize,
    };
    crate::log::sys_log_register_sink_current_strict(
        ring_uva,
        total_len,
        &request,
        |capability| {
            copy_bytes_to_user(
                phys_off,
                cap_ptr,
                0,
                log_sink_capability_bytes(capability),
            )
            .is_ok()
        },
    )
}

// Bind current stdout route to a sink id: 0=Serial. Strict sinks require the
// optional capability in arg2/arg3.
pub(super) fn sys_log_bind(
    sink_id: usize,
    cap_ptr: usize,
    cap_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cap_ptr == 0 {
        return crate::log::sys_log_bind_current(sink_id);
    }
    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let capability = match copy_log_sink_capability_from_user(phys_off, cap_ptr, cap_len) {
        Ok(value) => value,
        Err(()) => return (-EINVAL) as usize,
    };
    crate::log::sys_log_bind_current_strict(sink_id, &capability)
}

/// New implementation: map one page with kernel-CR3 guard and explicit target PML4
pub(super) fn sys_exo_page_map2(
    root_cap_ptr: usize,
    cap_ptr: usize,
    vaddr: usize,
    perm: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::exo::Perm;
    use x86_64::VirtAddr;

    const EPERM: isize = 1;
    const EACCES: isize = 13;

    if cap_ptr == 0 {
        return (-EPERM) as usize;
    }
    if vaddr == 0 {
        return (-EPERM) as usize;
    }
    let vaddr_u = vaddr as u64;
    if (vaddr_u & 0xFFFF_8000_0000_0000u64) != 0 {
        return (-EPERM) as usize;
    }
    let perm = Perm::from_bits_truncate(perm as u32);

    let boot = match crate::BOOT_INFO.get() {
        Some(b) => b,
        None => return (-EPERM) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let (caller_root, _) = x86_64::registers::control::Cr3::read();
    let Some(caller_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let Some(cap) = read_root_mutation_capability_v1(
        caller_root.start_address(),
        phys_off,
        cap_ptr,
    ) else {
        return (-EPERM) as usize;
    };
    let data_request = crate::cap::table::ExactCapabilityMutationRequestV1::resident(
        caller_pid,
        cap,
        0,
    );
    let root_authority = if root_cap_ptr != 0 {
        let Some(root_capability) = read_root_mutation_capability_v1(
            caller_root.start_address(),
            phys_off,
            root_cap_ptr,
        ) else {
            return (-EPERM) as usize;
        };
        match RootMutationAuthorityV1::capture_with_additional(
            root_capability,
            core::slice::from_ref(&data_request),
        ) {
            Some(authority) => Some(authority),
            None => return (-EPERM) as usize,
        }
    } else {
        None
    };
    let data_authority = if root_authority.is_none() {
        match crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(
            core::slice::from_ref(&data_request),
        ) {
            Some(authority) => Some(authority),
            None => return (-EPERM) as usize,
        }
    } else {
        None
    };
    let capability_authority = root_authority
        .as_ref()
        .map(RootMutationAuthorityV1::capability_authority)
        .or(data_authority.as_ref())
        .unwrap_or_else(|| unreachable!());
    let Some(data_resource_authority) = capability_authority.authority_for(cap) else {
        return (-EPERM) as usize;
    };
    let (target_pid, target_pml4_phys) = match root_authority.as_ref() {
        Some(authority) => (authority.target_pid(), authority.expected_root()),
        None => {
            (caller_pid, caller_root.start_address().as_u64())
        }
    };

    if root_cap_ptr == 0 {
        // rootless policy
        let va64 = vaddr as u64;
        if crate::exo::is_sealed_for_current(va64, 4096) {
            return (-EACCES) as usize;
        }
        let cap_res = crate::cap::resid::ResId::new(cap.res_id);
        let is_fb = crate::exo::is_framebuffer_pfn(cap_res.payload());
        if !is_fb && !is_in_rootless_window(va64) {
            return (-EACCES) as usize;
        }
    }

    let r = {
        let Ok(_kernel_cr3) =
            crate::arch::x86_64::execution::borrow_kernel_cr3_temporarily_v1()
        else {
            return (-EACCES) as usize;
        };
        if root_authority
            .as_ref()
            .is_some_and(|authority| !authority.revalidate(target_pml4_phys))
        {
            return (-EACCES) as usize;
        }
        if !capability_authority.revalidate_capability(cap) {
            return (-EACCES) as usize;
        }
        crate::exo::exo_page_map_at_exact(
            &cap,
            target_pid,
            target_pml4_phys,
            vaddr as u64,
            perm,
            data_resource_authority,
        )
    };
    drop(root_authority);
    drop(data_authority);
    match r {
        Ok(()) => {
            // Rootless mapping targets the current address space. The typed
            // guard restores the exact current root before the local flush.
            if root_cap_ptr == 0 {
                x86_64::instructions::tlb::flush(VirtAddr::new_truncate(vaddr as u64));
            }
            0
        }
        Err(_) => (-EACCES) as usize,
    }
}

/// New implementation: bulk map with kernel-CR3 guard and explicit target PML4
pub(super) fn sys_exo_map_caps2(
    cap_array_uva: usize,
    count: usize,
    dest_uva: usize,
    perm: usize,
    _: usize,
    _: usize,
) -> usize {
    let _log_mute_guard = crate::drivers::log::mute_scope();
    use crate::cap::Capability;
    use crate::exo::Perm;
    use x86_64::VirtAddr;

    const EPERM: isize = 1;
    const EACCES: isize = 13;

    if cap_array_uva == 0 || count == 0 {
        return 0;
    }
    if count > u32::MAX as usize {
        return (-EPERM) as usize;
    }
    if dest_uva == 0 {
        return (-EPERM) as usize;
    }
    let base = dest_uva as u64;
    if (base & 0xFFF) != 0 {
        return (-EPERM) as usize;
    }
    if (base & 0xFFFF_8000_0000_0000u64) != 0 {
        return (-EPERM) as usize;
    }

    let perm = Perm::from_bits_truncate(perm as u32);
    let boot = match crate::BOOT_INFO.get() {
        Some(b) => b,
        None => return (-EPERM) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);

    // resolve caller's (child) PML4
    let (cur_frame, _) = x86_64::registers::control::Cr3::read();
    let current_pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => return (-EPERM) as usize,
    };
    let child_pml4_phys_u64 = cur_frame.start_address().as_u64();
    let target_pid = current_pid;
    if perm.contains(Perm::UC) {
        crate::serial_println!(
            "[SYSTRACE] map_caps2 UC perm=0x{:x} dest=0x{:x} count={} pid={}",
            perm.bits(),
            dest_uva,
            count,
            target_pid
        );
    }
    let pml4_phys = x86_64::PhysAddr::new(child_pml4_phys_u64);

    fn read_cap_checked(
        base_uva: usize,
        idx: usize,
        pml4_phys: x86_64::PhysAddr,
        phys_off: VirtAddr,
        out: &mut Capability,
    ) -> bool {
        const SZ: usize = core::mem::size_of::<Capability>();
        let Some(offset) = idx.checked_mul(SZ) else {
            return false;
        };
        let mut buf = [0u8; SZ];
        if crate::arch::x86_64::paging::copy_bytes_from_user_at_checked(
            pml4_phys,
            phys_off,
            base_uva,
            offset,
            &mut buf,
        )
        .is_err()
        {
            return false;
        }

        *out = Capability {
            res_id: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            rights: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            mac: u64::from_le_bytes([
                buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
            ]),
        };
        true
    }

    let span = match count.checked_mul(4096) {
        Some(span) if span != 0 => span,
        _ => return (-EACCES) as usize,
    };
    let end = match base.checked_add(span as u64) {
        Some(end) if end <= 0x0000_8000_0000_0000 => end,
        _ => return (-EACCES) as usize,
    };
    let cap_bytes = match count.checked_mul(core::mem::size_of::<Capability>()) {
        Some(bytes) => bytes,
        None => return (-EACCES) as usize,
    };
    if cap_array_uva.checked_add(cap_bytes).is_none() {
        return (-EACCES) as usize;
    }

    let mut capabilities = alloc::vec::Vec::new();
    let mut capability_requests = alloc::vec::Vec::new();
    if capabilities.try_reserve_exact(count).is_err()
        || capability_requests.try_reserve_exact(count).is_err()
    {
        return (-EACCES) as usize;
    }
    let mut cap = Capability {
        res_id: 0,
        rights: 0,
        mac: 0,
    };
    for index in 0..count {
        if !read_cap_checked(
            cap_array_uva,
            index,
            pml4_phys,
            phys_off,
            &mut cap,
        ) {
            return (-EACCES) as usize;
        }
        capabilities.push(cap);
        capability_requests.push(
            crate::cap::table::ExactCapabilityMutationRequestV1::resident(
                current_pid,
                cap,
                0,
            ),
        );
    }
    // Every data operand is copied and canonical RES-pinned before the first
    // address-space authority or PTE writer is acquired.
    let Some(capability_authority) =
        crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&capability_requests)
    else {
        return (-EACCES) as usize;
    };
    let mut pfns = alloc::vec::Vec::new();
    if pfns.try_reserve_exact(count).is_err() {
        return (-EACCES) as usize;
    }
    for (index, cap) in capabilities.iter().copied().enumerate() {
        let Some(resource_authority) = capability_authority.authority_for(cap) else {
            return (-EACCES) as usize;
        };
        let pfn = match crate::exo::validate_page_map_cap_exact(
            &cap,
            target_pid,
            perm,
            resource_authority,
        ) {
            Ok(pfn) => pfn,
            Err(_) => return (-EACCES) as usize,
        };
        let vaddr = base + (index as u64) * 4096;
        if !crate::exo::is_framebuffer_pfn(pfn) && !is_in_rootless_window(vaddr) {
            return (-EACCES) as usize;
        }
        pfns.push(pfn);
    }

    let authority = match crate::arch::x86_64::paging::acquire_live_page_table_mutation_authority_v1(
        target_pid,
        &[(base, end - base)],
    ) {
        Ok(authority) => authority,
        Err(_) => return (-EACCES) as usize,
    };
    if authority.root() != child_pml4_phys_u64 {
        return (-EACCES) as usize;
    }
    let mut allocator = crate::FRAME_ALLOCATOR.lock();
    let Some(frame_allocator) = allocator.as_mut() else {
        return (-EACCES) as usize;
    };
    let mut transaction = match crate::arch::x86_64::paging::MapLeafTransactionV1::new(
        authority,
        frame_allocator,
        count,
    ) {
        Ok(transaction) => transaction,
        Err(_) => return (-EACCES) as usize,
    };

    for (index, pfn) in pfns.into_iter().enumerate() {
        if !capability_authority.revalidate_all() {
            return (-EACCES) as usize;
        }
        let vaddr = base + (index as u64) * 4096;
        let mut flags = x86_64::structures::paging::PageTableFlags::PRESENT
            | x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE;
        if perm.contains(Perm::W) {
            flags |= x86_64::structures::paging::PageTableFlags::WRITABLE;
        }
        if !perm.contains(Perm::X) {
            flags |= x86_64::structures::paging::PageTableFlags::NO_EXECUTE;
        }
        if perm.contains(Perm::UC) {
            flags |= x86_64::structures::paging::PageTableFlags::NO_CACHE
                | x86_64::structures::paging::PageTableFlags::WRITE_THROUGH;
        } else if crate::exo::is_framebuffer_pfn(pfn) {
            flags |= x86_64::structures::paging::PageTableFlags::WRITE_THROUGH;
        }
        let mapped = unsafe {
            transaction.replace_leaf(
                x86_64::PhysAddr::new(child_pml4_phys_u64),
                x86_64::VirtAddr::new(vaddr),
                x86_64::PhysAddr::new((pfn as u64) << 12),
                phys_off,
                flags,
            )
        };
        if !mapped {
            return (-EACCES) as usize;
        }
    }

    if !capability_authority.revalidate_all() {
        return (-EACCES) as usize;
    }
    let commit = transaction.commit();
    if commit.root() != child_pml4_phys_u64
        || commit.page_count() != count as u32
        || commit.first_sequence() == 0
        || commit.last_sequence() < commit.first_sequence()
        || commit.target_cpu_bitmap() == 0
    {
        panic!("map_caps2 exact batch produced an invalid shootdown receipt");
    }
    0
}

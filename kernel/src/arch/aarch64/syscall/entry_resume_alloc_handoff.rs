fn sys_exo_set_entry(root_cap_ptr: u64, entry: u64, stack: u64) -> isize {
    use crate::memory::image_entry::ImageEntryRequestV1;
    use crate::proc::initial_image::InitialImageCaptureError;
    use abi::errno::{EAGAIN, EBUSY, EINVAL, EPERM};

    let Some(creator) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let Some(entry) = ImageEntryRequestV1::new(entry, stack) else {
        return -EINVAL;
    };
    let request = match RootMutationRequestV1::read_with(root_cap_ptr, read_user_cap) {
        Ok(request) => request,
        Err(code) => return code,
    };
    let address =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
            request.target_pid_hint(),
            &entry.ranges(),
        ) {
            Ok(address) => address,
            Err(_) => return -EBUSY,
        };
    let pages = match crate::memory::proc_mem::PreparedInitialImageEntryV1::prepare(entry, &address)
    {
        Ok(pages) => pages,
        Err(code) => return -code,
    };
    let root = match RootMutationAuthorityV1::capture_with_additional(request, &[]) {
        Ok(root) => root,
        Err(code) => return code,
    };
    if root.target_pid() != address.pid() || !root.revalidate(address.root()) {
        return -EPERM;
    }
    let image = match crate::proc::initial_image::InitialImageMutationCustodyV1::capture(
        address.pid(),
        address.root(),
        creator,
    ) {
        Ok(image) => image,
        Err(InitialImageCaptureError::RegistryContended) => return -EAGAIN,
        Err(InitialImageCaptureError::InvalidOwner) => return -EBUSY,
    };
    match image.publish_entry_stack(entry, || {
        root.revalidate(address.root()) && pages.revalidate()
    }) {
        Ok(()) => 0,
        Err(InitialImageCaptureError::RegistryContended) => -EAGAIN,
        Err(InitialImageCaptureError::InvalidOwner) => -EBUSY,
    }
}

#[cfg(kagiroi_linux_personality_active)]
fn sys_exo_linux_proc_image_enroll(root_cap_ptr: u64, stack: u64, initial_cwd_ptr: u64) -> isize {
    enroll_linux_image(root_cap_ptr, stack, initial_cwd_ptr, None, None)
}

#[cfg(kagiroi_linux_personality_active)]
fn sys_exo_linux_initial_user_v1(
    root: u64,
    stack: u64,
    cwd_or_options: u64,
    uid: u64,
    gid: u64,
    workspace_bytes: u64,
    with_service: bool,
) -> isize {
    let requested = workspace_bytes & abi::linux_forward::INITIAL_USER_FIDO_HID_REQUEST != 0;
    let network = workspace_bytes & abi::linux_forward::INITIAL_USER_BROWSER_NET_REQUEST != 0;
    let workspace_bytes = workspace_bytes
        & !(abi::linux_forward::INITIAL_USER_FIDO_HID_REQUEST
            | abi::linux_forward::INITIAL_USER_BROWSER_NET_REQUEST);
    if !usize::try_from(workspace_bytes).is_ok_and(|bytes| {
        bytes <= abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES
            && abi::linux_workspace::admissible_grant(bytes, 0)
    }) {
        return -abi::errno::EINVAL;
    }
    let Some(user) = abi::linux_forward::InitialUserV1::new(uid, gid) else {
        return -abi::errno::EINVAL;
    };
    let launcher = crate::storage::ORCHESTRATOROS_PID;
    if crate::proc::current_pid() != Some(launcher)
        || crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(launcher).is_none()
    {
        return -abi::errno::EPERM;
    }
    let (cwd, service) = if with_service {
        let mut data = [0u8; 24];
        if copy_unlocked_from_user(cwd_or_options, &mut data).is_err() {
            return -abi::errno::EFAULT;
        }
        let word = |offset: usize| u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        let Ok(server) = u32::try_from(word(8)) else {
            return -abi::errno::EINVAL;
        };
        if !crate::proc::is_reserved_pid(server) {
            return -abi::errno::EINVAL;
        }
        (word(0), Some((server, word(16))))
    } else {
        (cwd_or_options, None)
    };
    let mut mode = [0; 32];
    let enabled = requested
        && crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/fido_transport", &mut mode)
            .is_some_and(|n| mode.get(..n) == Some(b"mmio6-port1-v1".as_slice()));
    let user = user.with_fido_hid(enabled).with_browser_network(network);
    enroll_linux_image(root, stack, cwd, Some((user, workspace_bytes)), service)
}

#[cfg(kagiroi_linux_personality_active)]
fn enroll_linux_image(
    root_cap_ptr: u64,
    stack: u64,
    initial_cwd_ptr: u64,
    user: Option<(abi::linux_forward::InitialUserV1, u64)>,
    service_ptr: Option<(u32, u64)>,
) -> isize {
    let request = match RootMutationRequestV1::read_with(root_cap_ptr, read_user_cap) {
        Ok(request) => request,
        Err(code) => return code,
    };
    // Own caller input before target Mapping/CAP custody. This performs no
    // target image registry update and grants no target authority.
    let (initial_cwd, service) =
        match crate::storage::boot_namespace::initial_paths_from_user(initial_cwd_ptr, service_ptr)
        {
            Ok(paths) => paths,
            Err(code) => return code,
        };
    let pid = request.target_pid_hint();
    let read_space =
        match crate::arch::aarch64::usermode::copy::PreparedUserReadAddressSpaceV1::capture(pid) {
            Ok(owner) => owner,
            Err(()) => return -abi::errno::EBUSY,
        };
    let authority = match RootMutationAuthorityV1::capture_with_additional(request, &[]) {
        Ok(authority) => authority,
        Err(code) => return code,
    };
    if !authority.revalidate(authority.expected_root())
        || !read_space.matches_address(
            authority.target_pid(),
            authority.expected_root(),
            authority.address_pin.address_revision(),
        )
    {
        return -abi::errno::EPERM;
    }
    if user.is_some() {
        if !crate::proc::initial_image::initial_image_creator_authorized_exact(
            pid,
            authority.expected_root(),
            crate::storage::ORCHESTRATOROS_PID,
        ) {
            return -abi::errno::EPERM;
        }
    }
    let result = crate::proc::resident_task::linux_prepare_proc_image_with(
        pid,
        stack,
        initial_cwd,
        user.map(|(ids, _)| ids),
        service,
        &mut |va, out| read_space.copy_existing(va, out),
    )
    .and_then(|prepared| {
        if !authority.revalidate(authority.expected_root()) {
            return Err(-abi::errno::EPERM);
        }
        prepared.commit()
    });
    // Real CAP/RES authorization remains held through the registry commit.
    // Release it before the outer Mapping/read lifetime owner on every path.
    drop(authority);
    drop(read_space);
    let result = result.and_then(|()| match user {
        Some((ids, bytes)) => {
            crate::proc::resident_task::attach_initial_user_workspace(pid, bytes, ids)
        }
        None => Ok(()),
    });
    result.err().unwrap_or(0)
}

fn sys_exo_set_resume(entry: u64, stack: u64) -> isize {
    use abi::errno::{EBUSY, EINVAL};

    let current_pid = crate::proc::current_pid().unwrap_or(0);
    if current_pid != crate::storage::DISPLAYOS_PID {
        let count = RESUME_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if count < 4 {
            crate::serial_println!(
                "[RESUME] ignore pid={} entry=0x{:x} stack=0x{:x}",
                current_pid,
                entry,
                stack
            );
        }
        return 0;
    }
    let Some(address_identity) =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            current_pid,
        )
    else {
        return -EBUSY;
    };
    let Some(address_pin) =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            address_identity,
        )
    else {
        return -EBUSY;
    };
    let process_root = crate::proc::PROC_TABLE
        .lock()
        .get_opt(current_pid)
        .map(|proc| proc.cr3_phys);
    if process_root != Some(address_pin.root()) || !address_pin.revalidate() {
        return -EBUSY;
    }
    if crate::proc::set_entry_stack(current_pid, entry, stack).is_err() {
        return -EINVAL;
    }
    RESUME_ENTRY.store(entry, Ordering::SeqCst);
    RESUME_STACK.store(stack, Ordering::SeqCst);
    let count = RESUME_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if count < 8 {
        crate::serial_println!("[RESUME] set entry=0x{:x} stack=0x{:x}", entry, stack);
    }
    invalidate_context(current_pid);
    0
}

fn resolve_target_pid(pid: u64) -> Option<u32> {
    if pid == 0 {
        crate::proc::current_pid()
    } else if pid <= u32::MAX as u64 {
        Some(pid as u32)
    } else {
        None
    }
}

// Scheduler handoff perf-counter boundary; compatibility wrappers stay outside the main callsites.
#[inline]
fn record_sched_handoff() {
    crate::sched::perf::record_handoff();
}

#[inline]
fn record_sched_handoff_eagain_reservation() {
    crate::sched::perf::record_handoff_eagain_reservation();
}

#[inline]
fn record_sched_handoff_eagain_waitset() {
    crate::sched::perf::record_handoff_eagain_waitset();
}

#[inline]
fn record_sched_handoff_eagain_rate_limit() {
    crate::sched::perf::record_handoff_eagain_rate_limit();
}

#[derive(Clone, Copy)]
pub(crate) struct ProcControlExitTransaction {
    target_pid: u32,
    previous: ProcControlPageV1,
    doorbell_res_id: u32,
    doorbell_rights: u32,
    doorbell_mac: u64,
}

/// The target's own control page, named by its pid: the per-pid copy installs
/// the target's translation and checks the target's address space. A plain
/// copy under `with_ttbr0_for_pid(target_pid, ..)` checked the caller's
/// (current pid's) address space against the target's installed root and
/// always failed for another pid, so a KILL's exit status, EXITED flag and
/// doorbell never came out (12-10).
fn write_proc_control_page(target_pid: u32, ctrl: &ProcControlPageV1) -> bool {
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (ctrl as *const ProcControlPageV1).cast::<u8>(),
            core::mem::size_of::<ProcControlPageV1>(),
        )
    };
    crate::arch::aarch64::usermode::copy_bytes_to_user_for_pid(target_pid, PROC_CONTROL_UVA, bytes)
        .is_ok()
}

pub(crate) fn begin_proc_control_exit_transaction(
    target_pid: u32,
    status: i32,
) -> Option<ProcControlExitTransaction> {
    let mut raw = [0u8; core::mem::size_of::<ProcControlPageV1>()];
    crate::arch::aarch64::usermode::copy_bytes_from_user_for_pid(
        target_pid,
        PROC_CONTROL_UVA,
        &mut raw,
    )
    .ok()?;
    let mut ctrl = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcControlPageV1) };
    if ctrl.magic != PROC_CONTROL_MAGIC || ctrl.version != PROC_CONTROL_VERSION {
        return None;
    }
    let previous = ctrl;
    ctrl.exit_status = status;
    ctrl.exit_seq = ctrl.exit_seq.wrapping_add(1);
    ctrl.flags |= PROC_CONTROL_FLAG_EXITED;
    if !write_proc_control_page(target_pid, &ctrl) {
        return None;
    }
    Some(ProcControlExitTransaction {
        target_pid,
        previous,
        doorbell_res_id: ctrl.doorbell_res_id,
        doorbell_rights: ctrl.doorbell_rights,
        doorbell_mac: ctrl.doorbell_mac,
    })
}

pub(crate) fn rollback_proc_control_exit_transaction(
    transaction: ProcControlExitTransaction,
) -> bool {
    write_proc_control_page(transaction.target_pid, &transaction.previous)
}

pub(crate) fn commit_proc_control_exit_transaction(transaction: ProcControlExitTransaction) {
    let cap = Capability {
        res_id: transaction.doorbell_res_id,
        rights: transaction.doorbell_rights,
        mac: transaction.doorbell_mac,
    };
    let kcap = crate::cap::Capability {
        res_id: cap.res_id,
        rights: cap.rights,
        mac: cap.mac,
    };
    if !crate::cap::verify(&kcap) || (cap.rights & RIGHT_W) == 0 {
        return;
    }
    let ty = (cap.res_id >> 28) & 0xF;
    if ty != crate::event::tx::EVENT_TX_RESOURCE_TYPE as u32 {
        return;
    }
    let event_id = cap.res_id & 0x0FFF_FFFF;
    let _ = crate::event::tx::signal_event(event_id);
}

fn sys_exo_alloc_unmapped_ram_v1(count: u64, mode: u64) -> isize {
    use crate::memory::ram_resource::{
        AarchRamPageAllocatorV1, RAM_ALLOCATION_MAX_PAGES_V1, RAM_BACKINGS,
        allocate_unmapped_ram_v1,
    };
    let Ok(count) = usize::try_from(count) else {
        return -errno::EINVAL;
    };
    if !(1..=RAM_ALLOCATION_MAX_PAGES_V1).contains(&count) {
        return -errno::EINVAL;
    }
    let Some(mode) = abi::syscall::UnmappedRamModeV1::from_raw(mode) else {
        return -errno::EINVAL;
    };
    let Some(owner) = crate::proc::current_pid() else {
        return -errno::ESRCH;
    };
    match allocate_unmapped_ram_v1(
        &mut AarchRamPageAllocatorV1,
        &RAM_BACKINGS,
        owner,
        count,
        mode,
    ) {
        Ok(first_resource) => first_resource.0 as isize,
        Err(()) => -errno::EBUSY,
    }
}

fn sys_exo_alloc_and_map(root_cap_ptr: u64, vaddr: u64, perm: u64) -> isize {
    use abi::errno::{EACCES, EAGAIN, ENOMEM, EPERM};

    let perm = match root_mutation_request::page_permissions_from_syscall_v1(perm) {
        Ok(perm) => perm,
        Err(code) => return code,
    };
    if vaddr == 0 || (vaddr & 0xFFF) != 0 {
        return -EPERM;
    }
    // Reject canonical-high (kernel) addresses.
    if (vaddr & 0xFFFF_8000_0000_0000u64) != 0 {
        return -EPERM;
    }
    let current_pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => return -EPERM,
    };
    let root_request = if root_cap_ptr == 0 {
        None
    } else {
        match RootMutationRequestV1::read_with(root_cap_ptr, read_user_cap) {
            Ok(request) => Some(request),
            Err(code) => return code,
        }
    };
    let target_pid_hint = root_request
        .as_ref()
        .map(RootMutationRequestV1::target_pid_hint)
        .unwrap_or(current_pid);
    let mut prot_bits: u32 = 0;
    if (perm & PERM_R) != 0 {
        prot_bits |= 0x1;
    }
    if (perm & PERM_W) != 0 {
        prot_bits |= 0x2;
    }
    if (perm & PERM_X) != 0 {
        prot_bits |= 0x4;
    }
    let flags_bits: u32 = 0x02 | 0x10 | 0x20; // MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS

    let result = if is_userhi12_uva(vaddr) || (vaddr < 0x4000_0000 && root_request.is_some()) {
        // The exact address-space owner is acquired before the new RES owner
        // and root CapTable custody.  This is the canonical global order and
        // it remains held through descriptor rollback and allocator return.
        let mut failure = abi::alloc_and_map_failure::Record {
            current_pid,
            target_pid: target_pid_hint,
            address: vaddr,
            permissions: perm,
            explicit_root_request: root_request.is_some(),
            site: abi::alloc_and_map_failure::Site::Capture,
            source_errno: None,
            authority_site: None,
            map_site: None,
            identity: None,
            counter: 0,
            frequency: 0,
        };
        let address_authority =
            match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_for_alloc_and_map(
                target_pid_hint,
                &[(vaddr, 4096)],
                &mut failure,
            ) {
                Ok(authority) => authority,
                Err(errno) => {
                    failure.source_errno=Some(errno as i64);
                    crate::memory::mapping_lease::observe_alloc_and_map_failure(failure);
                    return -EACCES;
                }
            };
        let allocation = match crate::arch::aarch64::paging::alloc_user_page_typed() {
            Some(identity) => identity,
            None => return -ENOMEM,
        };
        let pa = allocation.physical_start();
        let pfn = pa >> 12;
        if pfn >= abi::iommu::DMA_PFN_EXCLUSIVE_END_V1 {
            if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                allocation,
                address_authority.mutation(),
            ) {
                crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
            }
            return -ENOMEM;
        }
        let res = ResId::make(0, pfn as u32);
        use crate::memory::page_resource_publication::{FreshPageRowV1, claim_fresh_page_row};
        let page_owner = match claim_fresh_page_row(&crate::RES_TABLE, res, target_pid_hint) {
            FreshPageRowV1::Claimed(custody) => custody,
            // A fresh page whose row still has an owner is an allocator/RES
            // divergence. Preserve the older authority and do not recycle the
            // possibly aliased frame.
            FreshPageRowV1::StillOwned => {
                crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
            }
            refused @ (FreshPageRowV1::AskAgain | FreshPageRowV1::NoRoom) => {
                if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                    allocation,
                    address_authority.mutation(),
                ) {
                    crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
                }
                // EAGAIN leaves nothing behind: the caller asks for the same
                // page again once the exit elsewhere has passed.
                return if matches!(refused, FreshPageRowV1::AskAgain) {
                    -EAGAIN
                } else {
                    -ENOMEM
                };
            }
        };
        let authority = if let Some(request) = root_request {
            match RootMutationAuthorityV1::capture_with_additional(request, &[]) {
                Ok(authority) => Some(authority),
                Err(code) => {
                    page_owner.rollback_capability_publication();
                    if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                        allocation,
                        address_authority.mutation(),
                    ) {
                        crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
                    }
                    return code;
                }
            }
        } else {
            None
        };
        let target_pid = authority
            .as_ref()
            .map(RootMutationAuthorityV1::target_pid)
            .unwrap_or(current_pid);
        if target_pid != address_authority.pid()
            || authority
                .as_ref()
                .is_some_and(|authority| !authority.revalidate(address_authority.root()))
            || !address_authority.revalidate()
        {
            drop(authority);
            page_owner.rollback_capability_publication();
            if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                allocation,
                address_authority.mutation(),
            ) {
                crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
            }
            failure.site = abi::alloc_and_map_failure::Site::Revalidation;
            crate::memory::mapping_lease::observe_alloc_and_map_failure(failure);
            return -EACCES;
        }
        let mapped = crate::memory::proc_mem::map_user_page_pool_mapping_with_exact_authority(
            target_pid,
            vaddr,
            allocation,
            perm,
            prot_bits,
            flags_bits,
            &address_authority,
            page_owner,
            &mut failure,
            |root| {
                authority
                    .as_ref()
                    .is_none_or(|authority| authority.revalidate(root))
            },
        );
        if let Err(errno) = mapped {
            drop(authority);
            if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                allocation,
                address_authority.mutation(),
            ) {
                crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
            }
            failure.source_errno = Some(errno as i64);
            crate::memory::mapping_lease::observe_alloc_and_map_failure(failure);
            return -EACCES;
        }
        0
    } else if vaddr < 0x4000_0000 {
        // Root-authorized low image pages use the exact 4 KiB transaction
        // above. Only the existing current-process caller uses coarse blocks.
        let mapped = crate::memory::proc_mem::allocate_low_user_mapping(
            current_pid,
            vaddr,
            4096,
            prot_bits,
            flags_bits,
            (perm & PERM_X) != 0,
        );
        match mapped {
            Ok(()) => 0,
            Err(ENOMEM) => -ENOMEM,
            Err(EPERM) => -EPERM,
            Err(_) => -EACCES,
        }
    } else {
        -EPERM
    };
    result
}

// The shared owner is executed by the host fault harness; these leaves alone
// access the actual locked/accounted AArch64 allocator and fail-stop path.
struct AarchIrqRingPageAllocatorV1<'a> {
    mutation: &'a dyn crate::memory::mapping_lease::MappingMutationAuthority,
}

impl crate::memory::irq_ring_allocation::IrqRingPageAllocatorV1
    for AarchIrqRingPageAllocatorV1<'_>
{
    fn allocate_page(
        &mut self,
    ) -> Option<crate::memory::allocator_provenance_core::AllocationIdentityV1> {
        crate::arch::aarch64::paging::alloc_user_page_typed()
    }

    fn allocate_buffer(
        &mut self,
        count: usize,
    ) -> Result<
        Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
        crate::memory::allocator_provenance_core::AllocatorProvenanceError,
    > {
        crate::arch::aarch64::paging::alloc_user_pages_contiguous_typed(count)
    }

    fn return_page_infallible(
        &mut self,
        identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    ) {
        if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(identity, self.mutation)
        {
            crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
        }
    }
}

fn sys_exo_bind_irq2(cap_ptr: u64, ring_len: u32, out_uva: u64) -> isize {
    const EPERM: isize = errno::EPERM;
    const EINVAL: isize = errno::EINVAL;
    const EACCES: isize = errno::EACCES;
    const ENOMEM: isize = errno::ENOMEM;
    const PAGE_SIZE: u64 = 4096;
    const IRQ_RING2_UVA_BASE: u64 = 0x0000_0003_3400_0000;
    const IRQ_RING2_STRIDE: u64 = 0x20_000; // 128KiB per IRQ line

    let _ = writeln!(
        UartWriter,
        "[IRQ] sys_exo_bind_irq2 enter cap=0x{:x} len={} out=0x{:x}",
        cap_ptr, ring_len, out_uva
    );
    if cap_ptr == 0 || out_uva == 0 || ring_len < 4 {
        return -EINVAL;
    }
    if !validate_user_range(cap_ptr, core::mem::size_of::<Capability>())
        || !validate_user_range(out_uva, core::mem::size_of::<[u64; 3]>())
    {
        return -EPERM;
    }

    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let Some(identity) =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(owner_pid)
    else {
        return -EPERM;
    };
    let owner_l0 = identity.root;
    if owner_l0 == 0 {
        return -EPERM;
    }

    let mut cap_raw = [0u8; core::mem::size_of::<Capability>()];
    if copy_unlocked_from_user(cap_ptr, &mut cap_raw).is_err() {
        return -EPERM;
    }
    let cap = unsafe { ptr::read_unaligned(cap_raw.as_ptr().cast::<Capability>()) };
    let kernel_cap = crate::cap::Capability {
        res_id: cap.res_id,
        rights: cap.rights,
        mac: cap.mac,
    };
    if !crate::cap::verify(&kernel_cap) {
        return -EACCES;
    }
    let Some(rights) = crate::cap::Rights::from_bits(cap.rights) else {
        return -EACCES;
    };
    if !rights.contains(crate::cap::Rights::X) {
        return -EACCES;
    }
    let res = crate::cap::resid::ResId::new(cap.res_id);
    if res.ty() != 0x1 {
        return -EACCES;
    }
    let irq_line = res.payload();
    if !is_valid_irq_line(irq_line) {
        return -EINVAL;
    }

    // Fault preparation may acquire MappingLease and must finish before the
    // exclusive mutation owner. Release its reader before taking the writer.
    let output = match crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(
        out_uva,
        core::mem::size_of::<[u64; 3]>(),
    ) {
        Ok(output) => output,
        Err(_) => return -EPERM,
    };
    drop(output);
    let address_authority =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent_deferred(
            owner_pid,
        ) {
            Ok(authority) if authority.root() == owner_l0 => authority,
            _ => return -EBUSY,
        };

    let capability_request = crate::cap::table::ExactCapabilityMutationRequestV1::resident(
        owner_pid,
        kernel_cap,
        crate::cap::Rights::X.bits(),
    );
    let Some(capability_authority) =
        crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[capability_request])
    else {
        return -EACCES;
    };
    let Some(resource_authority) = capability_authority.authority_for(kernel_cap) else {
        return -EACCES;
    };
    let resource_meta = resource_authority.meta;
    if resource_meta.owner != owner_pid || !capability_authority.revalidate_capability(kernel_cap) {
        return -EACCES;
    }
    let Some(binding_update) = prepare_irq_binding_update(irq_line, owner_pid) else {
        return -EBUSY;
    };
    let observed_irq_owner = binding_update.observed_owner_pid();
    let pci_trigger = crate::arch::aarch64::pci::firmware_irq_trigger(irq_line);
    if let Some(trigger) = pci_trigger {
        if trigger != 4 {
            return -EINVAL;
        }
        if !binding_update.pci_binding_vacant() {
            return -EBUSY;
        }
    }
    let mut pci_pin = if pci_trigger.is_some() {
        match crate::cap::res_table::RES_TABLE.pin_dependency_authority(res, resource_authority) {
            Ok(pin) => Some(pin),
            Err(_) => return -EBUSY,
        }
    } else {
        None
    };
    if observed_irq_owner != 0 && observed_irq_owner != owner_pid {
        return -EBUSY;
    }

    // Reuse is valid only for the same exact owner generation. The opaque
    // update guard keeps the old address lifetime sealed across every KVA
    // dereference; a cross-owner transfer always receives freshly mapped ring
    // pages.
    let snapshot = if observed_irq_owner == owner_pid {
        binding_update.ring2_snapshot()
    } else {
        crate::arch::aarch64::irq::Ring2Snapshot {
            state_kva: 0,
            buf_kva: 0,
            doorbell_kva: 0,
            len: 0,
            state_uva: 0,
            buf_uva: 0,
            doorbell_uva: 0,
        }
    };
    let existing_state_kva = snapshot.state_kva;
    let existing_buf_kva = snapshot.buf_kva;
    let existing_doorbell_kva = snapshot.doorbell_kva;
    let existing_len = snapshot.len;
    let existing_state_uva = snapshot.state_uva;
    let existing_buf_uva = snapshot.buf_uva;
    let existing_doorbell_uva = snapshot.doorbell_uva;
    if existing_state_kva != 0
        && existing_buf_kva != 0
        && existing_doorbell_kva != 0
        && existing_len != 0
        && existing_state_uva != 0
        && existing_buf_uva != 0
        && existing_doorbell_uva != 0
    {
        // The same exact authority keeps the old address generation and
        // mappings alive; no second MappingLease/Proc preparation is needed.
        if binding_update.owner_root() != owner_l0 {
            return -EPERM;
        }
        if ring_len != existing_len {
            let _ = writeln!(
                UartWriter,
                "[IRQ] bind2 reuse mismatch line={} req_len={} cur_len={}",
                irq_line, ring_len, existing_len
            );
            return -EINVAL;
        }
        let buf_bytes = match (ring_len as usize).checked_mul(core::mem::size_of::<ExoEvent>()) {
            Some(v) => v,
            None => return -EINVAL,
        };
        let out = [existing_state_uva, existing_buf_uva, existing_doorbell_uva];
        let bytes = unsafe {
            core::slice::from_raw_parts(out.as_ptr() as *const u8, core::mem::size_of::<[u64; 3]>())
        };
        if crate::arch::aarch64::usermode::copy::copy_bytes_to_user_with_mutation(
            &address_authority,
            out_uva,
            bytes,
        )
        .is_err()
        {
            return -EPERM;
        }
        unsafe {
            let state = existing_state_kva as *mut crate::arch::aarch64::irq::IrqRingState;
            (*state).write.store(0, Ordering::Release);
            core::ptr::write_volatile(&mut (*state).len, ring_len);
            let doorbell = existing_doorbell_kva as *mut crate::arch::aarch64::irq::IrqRingDoorbell;
            (*doorbell).read.store(0, Ordering::Release);
            let buf = existing_buf_kva as *mut u8;
            core::ptr::write_bytes(buf, 0, buf_bytes);
            cache_clean_range(
                state as *const u8,
                core::mem::size_of::<crate::arch::aarch64::irq::IrqRingState>(),
            );
            cache_clean_range(
                doorbell as *const u8,
                core::mem::size_of::<crate::arch::aarch64::irq::IrqRingDoorbell>(),
            );
            cache_clean_range(buf as *const u8, buf_bytes);
        }
        binding_update.commit_ring2(
            owner_l0,
            existing_state_kva,
            existing_buf_kva,
            existing_doorbell_kva,
            ring_len,
            existing_state_uva,
            existing_buf_uva,
            existing_doorbell_uva,
            || (),
        );
        if should_enable_gic_intid(irq_line) {
            enable_gic_intid(irq_line);
        }
        let _ = writeln!(
            UartWriter,
            "[IRQ] bind2 reuse line={} state=0x{:x} buf=0x{:x} doorbell=0x{:x} len={}",
            irq_line, existing_state_uva, existing_buf_uva, existing_doorbell_uva, ring_len
        );
        return 0;
    }

    let buf_bytes = match (ring_len as u64).checked_mul(core::mem::size_of::<ExoEvent>() as u64) {
        Some(v) => v,
        None => return -EINVAL,
    };
    let buf_pages = core::cmp::max(1, align_up_u64(buf_bytes, PAGE_SIZE) / PAGE_SIZE);
    let total_pages = 1 + buf_pages + 1;
    if total_pages * PAGE_SIZE > IRQ_RING2_STRIDE {
        return -EINVAL;
    }
    let base = IRQ_RING2_UVA_BASE + (irq_line as u64) * IRQ_RING2_STRIDE;
    let state_uva = base;
    let buf_uva = base + PAGE_SIZE;
    let doorbell_uva = base + PAGE_SIZE * (1 + buf_pages);
    if !is_userhi12_uva(state_uva) || !is_userhi12_uva(buf_uva) || !is_userhi12_uva(doorbell_uva) {
        return -EINVAL;
    }
    let out = [state_uva, buf_uva, doorbell_uva];
    let bytes = unsafe {
        core::slice::from_raw_parts(out.as_ptr() as *const u8, core::mem::size_of::<[u64; 3]>())
    };
    if crate::arch::aarch64::usermode::copy::copy_bytes_to_user_with_mutation(
        &address_authority,
        out_uva,
        bytes,
    )
    .is_err()
    {
        return -EPERM;
    }

    // Retain exact allocator generations until the ProcMem batch publishes.
    // Every partial allocation/failed-map Drop borrows this same mutation
    // guard, including while exact capability custody is still held.
    let mut allocator = AarchIrqRingPageAllocatorV1 {
        mutation: address_authority.mutation(),
    };
    let allocations =
        match crate::memory::irq_ring_allocation::PendingIrqRingPageAllocationsV1::prepare(
            buf_pages as usize,
            &mut allocator,
        ) {
            Ok(allocations) => allocations,
            Err(()) => return -ENOMEM,
        };
    let (state_pa, buf_pa, doorbell_pa) = allocations.physical_layout();

    // Map the shared ring pages through the ProcMem receipt transaction.
    let ring_perm = PERM_R | PERM_W | PERM_UC;
    let mut mapped_pages = Vec::new();
    if mapped_pages
        .try_reserve_exact(total_pages as usize)
        .is_err()
    {
        return -ENOMEM;
    }
    mapped_pages.push((state_uva, state_pa));
    for i in 0..buf_pages {
        mapped_pages.push((buf_uva + i * PAGE_SIZE, buf_pa + i * PAGE_SIZE));
    }
    mapped_pages.push((doorbell_uva, doorbell_pa));
    let flags_bits: u32 = 0x02 | 0x10 | 0x20;
    if crate::memory::proc_mem::map_user_page_pool_mappings_authorized(
        owner_pid,
        &mapped_pages,
        ring_perm,
        0x1 | 0x2,
        flags_bits,
        &address_authority,
        |root| root == owner_l0 && capability_authority.revalidate_all(),
    )
    .is_err()
    {
        return -EACCES;
    }
    allocations.commit_to_proc_mem();
    if !capability_authority.revalidate_all() {
        return -EACCES;
    }

    // Initialize shared pages (kernel KVA).
    unsafe {
        let state_kva = phys_to_virt(state_pa) as *mut crate::arch::aarch64::irq::IrqRingState;
        core::ptr::write_volatile(
            state_kva,
            crate::arch::aarch64::irq::IrqRingState {
                write: AtomicU32::new(0),
                len: ring_len,
            },
        );
        let doorbell_kva =
            phys_to_virt(doorbell_pa) as *mut crate::arch::aarch64::irq::IrqRingDoorbell;
        core::ptr::write_volatile(
            doorbell_kva,
            crate::arch::aarch64::irq::IrqRingDoorbell {
                read: AtomicU32::new(0),
            },
        );
        let buf_kva = phys_to_virt(buf_pa);
        core::ptr::write_bytes(buf_kva, 0, (buf_pages * PAGE_SIZE) as usize);
        cache_clean_range(
            state_kva as *const u8,
            core::mem::size_of::<crate::arch::aarch64::irq::IrqRingState>(),
        );
        cache_clean_range(
            doorbell_kva as *const u8,
            core::mem::size_of::<crate::arch::aarch64::irq::IrqRingDoorbell>(),
        );
        cache_clean_range(buf_kva as *const u8, (buf_pages * PAGE_SIZE) as usize);
        if pci_trigger.is_some()
            && !binding_update.prepare_pci_line(
                resource_authority,
                pci_pin.take().expect("retained actual IRQ resource"),
                owner_l0,
            )
        {
            return -errno::EIO;
        }
        binding_update.commit_ring2(
            owner_l0,
            state_kva as u64,
            buf_kva as u64,
            doorbell_kva as u64,
            ring_len,
            state_uva,
            buf_uva,
            doorbell_uva,
            || (),
        );
    }

    if pci_trigger.is_none() && should_enable_gic_intid(irq_line) {
        enable_gic_intid(irq_line);
    }
    let _ = writeln!(
        UartWriter,
        "[IRQ] bind2 line={} state=0x{:x} buf=0x{:x} doorbell=0x{:x} len={}",
        irq_line, state_uva, buf_uva, doorbell_uva, ring_len
    );
    0
}

fn sys_exo_pci_irq_control_v1(input: u64, output: u64, reserved: u64) -> isize {
    use abi::{errno, pci_irq as a};
    if input == 0 || output == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<a::ControlRequest>()];
    if copy_unlocked_from_user(input, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<a::ControlRequest>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let Some(identity) =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
    else {
        return -errno::EPERM;
    };
    let Some(address) =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )
    else {
        return -errno::EBUSY;
    };
    let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output,
        core::mem::size_of::<a::LineObservation>(),
    ) {
        Ok(p) => p,
        Err(()) => return -errno::EINVAL,
    };
    let operand = crate::cap::table::ExactCapabilityMutationRequestV1::resident(
        pid,
        request.capability,
        crate::cap::Rights::X.bits(),
    );
    let fence_refusals = crate::RES_TABLE.owner_fence_refusals();
    let Some(caps) = crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[operand])
    else {
        // A group exit elsewhere refuses owner operations while it installs
        // its fence. That refusal changed nothing and ends with the exit, so
        // the owner hears EBUSY and asks again; only an EPERM loses the line.
        return if crate::RES_TABLE.owner_fence_refusals() != fence_refusals {
            -errno::EBUSY
        } else {
            -errno::EPERM
        };
    };
    let result =
        crate::arch::aarch64::irq::control_pci_line(pid, request, &caps, &address, |data| {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (data as *const a::LineObservation).cast::<u8>(),
                    core::mem::size_of_val(data),
                )
            };
            prepared.copy_exact(bytes).is_ok()
        });
    drop(caps);
    drop(address);
    result.err().unwrap_or(0)
}

/// Directed yield/handoff to a selected Direct target in the IRQ path's order
/// (`resume_selected_direct`): complete a blocked wait under the selection,
/// hold the run-queue source, then ask reservation, which rejects blocked PIDs.
fn resume_selected_direct_target(
    owner: crate::sched::arch::SelectedDispatchV1,
    core: usize,
) -> Result<crate::sched::arch::SelectedDispatchV1, isize> {
    use crate::sched::blocked_wait_dispatch_core::{
        DirectedResumeRefusalV1, resume_selected_direct,
    };
    resume_selected_direct(
        owner,
        |owner| owner.revalidate_custody() && owner.peer_current_is_clear(),
        |owner| crate::sched::waitset::prepare_switch_wait(owner.pid()),
        |owner| owner.retain_explicit_runnable_source().ok(),
        |owner| crate::sched::reservation::can_run(owner.pid(), core),
    )
    .map_err(|refusal| match refusal {
        DirectedResumeRefusalV1::Resume => {
            record_sched_handoff_eagain_waitset();
            -errno::EBUSY
        }
        DirectedResumeRefusalV1::RunnableSource => -errno::EBUSY,
        DirectedResumeRefusalV1::Reservation => {
            record_sched_handoff_eagain_reservation();
            -errno::EAGAIN
        }
    })
}

fn sys_exo_yield_to(tf: &mut TrapFrame, pid: u64) -> isize {
    tf.set_x(0, 0);
    let current_pid = crate::proc::current_pid().unwrap_or(0);
    let core = crate::sched::arch::current_core_id();
    let target = if pid == 0 {
        // Claim before requeueing the outgoing PID so Empty preserves the
        // legacy no-wake path; the owner is consumed by the composed switch.
        match crate::sched::arch::pull_next_dispatch_matching(|candidate| candidate != current_pid)
        {
            Ok(Some(owner)) => {
                crate::sched::wake_pid(current_pid);
                return match crate::arch::aarch64::usermode::context::switch_selected_dispatch_from_run_queue(
                    owner, tf,
                ) {
                    Ok(SwitchToNextDispatchOutcomeV1::Switched { .. }) => 0,
                    Ok(SwitchToNextDispatchOutcomeV1::Empty) => -errno::EBUSY,
                    Err(error) => {
                        tf.set_x(0, error as u64);
                        error
                    }
                };
            }
            Ok(None) => crate::proc::PROC_TABLE
                .lock()
                .first_active_pid()
                .unwrap_or(0),
            Err(_) => {
                let error = -errno::EBUSY;
                tf.set_x(0, error as u64);
                return error;
            }
        }
    } else {
        pid as u32
    };
    if target == 0 || target == current_pid {
        return 0;
    }
    if !crate::sched::config::pid_allowed_on_core(target, core) {
        return -errno::EBUSY;
    }
    // Select the target before waking/retaining the outgoing queue source.
    let owner = match crate::sched::arch::select_direct_dispatch(target) {
        Ok(owner) => owner,
        Err(crate::sched::arch::PullNextDispatchErrorV1::InvalidDirectTarget) => {
            return -errno::EINVAL;
        }
        Err(_) => return -errno::EBUSY,
    };
    let owner = match resume_selected_direct_target(owner, core) {
        Ok(owner) => owner,
        Err(error) => return error,
    };
    if current_pid != 0 {
        crate::sched::wake_pid(current_pid);
    }
    let ret = match crate::arch::aarch64::usermode::context::switch_selected_dispatch_from_run_queue(
        owner, tf,
    ) {
        Ok(SwitchToNextDispatchOutcomeV1::Switched { pid, .. }) if pid == target => 0,
        Ok(_) => -errno::EBUSY,
        Err(error) => error,
    };
    if ret != 0 {
        tf.set_x(0, ret as u64);
    }
    ret
}

fn sys_exo_sched_handoff(tf: &mut TrapFrame, pid: u64, quantum: u64) -> isize {
    static HANDOFF_BUSY_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

    tf.set_x(0, 0);
    let core = handoff_core_index();
    let current_pid = crate::proc::current_pid().unwrap_or(0);
    if handoff_active() {
        let armed_target = handoff_target_pid_for_core(core);
        if armed_target == current_pid && current_pid != 0 {
            let n = HANDOFF_BUSY_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if n < 64 {
                crate::serial_println!(
                    "[SCHED][HANDOFF][busy] reason=reentrant core={} current={} armed_target={}",
                    core,
                    current_pid,
                    armed_target
                );
            }
            return -errno::EBUSY;
        }
        let _ = handoff_disarm_current_core();
    }
    let mut selected_owner = None;
    let mut target = pid as u32;
    if target == 0 {
        // Handoff policy needs the exact target before arming its lease. Keep
        // non-copyable source custody until `switch_selected_dispatch`.
        match crate::sched::arch::pull_next_dispatch_matching(|candidate| candidate != current_pid)
        {
            Ok(Some(owner)) => {
                target = owner.pid();
                selected_owner = Some(owner);
            }
            Ok(None) => {
                target = crate::proc::PROC_TABLE
                    .lock()
                    .first_active_pid()
                    .unwrap_or(0);
            }
            Err(_) => return -errno::EBUSY,
        }
    }
    if target == 0 || target == current_pid {
        return 0;
    }
    if crate::proc::PROC_TABLE.lock().get_opt(target).is_none() {
        return -errno::ENOENT;
    }
    if selected_owner.is_none() && !crate::sched::config::pid_allowed_on_core(target, core) {
        let n = HANDOFF_BUSY_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n < 64 {
            let mask = crate::sched::config::current_affinity(target).unwrap_or(0);
            crate::serial_println!(
                "[SCHED][HANDOFF][busy] reason=affinity core={} current={} target={} mask=0x{:x}",
                core,
                current_pid,
                target,
                mask
            );
        }
        return -errno::EBUSY;
    }
    let mut selected_owner = match selected_owner {
        // A run-queue source is not a blocked wait.
        Some(owner) => owner,
        None => {
            let owner = match crate::sched::arch::select_direct_dispatch(target) {
                Ok(owner) => owner,
                Err(_) => return -errno::EBUSY,
            };
            match resume_selected_direct_target(owner, core) {
                Ok(owner) => owner,
                Err(error) => return error,
            }
        }
    };
    // Only an admitted target consumes the per-core handoff window, as before
    // the directed order moved selection first; a refusal here drops a
    // run-queue owner, which restores the target to the queue.
    {
        const HANDOFF_RATE_LIMIT: u32 = 2000;
        let hz = crate::sched::arch::tick_hz();
        let now_tick = crate::sched::arch::tick_count();
        let window = HANDOFF_RATE_WINDOW_TICK[core].load(Ordering::Acquire);
        if window == 0 || (hz != 0 && now_tick.saturating_sub(window) >= hz) {
            HANDOFF_RATE_WINDOW_TICK[core].store(now_tick, Ordering::Release);
            HANDOFF_RATE_COUNT[core].store(0, Ordering::Release);
        }
        let count = HANDOFF_RATE_COUNT[core].fetch_add(1, Ordering::AcqRel) + 1;
        if count > HANDOFF_RATE_LIMIT {
            record_sched_handoff_eagain_rate_limit();
            return -errno::EAGAIN;
        }
    }
    if current_pid != 0 {
        crate::sched::wake_pid(current_pid);
        let generation = match handoff_arm_handoff_lease(core, current_pid, target, quantum) {
            Ok(generation) => generation,
            Err(_) => {
                let _ = handoff_disarm_current_core();
                return -errno::EBUSY;
            }
        };
        if generation == 0 {
            let _ = handoff_disarm_current_core();
            let _ = handoff_clear_resume_pid(current_pid);
            return -errno::EBUSY;
        }
        if selected_owner
            .bind_handoff_entry_generation(generation)
            .is_err()
        {
            let _ = handoff_disarm_current_core();
            let _ = handoff_clear_resume_pid(current_pid);
            return -errno::EBUSY;
        }
    }
    record_sched_handoff();
    let ret = match crate::arch::aarch64::usermode::context::switch_selected_dispatch_from_run_queue(
        selected_owner,
        tf,
    ) {
        Ok(SwitchToNextDispatchOutcomeV1::Switched { pid, .. }) if pid == target => 0,
        Ok(_) => -errno::EBUSY,
        Err(error) => error,
    };
    if ret != 0 {
        let _ = handoff_disarm_current_core();
        let _ = handoff_clear_resume_pid(current_pid);
        tf.set_x(0, ret as u64);
    }
    ret
}

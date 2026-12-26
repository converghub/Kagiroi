pub(super) fn sys_exo_kill(pid: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    let Some(target_pid) = resolve_target_pid(pid) else {
        return (-EINVAL) as usize;
    };
    let Some(caller_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    if crate::proc::is_reserved_pid(target_pid) {
        return (-EPERM) as usize;
    }

    if crate::proc::PROC_TABLE.lock().get_opt(target_pid).is_none() {
        return (-ENOENT) as usize;
    }

    let caller_ns = crate::namespace::binding_or_unbound(caller_pid).pid;
    let target_ns = crate::namespace::binding_or_unbound(target_pid).pid;
    if caller_ns != target_ns {
        return (-EPERM) as usize;
    }

    const KILL_STATUS: i32 = 128 + 9;
    if target_pid == caller_pid {
        return sys_exit(KILL_STATUS as usize, 0, 0, 0, 0, 0);
    }

    let Ok(retirement) =
        crate::arch::x86_64::execution::prepare_absent_execution_retirement_v1(target_pid)
    else {
        return (-EBUSY) as usize;
    };
    let Some(publish_exit) =
        crate::proc::exit_completion::prepare_x86_exit_status(target_pid, KILL_STATUS, retirement)
    else {
        return (-EBUSY) as usize;
    };
    publish_exit();
    update_proc_control_exit(target_pid, KILL_STATUS);
    crate::sched::hint::clear_pid(target_pid);
    crate::sched::clear_pid_stats(target_pid);
    0
}

pub(super) fn sys_exo_abort_env(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    // x86_64 keeps V1 creation semantics until the same one-shot creation
    // transaction is implemented. Do not inspect user pointers here.
    (-38isize) as usize
}

pub(super) fn sys_exo_wait(
    pid: usize,
    nohang: usize,
    flags: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if !abi::syscall::exo_wait_flags_valid_v1(pid as u64, nohang as u64, flags as u64) {
        return (-EINVAL) as usize;
    }
    // 簡易 wait: カーネル境界を踏み、resched フラグを確認するだけの軽量プリミティブ。
    // 以前はここで sched_hint / display への yield を行っていたが、ユーザ空間コンテキストを
    // 毎回初期エントリへリセットしてしまい DisplayOS シェルが再入を繰り返す退行が発生したため、
    // cross-pid yield は廃止する（スケジュール切替は timer/preempt に任せる）。
    crate::sched::perf::record_wait_call();
    if pid != 0 {
        let Some(current_pid) = crate::proc::current_pid() else {
            return (-EPERM) as usize;
        };
        let Some(target_pid) = resolve_target_pid(pid) else {
            return (-EINVAL) as usize;
        };
        if target_pid == current_pid {
            return (-EINVAL) as usize;
        }

        return crate::proc::exit_completion::native_exit_wait(current_pid, target_pid, flags as u64)
            as usize;
    }

    let core = crate::arch::x86_64::cpu::current_core_id();
    // hint キューはここでは消費しない（コンテキスト保存なしの yield_to を避ける）

    // resched フラグは副作用を残さないよう都度クリア
    let _ = crate::sched::should_resched_and_clear(core);
    0
}

pub(super) fn sys_exo_waitset_wait(
    mask: usize,
    timeout_ns: usize,
    out_events: usize,
    out_len: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::waitset::{WAITSET_CANCEL, WAITSET_TIMER0};
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let mut mask = mask as u64;
    mask &= !WAITSET_CANCEL;
    if mask == 0 {
        return 0;
    }
    if out_events != 0 && out_len < core::mem::size_of::<u64>() {
        return (-EINVAL) as usize;
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);

    crate::sched::perf::record_wait_call();
    let mut ready = crate::sched::waitset::pop_ready(pid, mask);
    if ready != 0 {
        crate::sched::perf::record_wait_wakeup(ready);
        if out_events != 0 {
            let bytes = ready.to_le_bytes();
            if copy_bytes_to_user(phys_off, out_events, 0, &bytes).is_err() {
                return (-EINVAL) as usize;
            }
        }
        return ready.count_ones() as usize;
    }

    let mut deadline_tick: Option<u64> = None;
    let mut deadline_from_timer0 = false;
    let hz = crate::sched::arch::tick_hz();
    if timeout_ns != 0 && hz != 0 {
        let ticks =
            ((timeout_ns as u128) * (hz as u128) + 1_000_000_000u128 - 1) / 1_000_000_000u128;
        let ticks = core::cmp::max(1, ticks as u64);
        deadline_tick = Some(crate::sched::arch::tick_count().saturating_add(ticks));
    } else if (mask & WAITSET_TIMER0) != 0 {
        deadline_tick = Some(crate::sched::arch::tick_count().saturating_add(1));
        deadline_from_timer0 = true;
    }
    let now_tick = crate::sched::arch::tick_count();
    if let Some(res_deadline) = crate::sched::reservation::next_period_deadline(pid, now_tick) {
        deadline_tick = Some(match deadline_tick {
            Some(d) => {
                if deadline_from_timer0 {
                    res_deadline
                } else {
                    core::cmp::min(d, res_deadline)
                }
            }
            None => res_deadline,
        });
    }

    let start_tick = now_tick;
    let mut slept = false;
    crate::sched::waitset::begin_wait(pid, mask, deadline_tick, out_events as u64, out_len as u32);
    crate::sched::waitset::set_blocked_reason(pid, crate::sched::waitset::BLOCK_REASON_EXO_WAITSET);
    crate::sched::waitset::set_blocked(pid, true);
    loop {
        ready = crate::sched::waitset::pop_ready(pid, mask);
        if ready != 0 {
            break;
        }
        if let Some(deadline) = deadline_tick {
            let now = crate::sched::arch::tick_count();
            if now >= deadline {
                if (mask & WAITSET_TIMER0) != 0 {
                    ready |= WAITSET_TIMER0;
                }
                break;
            }
        }
        slept = true;
        x86_64::instructions::interrupts::enable_and_hlt();
    }

    crate::sched::waitset::set_blocked(pid, false);
    crate::sched::waitset::clear_wait(pid);
    let end_tick = crate::sched::arch::tick_count();
    let mut delta = end_tick.saturating_sub(start_tick);
    if slept && delta == 0 {
        delta = 1;
    }
    crate::sched::perf::record_wait_sleep_ticks(delta);
    crate::sched::perf::record_wait_wakeup(ready);
    if out_events != 0 {
        let bytes = ready.to_le_bytes();
        if copy_bytes_to_user(phys_off, out_events, 0, &bytes).is_err() {
            return (-EINVAL) as usize;
        }
    }
    ready.count_ones() as usize
}

pub(super) fn sys_exo_waitset_ctl(
    _op: usize,
    _handle: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    0
}

fn read_root_mutation_capability_v1(
    caller_root: x86_64::PhysAddr,
    physical_memory_offset: x86_64::VirtAddr,
    capability_uva: usize,
) -> Option<crate::cap::Capability> {
    if capability_uva == 0 {
        return None;
    }
    let mut bytes = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    copy_from_parent_uva(
        caller_root,
        physical_memory_offset,
        capability_uva,
        &mut bytes,
    )
    .ok()?;
    Some(unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<crate::cap::Capability>()) })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RootMutationAuthorityBindingV1 {
    capability: crate::cap::Capability,
    resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    target_pid: u32,
    expected_root: u64,
    root_incarnation: u64,
    address_revision: u64,
}

impl RootMutationAuthorityBindingV1 {
    fn from_exact_observation(
        capability: crate::cap::Capability,
        resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        root_pid: u32,
        expected_root: u64,
        root_incarnation: u64,
        address_revision: u64,
        capability_valid: bool,
    ) -> Option<Self> {
        let resource = crate::cap::resid::ResId::new(capability.res_id);
        let target_pid = resource.payload();
        if !capability_valid
            || resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || target_pid == 0
            || root_pid != target_pid
            || resource_authority.meta.owner != target_pid
            || resource_authority.meta.generation == 0
            || resource_authority.incarnation == 0
            || !crate::cap::Rights::from_bits_truncate(capability.rights)
                .contains(crate::cap::Rights::M)
            || expected_root == 0
            || root_incarnation == 0
            || address_revision == 0
        {
            return None;
        }
        Some(Self {
            capability,
            resource_authority,
            target_pid,
            expected_root,
            root_incarnation,
            address_revision,
        })
    }

    fn matches_current_state(
        self,
        observed_resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        observed_root_pid: u32,
        observed_root: u64,
        observed_root_incarnation: u64,
        observed_address_revision: u64,
        capability_valid: bool,
        root_pin_valid: bool,
    ) -> bool {
        capability_valid
            && root_pin_valid
            && self.resource_authority == observed_resource_authority
            && observed_resource_authority.meta.owner == self.target_pid
            && observed_resource_authority.meta.generation != 0
            && observed_resource_authority.incarnation != 0
            && observed_root_pid == self.target_pid
            && observed_root == self.expected_root
            && observed_root_incarnation == self.root_incarnation
            && observed_address_revision == self.address_revision
    }
}

/// Move-only authorization custody for one exact environment-root capability
/// and one exact live x86 address-space incarnation.
struct RootMutationAuthorityV1 {
    binding: RootMutationAuthorityBindingV1,
    target_namespace: abi::namespace::NamespaceId,
    // Drop the address identity first, then the batch releases CapTable before
    // its canonical RES pins. Acquisition is the exact reverse order.
    root_pin: crate::arch::x86_64::paging::LivePageTableRootIdentityPinV1,
    capability_authority: crate::cap::table::ExactCapabilityMutationAuthorityV1,
}

impl RootMutationAuthorityV1 {
    fn capture(capability: crate::cap::Capability) -> Option<Self> {
        Self::capture_with_additional(capability, &[])
    }

    fn capture_with_additional(
        capability: crate::cap::Capability,
        additional: &[crate::cap::table::ExactCapabilityMutationRequestV1],
    ) -> Option<Self> {
        let resource = crate::cap::resid::ResId::new(capability.res_id);
        if resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || resource.payload() == 0
            || !crate::cap::Rights::from_bits_truncate(capability.rights)
                .contains(crate::cap::Rights::M)
        {
            return None;
        }
        let target_pid = resource.payload();
        let target_namespace = crate::namespace::binding_or_unbound(target_pid).pid;
        let request = crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
            target_pid,
            capability,
            crate::cap::Rights::M.bits(),
            target_namespace,
            abi::capability::CapabilityDomain::PID,
        );
        let request_count = additional.len().checked_add(1)?;
        let mut requests = alloc::vec::Vec::new();
        requests.try_reserve_exact(request_count).ok()?;
        requests.push(request);
        requests.extend_from_slice(additional);
        // Exact RES pins are acquired in canonical ResId order, followed by one
        // CapTable guard over the target root slot and every caller data slot.
        let capability_authority =
            crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&requests)?;
        let resource_authority = capability_authority.authority_for(capability)?;
        // Address identity is lock-free and is pinned only after RES/CapTable;
        // no PROC_TABLE mutex is taken while CapTable is held.
        let root_pin =
            crate::arch::x86_64::paging::pin_live_page_table_root_identity_v1(target_pid)?;
        let binding = RootMutationAuthorityBindingV1::from_exact_observation(
            capability,
            resource_authority,
            root_pin.pid(),
            root_pin.root(),
            root_pin.root_incarnation(),
            root_pin.address_revision(),
            true,
        )?;
        if crate::namespace::binding_or_unbound(target_pid).pid != target_namespace
            || !capability_authority.revalidate_all()
            || !binding.matches_current_state(
                resource_authority,
                root_pin.pid(),
                root_pin.root(),
                root_pin.root_incarnation(),
                root_pin.address_revision(),
                crate::cap::verify_with_authority(&capability, resource_authority),
                root_pin.revalidate(),
            )
        {
            return None;
        }
        Some(Self {
            binding,
            target_namespace,
            root_pin,
            capability_authority,
        })
    }

    const fn target_pid(&self) -> u32 {
        self.binding.target_pid
    }

    const fn expected_root(&self) -> u64 {
        self.binding.expected_root
    }

    fn revalidate(&self, guarded_root: u64) -> bool {
        guarded_root == self.binding.expected_root
            && crate::namespace::binding_or_unbound(self.binding.target_pid).pid
                == self.target_namespace
            && self.capability_authority.revalidate_all()
            && self.binding.matches_current_state(
                self.binding.resource_authority,
                self.root_pin.pid(),
                self.root_pin.root(),
                self.root_pin.root_incarnation(),
                self.root_pin.address_revision(),
                crate::cap::verify_with_authority(
                    &self.binding.capability,
                    self.binding.resource_authority,
                ),
                self.root_pin.revalidate(),
            )
    }

    fn capability_authority(&self) -> &crate::cap::table::ExactCapabilityMutationAuthorityV1 {
        &self.capability_authority
    }
}

pub(super) fn sys_exo_alloc_and_map(
    root_cap_ptr: usize,
    vaddr: usize,
    perm: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::exo::{Perm, is_sealed_for_root};
    use x86_64::{
        PhysAddr, VirtAddr,
        registers::control::Cr3,
        structures::paging::{FrameAllocator, Page, PageTableFlags, Size4KiB},
    };
    map_trace!(
        "[CALL] sys_exo_alloc_and_map root={:#x} vaddr=0x{:x} perm=0x{:x}",
        root_cap_ptr,
        vaddr,
        perm
    );
    let boot_info = match crate::BOOT_INFO.get() {
        Some(b) => b,
        None => return usize::MAX,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let perm = Perm::from_bits_truncate(perm as u32);
    unsafe {
        let (parent_cr3_frame, _) = Cr3::read();
        let Ok(kernel_cr3) = crate::arch::x86_64::execution::borrow_kernel_cr3_temporarily_v1()
        else {
            return usize::MAX;
        };
        let Some(caller_pid) = kernel_cr3.caller_pid() else {
            return usize::MAX;
        };
        let parent_root = parent_cr3_frame.start_address().as_u64();
        if kernel_cr3.caller_root() != parent_root {
            return usize::MAX;
        }
        // Resolve target child CR3 phys from root cap via parent table
        let mut target_pid: Option<u32> = None;
        let mut root_authority: Option<RootMutationAuthorityV1> = None;
        let mut alloc_dbg = false;
        let child_cr3_phys = if root_cap_ptr != 0 {
            let Some(root_cap) = read_root_mutation_capability_v1(
                parent_cr3_frame.start_address(),
                phys_off,
                root_cap_ptr,
            ) else {
                return usize::MAX;
            };
            let authority = match RootMutationAuthorityV1::capture(root_cap) {
                Some(authority) => authority,
                None => return usize::MAX,
            };
            let pid = authority.target_pid();
            target_pid = Some(pid);
            let child = authority.expected_root();
            map_trace!(
                "[DEBUG] alloc_and_map: pid={} vaddr=0x{:x} perm=0x{:x} target_cr3=0x{:x}",
                pid,
                vaddr,
                perm,
                child
            );
            static ALLOC_AND_MAP_DBG_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
            alloc_dbg = if pid == 3 || caller_pid == 2 {
                let n = ALLOC_AND_MAP_DBG_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                n <= 8 || n.is_power_of_two()
            } else {
                false
            };
            if alloc_dbg {
                crate::serial_println!(
                    "[ALLOC][DBG] start caller={} target_pid={} vaddr=0x{:x} perm=0x{:x}",
                    caller_pid,
                    pid,
                    vaddr,
                    perm.bits()
                );
            }
            root_authority = Some(authority);
            child
        } else {
            // Rootless: current CR3
            let child = parent_cr3_frame.start_address().as_u64();
            map_trace!(
                "[DEBUG] alloc_and_map(rootless): vaddr=0x{:x} perm=0x{:x} current_cr3=0x{:x}",
                vaddr,
                perm,
                child
            );
            child
        };

        // Rootless window enforcement
        if root_cap_ptr == 0 {
            let va64 = vaddr as u64;
            let sealed = is_sealed_for_root(parent_root, va64, 4096);
            let window_ok = is_in_rootless_window(va64);
            if sealed || !window_ok {
                return usize::MAX;
            }
        }

        // Allocate + map (write child PTs directly to avoid relying on an active-mapper)
        let mut guard = crate::FRAME_ALLOCATOR.lock();
        let fa = match guard.as_mut() {
            Some(a) => a,
            None => return usize::MAX,
        };
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(vaddr as u64));
        let frame = match fa.allocate_frame() {
            Some(f) => f,
            None => {
                if let Some(pid) = target_pid {
                    if alloc_dbg {
                        crate::serial_println!(
                            "[ALLOC][DBG] alloc_and_map no_frame caller={} target_pid={} vaddr=0x{:x}",
                            caller_pid,
                            pid,
                            vaddr
                        );
                    }
                }
                return usize::MAX;
            }
        };
        let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        if perm.contains(Perm::W) {
            flags |= PageTableFlags::WRITABLE;
        }
        if !perm.contains(Perm::X) {
            flags |= PageTableFlags::NO_EXECUTE;
        }
        map_trace!(
            "[MEAS] alloc_and_map enter v=0x{:x} frame=0x{:x} flags=0x{:x}",
            vaddr,
            frame.start_address().as_u64(),
            flags.bits()
        );
        // IMPORTANT: drop the frame allocator lock before touching page tables of the child,
        // since the PT mapping path may need to allocate intermediate tables and will lock again.
        let frame_phys_u64 = frame.start_address().as_u64();
        drop(guard);
        let mutation_pid = target_pid.unwrap_or(caller_pid);
        let pfn = frame_phys_u64 >> 12;
        if pfn >= abi::iommu::DMA_PFN_EXCLUSIVE_END_V1 {
            let mut allocator = crate::FRAME_ALLOCATOR.lock();
            if let Some(frame_allocator) = allocator.as_mut() {
                frame_allocator.free_frame(frame);
            }
            return usize::MAX;
        }
        let page_res = crate::cap::resid::ResId::make(0, pfn as u32);
        let page_owner =
            match crate::RES_TABLE.claim_with_publication_custody(page_res, mutation_pid) {
                Ok(custody)
                    if custody
                        .newly_acquired_authority_exact(page_res, mutation_pid)
                        .is_some() =>
                {
                    custody
                }
                Ok(custody) => {
                    // The allocator returned a frame whose exact RES incarnation
                    // is already live. Preserve the older owner and never recycle
                    // a potentially aliased frame.
                    custody.rollback_capability_publication();
                    return usize::MAX;
                }
                Err(crate::cap::res_table::ClaimError::Conflict(_)) => return usize::MAX,
                Err(
                    refused @ (crate::cap::res_table::ClaimError::TableFull
                    | crate::cap::res_table::ClaimError::Fenced),
                ) => {
                    // The frame that came back last is handed out next, so one
                    // whose row is spent would refuse every later request. It
                    // stays out, and the caller asks again for another.
                    if crate::RES_TABLE.row_is_spent(page_res) {
                        return (-(abi::errno::EAGAIN as isize)) as usize;
                    }
                    let mut allocator = crate::FRAME_ALLOCATOR.lock();
                    if let Some(frame_allocator) = allocator.as_mut() {
                        frame_allocator.free_frame(frame);
                    }
                    // Fenced changed nothing: the caller may ask again.
                    return if refused == crate::cap::res_table::ClaimError::Fenced {
                        (-(abi::errno::EAGAIN as isize)) as usize
                    } else {
                        usize::MAX
                    };
                }
            };
        if root_authority
            .as_ref()
            .is_some_and(|authority| !authority.revalidate(child_cr3_phys))
        {
            page_owner.rollback_capability_publication();
            let mut allocator = crate::FRAME_ALLOCATOR.lock();
            if let Some(frame_allocator) = allocator.as_mut() {
                frame_allocator.free_frame(frame);
            }
            return usize::MAX;
        }
        // Map the leaf into the child's page tables rooted at child_cr3_phys
        let ok = crate::arch::x86_64::paging::map_leaf_to_frame_for_pid_v1(
            mutation_pid,
            x86_64::PhysAddr::new(child_cr3_phys),
            page.start_address(),
            x86_64::PhysAddr::new(frame_phys_u64),
            phys_off,
            flags,
        );
        // Post-verify and log leaf flags
        let present_pa = crate::arch::x86_64::paging::translate_addr_at(
            PhysAddr::new(child_cr3_phys),
            VirtAddr::new_truncate(vaddr as u64),
            phys_off,
        );
        let present = present_pa.is_some();
        if !ok || !present {
            page_owner.rollback_capability_publication();
            let mut allocator = crate::FRAME_ALLOCATOR.lock();
            if let Some(frame_allocator) = allocator.as_mut() {
                frame_allocator.free_frame(frame);
            }
        } else {
            page_owner.complete_capability_publication();
        }
        // Exact root RES and address-space pins cover the complete mapping
        // mutation and are released only after its publication outcome closes.
        drop(root_authority);
        if root_cap_ptr == 0 && ok && present {
            let mut prot_bits: u32 = 0;
            if perm.contains(Perm::R) {
                prot_bits |= 0x1;
            }
            if perm.contains(Perm::W) {
                prot_bits |= 0x2;
            }
            if perm.contains(Perm::X) {
                prot_bits |= 0x4;
            }
            let flags_bits: u32 = 0x02 | 0x10 | 0x20; // MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS
            crate::memory::proc_mem::register_rootless_mapping(
                caller_pid,
                vaddr as u64,
                4096,
                prot_bits,
                flags_bits,
            );
        }

        // Restore CR3
        let res = if ok && present { 0 } else { usize::MAX };
        if let Some(pid) = target_pid {
            if alloc_dbg {
                crate::serial_println!(
                    "[ALLOC][DBG] end caller={} target_pid={} vaddr=0x{:x} frame=0x{:x} ok={} present={} res=0x{:x}",
                    caller_pid,
                    pid,
                    vaddr,
                    frame.start_address().as_u64(),
                    ok as u8,
                    present as u8,
                    res
                );
            }
        }
        res
    }
}

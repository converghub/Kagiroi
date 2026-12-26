use crate::arch::aarch64::usermode::context::{
    SwitchToNextDispatchOutcomeV1, switch_after_current_retirement,
};

fn sys_exo_memcpy(root_cap_ptr: u64, destination: u64, source: u64, len: u64) -> isize {
    use crate::memory::image_copy::{ImageCopyErrorV1, ImageCopyInputV1};
    use abi::errno::{EBUSY, EFAULT, EINVAL, ENOMEM, EPERM};

    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let request = match RootMutationRequestV1::read_with(root_cap_ptr, read_user_cap) {
        Ok(request) => request,
        Err(code) => return code,
    };
    let Ok(len) = usize::try_from(len) else {
        return -EINVAL;
    };
    // Read before any custody is taken (`copy_unlocked_from_user`).
    let input = match ImageCopyInputV1::capture(destination, source, len, copy_unlocked_from_user) {
        Ok(input) => input,
        Err(ImageCopyErrorV1::AllocationFailed) => return -ENOMEM,
        Err(ImageCopyErrorV1::SourceUnavailable) => return -EFAULT,
        Err(_) => return -EINVAL,
    };
    let address =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
            request.target_pid_hint(),
            &[(input.destination(), input.len() as u64)],
        ) {
            Ok(address) => address,
            Err(_) => return -EBUSY,
        };
    let destination =
        match crate::memory::proc_mem::PreparedImageCopyDestinationV1::prepare(&input, &address) {
            Ok(destination) => destination,
            Err(code) => return -code,
        };
    let authority = match RootMutationAuthorityV1::capture_with_additional(request, &[]) {
        Ok(authority) => authority,
        Err(code) => return code,
    };
    if authority.target_pid() != address.pid() || !authority.revalidate(address.root()) {
        return -EPERM;
    }
    let image = match crate::proc::initial_image::InitialImageMutationCustodyV1::capture(
        address.pid(),
        address.root(),
        creator_pid,
    ) {
        Ok(image) => image,
        Err(crate::proc::initial_image::InitialImageCaptureError::RegistryContended) => {
            return -abi::errno::EAGAIN;
        }
        Err(crate::proc::initial_image::InitialImageCaptureError::InvalidOwner) => return -EBUSY,
    };
    match destination.copy_exact(&image, |root| authority.revalidate(root)) {
        Ok(count) => count as isize,
        Err(code) => -code,
    }
}

fn sys_exo_wait(tf: &mut TrapFrame, pid: u64, nohang: u64, flags: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};

    if !abi::syscall::exo_wait_flags_valid_v1(pid, nohang, flags) {
        return -EINVAL;
    }
    tf.set_x(0, 0);
    crate::sched::perf::record_wait_call();
    let Some(current_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };

    // pid==0 は「軽量協調境界」として維持する（waitpid対象待ちではない）。
    if pid == 0 {
        // Preserve cooperative requeue policy without enqueueing `current_pid`
        // on Empty: selected-source custody stays live across wake and switch.
        let owner = match crate::sched::arch::pull_next_dispatch_matching(|candidate| {
            candidate != current_pid
        }) {
            Ok(Some(owner)) => owner,
            Ok(None) => return 0,
            Err(_) => return -abi::errno::EBUSY,
        };
        crate::sched::wake_pid(current_pid);
        return match crate::arch::aarch64::usermode::context::switch_selected_dispatch_from_run_queue(owner, tf) {
            Ok(SwitchToNextDispatchOutcomeV1::Switched { .. }) => 0,
            Ok(SwitchToNextDispatchOutcomeV1::Empty) => -abi::errno::EBUSY,
            Err(error) => {
                tf.set_x(0, error as u64);
                error
            }
        };
    }

    let Some(target_pid) = resolve_target_pid(pid) else {
        return -EINVAL;
    };
    if target_pid == current_pid {
        return -EINVAL;
    }

    crate::proc::exit_completion::native_exit_wait(current_pid, target_pid, flags)
}

fn sys_exo_kill(tf: &mut TrapFrame, pid: u64) -> isize {
    use abi::errno::{EINVAL, ENOENT, EPERM};

    let Some(target_pid) = resolve_target_pid(pid) else {
        return -EINVAL;
    };
    let Some(caller_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if crate::proc::is_reserved_pid(target_pid) {
        return -EPERM;
    }
    if crate::proc::PROC_TABLE.lock().get_opt(target_pid).is_none() {
        return -ENOENT;
    }
    let caller_ns = crate::namespace::binding_or_unbound(caller_pid).pid;
    let target_ns = crate::namespace::binding_or_unbound(target_pid).pid;
    if caller_ns != target_ns {
        return -EPERM;
    }

    const KILL_STATUS: i32 = 128 + 9;
    let exit_transaction =
        crate::arch::aarch64::syscall::begin_proc_control_exit_transaction(target_pid, KILL_STATUS);
    let after_release = || {
        if let Some(transaction) = exit_transaction {
            crate::arch::aarch64::syscall::commit_proc_control_exit_transaction(transaction);
        }
        invalidate_context(target_pid);
    };
    #[cfg(kagiroi_linux_personality_active)]
    let released = crate::proc::thread_exit::release_and_record_exit_status(
        target_pid,
        KILL_STATUS,
        after_release,
    )
    .map(|()| crate::storage::workspace_runtime::retire_subject(target_pid));
    #[cfg(not(kagiroi_linux_personality_active))]
    let released = crate::proc::exit_completion::release_and_record_exit_status(
        target_pid,
        KILL_STATUS,
        after_release,
    );
    if released.is_err() {
        if let Some(transaction) = exit_transaction {
            let _ =
                crate::arch::aarch64::syscall::rollback_proc_control_exit_transaction(transaction);
        }
        return -abi::errno::EBUSY;
    }
    crate::sched::clear_pid_stats(target_pid);

    if target_pid == caller_pid {
        switch_after_current_retirement(tf);
    }
    0
}

fn sys_exo_waitset_wait(
    tf: &mut TrapFrame,
    mask: u64,
    timeout_ns: u64,
    out_events: u64,
    out_len: u64,
) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::waitset::{WAITSET_CANCEL, WAITSET_TIMER0};
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mask = mask & !WAITSET_CANCEL;
    if mask == 0 {
        return 0;
    }
    if out_events != 0 && out_len < core::mem::size_of::<u64>() as u64 {
        return -EINVAL;
    }

    crate::sched::perf::record_wait_call();
    let ready = waitset_pop_ready(pid, mask);
    if ready != 0 {
        crate::sched::perf::record_wait_wakeup(ready);
        if out_events != 0 {
            let bytes = ready.to_le_bytes();
            // The bits are taken and no lock is held: wait for a writer of
            // the caller's address space instead of a refusal for a moment,
            // which lost them and came back EINVAL, the end of a server's
            // loop (12-10). Only a range that faults is EINVAL.
            if copy_unlocked_to_user(out_events, &bytes).is_err() {
                return -EINVAL;
            }
        }
        return ready.count_ones() as isize;
    }

    let mut deadline_tick: Option<u64> = None;
    let hz = crate::sched::arch::tick_hz();
    if timeout_ns != 0 && hz != 0 {
        let ticks = ((timeout_ns as u128) * (hz as u128)).div_ceil(1_000_000_000u128);
        let ticks = core::cmp::max(1, ticks as u64);
        deadline_tick = Some(crate::sched::arch::tick_count().saturating_add(ticks));
    } else if (mask & WAITSET_TIMER0) != 0 {
        deadline_tick = Some(crate::sched::arch::tick_count().saturating_add(1));
    }
    let now_tick = crate::sched::arch::tick_count();
    if let Some(res_deadline) = crate::sched::reservation::next_period_deadline(pid, now_tick) {
        deadline_tick = Some(match deadline_tick {
            Some(d) => core::cmp::min(d, res_deadline),
            None => res_deadline,
        });
    }

    let start_tick = now_tick;
    let registration = match crate::sched::waitset::register_waitset_dispatch(
        pid,
        mask,
        deadline_tick,
        out_events,
        out_len as u32,
    ) {
        Ok(registration) => registration,
        Err(error) => {
            let mut record = abi::execution_rejection::Record::new(
                abi::execution_rejection::Site::WaitsetRegistration,
                u64::from(error.dispatch_wait_error_code()),
                crate::sched::arch::current_core_id(),
            )
            .identity(pid, 0, 0, 0)
            .value(12, mask)
            .value(14, (-abi::errno::EBUSY as i64) as u64);
            match error {
                crate::sched::waitset::WaitsetAccessErrorV1::WrongOwner {
                    observed_pid, ..
                }
                | crate::sched::waitset::WaitsetAccessErrorV1::ConfigWriterBusy { observed_pid } => {
                    record = record.value(13, u64::from(observed_pid));
                }
                crate::sched::waitset::WaitsetAccessErrorV1::PhaseUnavailable { phase } => {
                    record = record.value(13, u64::from(phase));
                }
                _ => {}
            }
            crate::proc::image_replacement_observer::timing::execution_rejection(record);
            return -abi::errno::EBUSY;
        }
    };

    let mut captured_dispatch_failure = None;
    let mut owner = crate::sched::waitset::RegisteredWaitOwnerV1::new(registration);
    use crate::arch::aarch64::usermode::context::{self, BlockedWaitDispatchOutcomeV1};
    use crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1;
    let dispatch_from_wait =
        |frame: &mut TrapFrame, owner: &crate::sched::waitset::RegisteredWaitOwnerV1| {
            if (mask & WAITSET_TIMER0) != 0 && deadline_tick.is_some() {
                context::switch_to_next_dispatch_from_timed_wait(frame, owner.registration()).map(
                    |outcome| match outcome {
                        SwitchToNextDispatchOutcomeV1::Empty => BlockedWaitDispatchOutcomeV1::Empty,
                        SwitchToNextDispatchOutcomeV1::Switched { .. } => {
                            BlockedWaitDispatchOutcomeV1::Switched
                        }
                    },
                )
            } else {
                // The caller is already registered and blocked. It is not a
                // preempted runnable thread and owns no preemption event.
                context::switch_to_next_dispatch_from_blocked_wait(frame, owner.registration())
                    .map_err(|error| {
                        if error.is_contended() {
                            TimedWaitDispatchFailureV1::Contended
                        } else {
                            TimedWaitDispatchFailureV1::Failed(error.errno())
                        }
                    })
            }
        };

    match dispatch_from_wait(tf, &owner) {
        Ok(BlockedWaitDispatchOutcomeV1::Switched) => {
            owner.transfer_after_actual_handoff();
            return 0;
        }
        Ok(BlockedWaitDispatchOutcomeV1::Empty | BlockedWaitDispatchOutcomeV1::AlreadyReady) => {}
        Err(TimedWaitDispatchFailureV1::Contended) => {}
        Err(TimedWaitDispatchFailureV1::Failed(error)) => {
            captured_dispatch_failure = Some(error);
            owner.capture_dispatch_error(error);
        }
    }

    let core_id = crate::sched::arch::current_core_id();
    let mut slept = false;
    crate::sched::arch::extend_wait_wake_spin(core_id);
    let completion = loop {
        use crate::sched::waitset::RegisteredWaitPollV1;
        // Sampled before the poll: a later publication ends the wait below.
        let wake_sequence = crate::sched::arch::wait_wake_sequence(core_id);
        match owner.poll(pid, core_id, crate::sched::arch::tick_count()) {
            RegisteredWaitPollV1::Finished(permit) => break permit.into_completion(),
            RegisteredWaitPollV1::Busy(error) => {
                debug_assert!(matches!(
                    error,
                    crate::sched::waitset::WaitsetAccessErrorV1::ConfigWriterBusy { .. }
                ));
                // All try-writer guards were released. This is the same wait
                // state, not a libOS syscall retry or a new WFI escape.
                core::hint::spin_loop();
                continue;
            }
            RegisteredWaitPollV1::Reevaluate => continue,
            RegisteredWaitPollV1::Invalidated(failure) => owner.fail_closed(failure),
            RegisteredWaitPollV1::Waiting => {}
        }
        match dispatch_from_wait(tf, &owner) {
            Ok(BlockedWaitDispatchOutcomeV1::Switched) => {
                owner.transfer_after_actual_handoff();
                return 0;
            }
            // Only the exact wait owner may consume readiness and commit
            // its result. Never sleep after that readiness was observed.
            Ok(BlockedWaitDispatchOutcomeV1::AlreadyReady) => continue,
            Ok(BlockedWaitDispatchOutcomeV1::Empty) => {}
            Err(TimedWaitDispatchFailureV1::Contended) => continue,
            Err(TimedWaitDispatchFailureV1::Failed(error)) => {
                captured_dispatch_failure = Some(error);
                owner.capture_dispatch_error(error);
                continue;
            }
        }
        slept = true;
        crate::arch::aarch64::usermode::context::wait_for_wake_after(wake_sequence);
    };
    let end_tick = crate::sched::arch::tick_count();
    let mut delta = end_tick.saturating_sub(start_tick);
    if slept && delta == 0 {
        delta = 1;
    }
    crate::sched::perf::record_wait_sleep_ticks(delta);
    crate::sched::perf::record_wait_wakeup(completion.events);
    if completion.result < 0 {
        if completion.result == -abi::errno::EBUSY {
            crate::proc::image_replacement_observer::timing::execution_rejection(
                abi::execution_rejection::Record::new(
                    abi::execution_rejection::Site::WaitsetCompletion,
                    if captured_dispatch_failure == Some(completion.result) {
                        1
                    } else {
                        2
                    },
                    crate::sched::arch::current_core_id(),
                )
                .identity(pid, 0, 0, 0)
                .value(12, mask)
                .value(14, completion.result as i64 as u64),
            );
        }
        return completion.result;
    }
    if out_events != 0 {
        let bytes = completion.events.to_le_bytes();
        // As the ready path above: the completion is consumed and no lock
        // is held, so the copy waits for a writer instead of losing the bits.
        // It waits only in the caller's own installed translation: the scoped
        // switch pins the caller's tables, and no wait may span that pin, so
        // with another root installed the copy is the switched, refusing one.
        if copy_unlocked_to_user(out_events, &bytes).is_err()
            && !with_ttbr0_for_pid(pid, || copy_bytes_to_user(out_events, &bytes))
                .is_ok_and(|copied| copied.is_ok())
        {
            return -abi::errno::EINVAL;
        }
    }
    completion.result
}

fn sys_exo_waitset_ctl(_op: u64, _handle: u64) -> isize {
    0
}

#[inline(never)]
fn waitset_pop_ready(pid: u32, mask: u64) -> u64 {
    crate::sched::waitset::pop_ready(pid, mask)
}

fn page_cap_allows(rights: u32, perm: u32, is_mmio: bool) -> bool {
    let mut need = 0u32;
    if (perm & PERM_R) != 0 {
        need |= RIGHT_R;
    }
    if (perm & PERM_W) != 0 {
        need |= RIGHT_W;
    }
    if (perm & PERM_X) != 0 {
        need |= RIGHT_X;
    }
    if is_mmio {
        need |= RIGHT_M;
    }
    (rights & need) == need
}

fn sys_exo_page_map(root_cap_ptr: u64, cap_ptr: u64, vaddr: u64, perm: u64) -> isize {
    use abi::errno::{EACCES, EPERM};

    let mut perm = match root_mutation_request::page_permissions_from_syscall_v1(perm) {
        Ok(perm) => perm,
        Err(code) => return code,
    };
    if cap_ptr == 0 {
        return -EPERM;
    }
    if vaddr == 0 || (vaddr & 0xFFF) != 0 {
        return -EPERM;
    }
    if (vaddr & 0xFFFF_8000_0000_0000u64) != 0 {
        return -EPERM;
    }
    if !is_userhi12_uva(vaddr) {
        return -EPERM;
    }

    let cap_raw = match read_user_cap(cap_ptr) {
        Ok(cap) => cap,
        Err(code) => return code,
    };
    let cap = crate::cap::Capability {
        res_id: cap_raw.res_id,
        rights: cap_raw.rights,
        mac: cap_raw.mac,
    };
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
    // Address-space lifecycle/root custody precedes RES/CapTable custody so
    // release and mutation follow one global acquisition order.
    let address_authority =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
            target_pid_hint,
            &[(vaddr, 4096)],
        ) {
            Ok(authority) => authority,
            Err(_) => return -EPERM,
        };
    let data_request =
        crate::cap::table::ExactCapabilityMutationRequestV1::resident(current_pid, cap, 0);
    let root_authority = if let Some(request) = root_request {
        match RootMutationAuthorityV1::capture_with_additional(
            request,
            core::slice::from_ref(&data_request),
        ) {
            Ok(authority) => Some(authority),
            Err(code) => return code,
        }
    } else {
        None
    };
    let data_authority = if root_authority.is_none() {
        match crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(core::slice::from_ref(
            &data_request,
        )) {
            Some(authority) => Some(authority),
            None => return -EPERM,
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
        return -EPERM;
    };
    if !crate::cap::verify_with_authority(&cap, data_resource_authority) {
        return -EPERM;
    }
    let target_pid = match root_authority.as_ref() {
        Some(authority) => authority.target_pid(),
        None => current_pid,
    };
    if target_pid != address_authority.pid()
        || root_authority
            .as_ref()
            .is_some_and(|authority| !authority.revalidate(address_authority.root()))
        || !address_authority.revalidate()
    {
        return -EPERM;
    }

    let res = crate::cap::resid::ResId::new(cap.res_id);
    let ty = res.ty();
    if abi::capability::typed_resource_generic_operation_denied_v2(ty) {
        return -EACCES;
    }
    let is_mmio = ty == 0x3;
    if !(ty == 0x0 || ty == 0x3) {
        return -EACCES;
    }
    let is_shared_rw_d = !is_mmio
        && (cap.rights & (RIGHT_R | RIGHT_W | RIGHT_D)) == (RIGHT_R | RIGHT_W | RIGHT_D)
        && !crate::iommu::dma::is_registered_dma_pfn(res.payload());
    let Some(owner) = capability_authority.resource_owner_for(cap) else {
        return -EACCES;
    };
    if !is_shared_rw_d
        && owner != target_pid
        && owner != crate::storage::DISPLAYOS_PID
        && owner != crate::storage::ORCHESTRATOROS_PID
    {
        return -EACCES;
    }

    if !page_cap_allows(cap.rights, perm, is_mmio) {
        return -EACCES;
    }
    if crate::iommu::dma::is_registered_dma_pfn(res.payload()) {
        // DMA pages on aarch64 default to WB; UC is opt-in at the caller.
        perm &= !PERM_X;
    }

    if root_authority
        .as_ref()
        .is_some_and(|authority| !authority.revalidate(authority.expected_root()))
        || !capability_authority.revalidate_capability(cap)
    {
        return -EPERM;
    }
    match crate::memory::proc_mem::map_external_page_authorized(
        target_pid,
        vaddr,
        (res.payload() as u64) << 12,
        res,
        perm,
        is_mmio,
        &address_authority,
        capability_authority,
    ) {
        Ok(()) => 0,
        Err(_) => -EACCES,
    }
}

fn sys_exo_pt_commit(tx_ptr: u64, tx_len: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use abi::maptx::{
        MAPTX_FAILED_INDEX_NONE, MAPTX_OP_MAP, MAPTX_RESULT_VERSION_V1, MAPTX_VERSION_V1,
        MapTxHeaderV1, MapTxOpV1, MapTxRejectReasonV1, MapTxResultV1,
    };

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

    if tx_ptr == 0 || (tx_len as usize) < header_size {
        return -EINVAL;
    }
    if out_ptr != 0 && (out_len as usize) < out_size {
        return -EINVAL;
    }

    let mut header_bytes = [0u8; core::mem::size_of::<MapTxHeaderV1>()];
    // The transaction is read before any custody (`copy_unlocked_from_user`).
    if copy_unlocked_from_user(tx_ptr, &mut header_bytes).is_err() {
        return -EINVAL;
    }
    let header: MapTxHeaderV1 =
        unsafe { core::ptr::read_unaligned(header_bytes.as_ptr() as *const MapTxHeaderV1) };
    if header.version != MAPTX_VERSION_V1 {
        return -EINVAL;
    }

    let op_count = header.op_count as usize;
    if op_count == 0 || op_count > crate::memory::maptx::MAX_OPS_V1 {
        return -EINVAL;
    }
    let Some(expected_len) = header_size
        .checked_add(op_count.saturating_mul(op_size))
        .filter(|v| *v <= tx_len as usize)
    else {
        return -EINVAL;
    };

    let mut raw = alloc::vec![0u8; expected_len];
    if copy_unlocked_from_user(tx_ptr, &mut raw).is_err() {
        return -EINVAL;
    }

    let mut ops: Vec<MapTxOpV1> = Vec::with_capacity(op_count);
    for i in 0..op_count {
        let off = header_size + i * op_size;
        let op: MapTxOpV1 =
            unsafe { core::ptr::read_unaligned(raw.as_ptr().add(off) as *const MapTxOpV1) };
        ops.push(op);
    }

    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut result = MapTxResultV1 {
        version: MAPTX_RESULT_VERSION_V1,
        flags: 0,
        failed_index: MAPTX_FAILED_INDEX_NONE,
        reason: MapTxRejectReasonV1::Ok as u32,
    };

    let mut mutation_ranges = Vec::new();
    if mutation_ranges.try_reserve_exact(op_count).is_err() {
        return -EBUSY;
    }
    mutation_ranges.extend(ops.iter().map(|op| (op.vaddr, 4096)));
    // MappingLease/address custody must precede the exact CapTable guard; the
    // production release path acquires the same two subsystems in this order.
    let address_authority =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
            pid,
            &mutation_ranges,
        ) {
            Ok(authority) => authority,
            Err(_) => return -EBUSY,
        };

    let mut capability_requests = Vec::new();
    if capability_requests.try_reserve_exact(op_count).is_err() {
        return -EBUSY;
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
        match crate::cap::table::ExactCapabilityMutationAuthorityV1::capture_for_page_transaction(
            &capability_requests,
        ) {
            Ok(authority) => Some(authority),
            Err(EBUSY) => {
                // The batch is unapplied and output is untouched. Do not
                // advertise contention for an unauthorized mapping request.
                for op in ops.iter().filter(|op| op.kind == MAPTX_OP_MAP) {
                    let ty = crate::cap::resid::ResId::new(op.cap_res_id).ty();
                    if !matches!(ty, 0 | 3) || !page_cap_allows(op.cap_rights, op.perm, ty == 3) {
                        return -EPERM;
                    }
                }
                return -EBUSY;
            }
            Err(_) => return -EPERM,
        }
    };

    // Both rejection values are owned. apply_ops_exact has finished its
    // transaction rollback before returning; never reacquire MappingLease for
    // error copyout while either exact authority is still live.
    let outcome = crate::memory::maptx::verify_ops_exact(pid, &ops, capability_authority.as_ref())
        .and_then(|()| {
            crate::memory::maptx::apply_ops_exact(
                pid,
                0,
                &ops,
                0,
                &address_authority,
                capability_authority.as_ref(),
            )
        });
    drop(capability_authority);
    drop(address_authority);
    let rejection_errno = outcome.err().map(|rej| {
        result.failed_index = rej.index;
        result.reason = rej.reason as u32;
        errno_for_reason(rej.reason)
    });
    if out_ptr != 0 {
        let bytes = unsafe {
            core::slice::from_raw_parts((&result as *const MapTxResultV1).cast::<u8>(), out_size)
        };
        // Both authorities are dropped; the applied mappings cannot be
        // undone, so wait for a writer instead of reporting EINVAL for them.
        if copy_unlocked_to_user(out_ptr, bytes).is_err() && rejection_errno.is_none() {
            return -EINVAL;
        }
    }
    if let Some(errno) = rejection_errno {
        return -errno;
    }

    0
}

fn sys_exo_reclaim_poll(out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EAGAIN, EINVAL};
    use abi::reclaim::ExoReclaimRequestV1;

    if out_ptr == 0 || (out_len as usize) < core::mem::size_of::<ExoReclaimRequestV1>() {
        return -EINVAL;
    }

    match crate::memory::reclaim::poll_request() {
        Ok(req) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &req as *const ExoReclaimRequestV1 as *const u8,
                    core::mem::size_of::<ExoReclaimRequestV1>(),
                )
            };
            if copy_unlocked_to_user(out_ptr, bytes).is_err() {
                return -EINVAL;
            }
            0
        }
        Err(crate::memory::reclaim::PollError::NoRequest) => -EAGAIN,
    }
}

fn sys_exo_reclaim_release(session_id: u64, entries_ptr: u64, count: u64) -> isize {
    use abi::errno::{EAGAIN, EINVAL, EPERM};
    use abi::reclaim::ExoReclaimReleaseV1;

    let count = count as usize;
    if count > 0 && entries_ptr == 0 {
        return -EINVAL;
    }
    if count > 4096 {
        return -EINVAL;
    }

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
        let raw = unsafe {
            core::slice::from_raw_parts_mut(
                entries.as_mut_ptr() as *mut u8,
                count * core::mem::size_of::<ExoReclaimReleaseV1>(),
            )
        };
        if copy_unlocked_from_user(entries_ptr, raw).is_err() {
            return -EINVAL;
        }
    }

    let caller_pid = crate::proc::current_pid().unwrap_or(0);
    match crate::memory::reclaim::release_pages(session_id as u32, &entries, caller_pid) {
        Ok(released) => released as isize,
        Err(crate::memory::reclaim::ReleaseError::NoSession) => -EAGAIN,
        Err(crate::memory::reclaim::ReleaseError::InvalidSession) => -EINVAL,
        Err(crate::memory::reclaim::ReleaseError::InvalidResource) => -EINVAL,
        Err(crate::memory::reclaim::ReleaseError::NotOwner) => -EPERM,
        Err(crate::memory::reclaim::ReleaseError::Busy) => -abi::errno::EBUSY,
    }
}

fn sys_exo_reclaim_status(session_id: u64, status_flags: u64, released_pages: u64) -> isize {
    use abi::errno::{EAGAIN, EBUSY, EINVAL};
    match crate::memory::reclaim::update_status(
        session_id as u32,
        status_flags as u32,
        released_pages as u32,
    ) {
        Ok(()) => 0,
        Err(crate::memory::reclaim::StatusError::NoSession) => -EAGAIN,
        Err(crate::memory::reclaim::StatusError::InvalidSession) => -EINVAL,
        Err(crate::memory::reclaim::StatusError::Busy) => -EBUSY,
    }
}

fn sys_exo_cache_maint(cap_ptr: u64, offset: u64, len: u64, op: u64) -> isize {
    use abi::cache::CacheMaintOp;
    use abi::errno::{EINVAL, EPERM};

    if len == 0 {
        return 0;
    }
    let offset_u64 = offset;
    let offset = match usize::try_from(offset) {
        Ok(v) => v,
        Err(_) => return -EINVAL,
    };
    let len = match usize::try_from(len) {
        Ok(v) => v,
        Err(_) => return -EINVAL,
    };
    if len == 0 {
        return 0;
    }
    const PAGE_SIZE: usize = 4096;

    let cap_raw = match read_user_cap(cap_ptr) {
        Ok(cap) => cap,
        Err(code) => return code,
    };
    let cap = crate::cap::Capability {
        res_id: cap_raw.res_id,
        rights: cap_raw.rights,
        mac: cap_raw.mac,
    };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let res = crate::cap::resid::ResId::new(cap.res_id);
    if res.ty() == abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1 {
        let Some(current_pid) = crate::proc::current_pid() else {
            return -EPERM;
        };
        return crate::protected_endpoint::with_activated_region_cache_range_exact_v1(
            current_pid,
            cap,
            offset_u64,
            len as u64,
            op,
            |physical, len, operation| {
                let address = phys_to_virt(physical) as *const u8;
                unsafe {
                    match operation {
                        CacheMaintOp::Flush => {
                            crate::arch::aarch64::cpu::cache_clean_range(address, len)
                        }
                        CacheMaintOp::Invalidate => {
                            crate::arch::aarch64::cpu::cache_invalidate_range(address, len)
                        }
                        CacheMaintOp::FlushInvalidate => return -EINVAL,
                    }
                }
                0
            },
        )
        .unwrap_or(-EPERM);
    }
    // Preserve the existing PHYS_PAGE contract, including eight-byte
    // alignment. Protected endpoint payloads have arbitrary byte lengths.
    if (offset & 0x7) != 0 || (len & 0x7) != 0 {
        return -EINVAL;
    }
    if res.ty() != 0 {
        return -EINVAL;
    }
    let Some(current_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    let is_shared_rw_d = rights.contains(crate::cap::Rights::R)
        && rights.contains(crate::cap::Rights::W)
        && rights.contains(crate::cap::Rights::D)
        && !crate::iommu::dma::is_registered_dma_pfn(res.payload());
    if let Some(owner) = crate::RES_TABLE.owner_of(res) {
        if owner != current_pid
            && owner != crate::storage::DISPLAYOS_PID
            && owner != crate::storage::ORCHESTRATOROS_PID
            && !is_shared_rw_d
        {
            return -EPERM;
        }
    } else {
        return -EINVAL;
    }

    let op = match CacheMaintOp::from_raw(op as u32) {
        Some(v) => v,
        None => return -EINVAL,
    };
    let need = match op {
        CacheMaintOp::Invalidate => RIGHT_R,
        CacheMaintOp::Flush | CacheMaintOp::FlushInvalidate => RIGHT_W,
    };
    if (cap.rights & need) != need {
        return -EPERM;
    }

    let phys = (res.payload() as u64) << 12;
    let cache_ctr: u64;
    unsafe {
        core::arch::asm!("mrs {}, ctr_el0",out(reg)cache_ctr,options(nomem,nostack,preserves_flags));
    }
    let page_discard_safe = (4usize << ((cache_ctr >> 16) & 15)) <= PAGE_SIZE;
    let use_uva = is_userhi12_uva(offset_u64);
    if use_uva {
        let uva = offset_u64;
        if !validate_user_range(uva, len) {
            return -EINVAL;
        }
        let Some((_pte, pa)) = walk_user_pte(uva) else {
            return -EINVAL;
        };
        let pa_base = pa & 0x0000_FFFF_FFFF_F000;
        if pa_base != phys {
            return -EINVAL;
        }
        let page_off = (uva & 0xFFF) as usize;
        if page_off.saturating_add(len) > PAGE_SIZE {
            return -EINVAL;
        }
        let cache_status = with_ttbr0_for_pid(current_pid, || {
            let span =
                crate::memory::physical_access_core::Span::checked(phys, PAGE_SIZE as u64).unwrap();
            let _cpu_write_guard =
                match crate::memory::physical_access::CpuCacheEffectGuard::prepare(
                    span,
                    op == CacheMaintOp::Invalidate
                        && page_off == 0
                        && len == PAGE_SIZE
                        && page_discard_safe,
                ) {
                    Ok(g) => g,
                    Err(_) => return -abi::errno::EBUSY,
                };
            // UVA is only a selector for the already verified Frame. DC IVAC
            // performs a write permission check even for pure invalidation;
            // executing it through a sealed RO user leaf faults at EL1. Keep
            // the same physical-effect guard and use the existing Kernel alias.
            let ptr = phys_to_virt(phys + page_off as u64) as *const u8;
            unsafe {
                match op {
                    CacheMaintOp::Flush => cache_clean_range(ptr, len),
                    CacheMaintOp::Invalidate => cache_invalidate_range(ptr, len),
                    CacheMaintOp::FlushInvalidate => cache_clean_invalidate_range(ptr, len),
                }
            }
            0
        });
        if cache_status != Ok(0) {
            return cache_status.unwrap_or(-abi::errno::EBUSY);
        }
    } else {
        if offset >= PAGE_SIZE || offset.saturating_add(len) > PAGE_SIZE {
            return -EINVAL;
        }
        let ptr = phys_to_virt(phys.saturating_add(offset as u64));
        let span =
            crate::memory::physical_access_core::Span::checked(phys, PAGE_SIZE as u64).unwrap();
        let _cpu_write_guard = match crate::memory::physical_access::CpuCacheEffectGuard::prepare(
            span,
            op == CacheMaintOp::Invalidate && offset == 0 && len == PAGE_SIZE && page_discard_safe,
        ) {
            Ok(g) => g,
            Err(_) => return -abi::errno::EBUSY,
        };
        unsafe {
            match op {
                CacheMaintOp::Flush => cache_clean_range(ptr as *const u8, len),
                CacheMaintOp::Invalidate => cache_invalidate_range(ptr as *const u8, len),
                CacheMaintOp::FlushInvalidate => {
                    cache_clean_invalidate_range(ptr as *const u8, len)
                }
            }
        }
    }
    0
}

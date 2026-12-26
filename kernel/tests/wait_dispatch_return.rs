//! Wiring guard for the AArch64 syscall return frontier. This host test does
//! not execute TTBR/TrapFrame publication or establish guest progress.

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;

#[test]
fn interrupt_wait_saves_before_unmask_and_restores_after_remask() {
    for wait in ["\"wfe\"", "\"wfi\""] {
        in_order(
            "arch/aarch64/usermode/context.rs",
            "fn wait_preserving_exception_return<const ACCEPT_EVENT: bool>()",
            &[
                "mrs {elr}, elr_el1",
                "mrs {spsr}, spsr_el1",
                "if (daif & DAIF_I_BIT) == 0",
                "direct_dispatch_fail_stop()",
                "msr daifclr",
                wait,
                "msr daif, {daif}",
                "msr elr_el1, {elr}",
                "msr spsr_el1, {spsr}",
            ],
        );
    }
}

#[test]
fn wake_wait_checks_and_sleeps_masked_and_preserves_the_exception_return() {
    // The polling interval runs unmasked; the final check, the sleeping
    // flag and WFI run masked, so a publication between them stays pending
    // and ends WFI at once instead of being taken before it. WFI is entered
    // again only when it completed with neither a publication nor an
    // interrupt taken by this core.
    in_order(
        "arch/aarch64/usermode/context.rs",
        "pub(crate) fn wait_for_wake_after(observed: u64) {",
        &[
            "mrs {elr}, elr_el1",
            "mrs {spsr}, spsr_el1",
            "if (daif & DAIF_I_BIT) == 0",
            "direct_dispatch_fail_stop()",
            "crate::sched::arch::pause_cpu_time();",
            // Draining the UART returns straight to the probe, before the
            // regular wake path restores the exception return state.
            "if crate::arch::aarch64::uart::uart_drain_idle() {
                crate::sched::arch::resume_cpu_time();
                return;
            }",
            "wait_wake_begin(core_id)",
            "msr daifclr, #0b0010",
            "msr daifset, #0b0010",
            "let interrupts = crate::sched::arch::wait_wake_interrupts(core_id);",
            "for _ in 0..8 {",
            "wait_wake_begin_sleep(core_id, observed)",
            "\"wfi\"",
            "wait_wake_end_sleep(core_id)",
            "crate::sched::arch::wait_wake_interrupts(core_id) != interrupts",
            "wait_wake_end(core_id)",
            "msr daif, {daif}",
            "msr elr_el1, {elr}",
            "msr spsr_el1, {spsr}",
        ],
    );
    in_order(
        "arch/aarch64/irq.rs",
        "pub extern \"C\" fn irq_rust(",
        &[
            "crate::sched::arch::note_wait_wake_interrupt(origin_core);",
            "ICC_IAR1_EL1",
        ],
    );
    // A sleeping core is interrupted only by a publisher that saw its flag.
    in_order(
        "sched/arch/aarch64.rs",
        "pub(crate) fn publish_wait_wake(pid: u32) {",
        &[
            "WAIT_WAKE.publish(target, online, holders, current",
            "raise_execution_kick(published.kick)",
        ],
    );
    in_order(
        "sched/arch/aarch64/wait_wake_core.rs",
        "fn advance(",
        &[
            "self.sequence[core].fetch_add(1, Ordering::SeqCst)",
            "self.sleeping[core].load(Ordering::SeqCst)",
            "*kick |= 1u64 << core",
        ],
    );
}

#[test]
fn registered_return_samples_before_probing_and_releases_the_owner_before_sleep() {
    // A publication after this sample must end the wait, including one
    // that races the probe and the attempt to select another task.
    let context = include_str!("../src/arch/aarch64/usermode/context.rs");
    let wait = context
        .split_once("pub(crate) fn finish_registered_blocked_syscall(")
        .unwrap()
        .1
        .split_once("\n}\n")
        .unwrap()
        .0;
    let sample = wait.find("wait_wake_sequence(wait_core)").unwrap();
    let probe = wait.find("probe_current_blocked_return(pid)").unwrap();
    let select = wait.find("switch_from_registered_wait_with(").unwrap();
    let release = wait.find("drop(pending);").unwrap();
    let sleep = wait
        .find("RegisteredWaitDispatchStepV1::Empty) => wait_for_wake_after(wake_sequence)")
        .unwrap();
    assert!(wait.find("loop {").unwrap() < sample && sample < probe);
    assert!(probe < select && select < release && release < sleep);
    assert_eq!(wait.matches("wait_for_wake_after(").count(), 1);
    assert!(!wait.contains("wfi_with_irq_window_preserve_exception_return("));
}

/// Stage U-3: socket names are the libOS's; the Kernel decodes no socket call.
#[test]
fn the_kernel_decodes_no_removed_socket_call() {
    for nr in 198..=212 {
        assert!(matches!(
            abi::linux_operation::Request::decode(nr, [0; 4]),
            Ok(None)
        ));
    }
}

#[test]
fn a_generic_wait_keeps_its_wakeups_when_the_mask_cannot_be_written() {
    // On more than one core the waiter's address space can be busy when
    // another core completes its wait: the bits go back and the wait stays.
    in_order(
        "sched/waitset.rs",
        "fn prepare_unowned_resume(pid: u32)",
        &[
            "pop_ready_mask_at_index(idx, mask)",
            "if copy_bytes_to_user_for_pid(pid, out_ptr, &bytes).is_err() {",
            "READY_MASKS[idx].fetch_or(ready, Ordering::AcqRel);",
            "if try_set_saved_x0(pid, count).is_err() { READY_MASKS[idx].fetch_or(ready, Ordering::AcqRel); return Ok(false);",
            "clear_registered_wait_fields(idx);",
        ],
    );
    // An exec after a cross-core completion must see an idle slot.
    in_order(
        "sched/waitset.rs",
        "fn clear_registered_wait_fields(idx: usize)",
        &["BLOCKED_REASON[idx].store(BLOCK_REASON_NONE, Ordering::Release);"],
    );
}

/// A native service reads a peer by its Kernel number, a Linux reader as its
/// PID and user namespaces see it.
#[test]
fn so_peercred_is_projected_for_linux_readers_and_recorded_for_native_services() {
    in_order(
        "ipc/resident_channel.rs",
        "fn seen_by(",
        &[
            "if crate::proc::is_reserved_pid(reader) {",
            "return [stamp.tgid, stamp.sender.uid, stamp.sender.gid];",
            "TASKS.reader_ids(reader, &stamp.sender)",
        ],
    );
    for projected in [
        "return [0, OVERFLOW_ID, OVERFLOW_ID]",
        "namespace == Some(sender.pid_namespace)",
        "sender.pids.visible(reader.pid_ns.domain_id())",
        "reader.user_ns.ids(Credentials::user(sender.uid, sender.gid))",
    ] {
        in_order(
            "proc/task_resources.rs",
            "pub(crate) fn reader_ids(",
            &[projected],
        );
    }
}

#[test]
fn a_contended_page_preparation_repeats_the_copy_instead_of_failing_the_io() {
    // A page another core's use of the address space kept from being prepared
    // was reported as EFAULT: Chromium dropped its TLS connection. Only that
    // refusal repeats, bound to the address space as it is now.
    in_order(
        "arch/aarch64/usermode/copy.rs",
        "pub(crate) fn prefault_access_contended_identity(self)",
        &[
            "if !self.nonwaiting_prefault_access_contended {",
            "proc_execution_address_identity_for_pid(",
            "execution_address_identity_for_pid(self.pid)?",
            "ttbr_base(proc_identity.root) == root",
            "proc_identity.address_revision",
        ],
    );
    in_order(
        "memory/io_copy.rs",
        "fn copy_failure(",
        &[
            "failure.pre_copy_admission_identity()",
            "failure.prefault_access_contended_identity()",
            "IoCopyError::Errno(-abi::errno::EFAULT)",
        ],
    );
    let adapter = include_str!("../src/memory/io_copy.rs");
    assert!(
        adapter.contains(
            "Self::Unavailable(_) | Self::AddressScopeUnavailable => -abi::errno::EAGAIN,"
        )
    );
}

/// A child's terminal record is taken by its parent's libOS with
/// `SYS_EXO_CHILD_EXIT_V1`, and the wait is a poll arming (`OP_CHILD_V1`). The
/// Kernel resolves only the caller's own children, writes the record and
/// checks the caller's destination before it takes the record once, and
/// enrolls the calling thread before it looks again.
#[test]
fn child_exit_records_are_taken_once_by_the_parent_and_armed_before_the_recheck() {
    in_order(
        "sched/wait_request.rs",
        "pub(crate) fn sys_exo_child_exit_v1(",
        &[
            "let Some(pid) = pid.filter(|pid| *pid != 0)",
            "wire::check_take_v1(&a)",
            "take(pid, a, dest_len)",
        ],
    );
    // A take looks only at records whose stored parent is the caller's group
    // and consumes only such a record.
    in_order(
        "sched/wait_request.rs",
        "fn take(pid: u32, a: [u64; 6], dest_len: usize)",
        &[
            "let parent = wait_owner_pid(pid);",
            "let target = target(pid, parent, which, id)?;",
            "child_completion::take(",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn wait_owner_pid(",
        &["if group == 0 || super::is_reserved_pid(group) { pid } else { group }"],
    );
    in_order(
        "proc/child_completion.rs",
        "pub(crate) fn find(parent: u32,",
        &["child_record_matches(value, parent, group)"],
    );
    in_order(
        "proc/child_completion.rs",
        "pub(crate) fn child_record_matches(",
        &[
            "value.reported_pid != 0 && value.parent == parent && group.is_none_or(|group| value.group == group)",
        ],
    );
    // Nothing is taken unless the destination is writable and the record was
    // written; WNOWAIT returns before the consumption.
    in_order(
        "sched/wait_request.rs",
        "fn take(pid: u32, a: [u64; 6], dest_len: usize)",
        &["|| check_destination(destination, dest_len)"],
    );
    in_order(
        "proc/child_completion.rs",
        "pub(crate) fn take(",
        &[
            "check()?;",
            "publish(reported, reason)?;",
            "if keep ||",
            "consume_if(full, |value|",
            "child_record_matches(value, parent, None) && value.reason() == reason",
        ],
    );
    // The arming enrolls the calling thread on the live matching children and
    // only then looks for a record published before the enrollment.
    in_order(
        "sched/wait_request.rs",
        "fn poll_arm_children(pid: u32, which: u64, id: u64)",
        &[
            "active::take(pid, restore);",
            "match arm_targets(pid, which, id)",
            "Enrollment::for_targets(pid, &targets);",
            "child_completion::find(parent, target).is_some()",
        ],
    );
    in_order(
        "sched/wait_request.rs",
        "fn arm_targets(",
        &[
            "let parent = wait_owner_pid(pid);",
            "let target = target(pid, parent, which, id)?;",
            "linux_waitable_child_live_pids(parent, group)",
        ],
    );
    in_order(
        "sched/wait_request.rs",
        "fn resolve_wait_number(",
        &[
            "if !TASKS.private(pid) { return Ok(Target::Pid(number)); }",
            "TASKS.resolve_visible(pid, number, Some(owner))",
        ],
    );
}

#[test]
fn dispatch_admission_counts_a_refused_blocked_read_as_blocked() {
    in_order(
        "sched/waitset.rs",
        "pub(crate) fn may_hold_wait(pid: u32) -> bool {",
        &["may_be_blocked(pid)"],
    );
    in_order(
        "sched/waitset.rs",
        "pub fn may_be_blocked(pid: u32) -> bool {",
        &[
            "WaitsetAccessErrorV1::ConfigWriterBusy { .. } | WaitsetAccessErrorV1::ConfigSnapshotChanged) => true",
        ],
    );
    // Both callers that admit a candidate reach the gate before dispatch.
    for source in [
        include_str!("../src/sched/arch/aarch64.rs"),
        include_str!("../src/arch/aarch64/irq.rs"),
    ] {
        let gate = source
            .find("crate::sched::waitset::may_hold_wait(pid)")
            .unwrap();
        assert!(source[gate..].contains("crate::sched::waitset::prepare_switch_wait(pid)"));
    }
}

/// A timer IRQ runs its return safe point with this core's timer off (the PPI
/// is deasserted before EOI and rearmed at the return frontier). A SIGKILLed
/// running Linux child retires its own group there and waits in WFI for the
/// other cores' acknowledgements, which wake nobody: every wait reachable from
/// the safe point comes after the rearm, or every later Linux exit hangs.
#[test]
fn timer_return_window_waits_keep_a_periodic_wake() {
    in_order(
        "arch/aarch64/irq.rs",
        "pub extern \"C\" fn irq_rust(",
        &[
            "disable_timer_irq_for_return_frontier_v1();",
            "ICC_EOIR1_EL1",
            "retirement_safe_point_before_exception_return(",
            "IrqReturnReceiptV1::for_completed_intid(intid).into_raw()",
        ],
    );
    in_order(
        "arch/aarch64/irq.rs",
        "pub(crate) fn arm_disabled_timer_for_return_window_wait_v1() {",
        &[
            "if cfg!(feature = \"aarch64-skip-timer\") { return; }",
            "if ctl & 1 == 0 { rearm_timer_irq_at_return_frontier_v1(); }",
        ],
    );
    for wait in [
        "loop {",
        "switch_to_next_dispatch(tf)",
        "park_core_for_revoked_current(core, current, tf)",
        "before_linux_user_return(",
    ] {
        in_order(
            "arch/aarch64/usermode/context.rs",
            "pub(crate) fn retirement_safe_point_before_exception_return(core: usize, tf: &mut TrapFrame) {",
            &[
                "crate::arch::aarch64::irq::arm_disabled_timer_for_return_window_wait_v1();",
                wait,
            ],
        );
    }
}

#[test]
fn waits_and_signals_share_the_held_identity_and_memory_seals_require_the_exact_object() {
    in_order(
        "proc/resident_descriptors.rs",
        "fn memory_seals(",
        &[
            "self.get(fd).ok_or(-abi::errno::EBADF)?",
            "add.is_some() && !abi::linux_descriptor::writable(entry.flags)",
            "let FdKind::Shm { obj } = &entry.kind else",
            "let mut object = obj.lock();",
            "if !object.accessible_memfd(subject)",
            "Some(seals) => object.add_seals(seals)",
        ],
    );
}

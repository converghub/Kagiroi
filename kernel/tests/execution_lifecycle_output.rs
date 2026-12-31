//! Production wiring checks complement the real shared lifecycle custody test.
//! They do not stand in for the actual MMU or a successful guest run.
#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "source_guards/storage_pending_registry_retired.rs"]
mod storage_pending_registry_retired;
#[path = "source_guards/transient_user_copy.rs"]
mod transient_user_copy;

/// The lifecycle endpoint (LinuxCompat) reads an EFAULT of its dequeue as the
/// end of its port, and every later Linux fork and exec waits for it. The
/// Kernel prepares that output without waiting, so it is refused for a moment
/// whenever another core holds the endpoint's address space. Such a refusal
/// comes before any event is claimed: the call runs again. A refused page or
/// range is still EFAULT.
#[test]
fn a_lifecycle_record_refused_for_a_moment_repeats_the_call_instead_of_efault() {
    const CALLS: &str = "arch/aarch64/syscall/execution_lifecycle.rs";
    in_order(
        CALLS,
        "fn lifecycle_copy_refusal_v1(",
        &[
            "crate::proc::current_pid().is_some_and(|pid| svc_redirect_copy_is_transient(failure, pid))",
            "(!transient).then_some(-abi::errno::EFAULT)",
        ],
    );
    in_order(
        "arch/aarch64/syscall/trap_entry.rs",
        "fn svc_redirect_copy_is_transient(",
        &[
            "failure.prefault_access_contended_for(pid) || failure.is_pre_copy_admission_unavailable()",
        ],
    );
    in_order(
        CALLS,
        "fn copy_lifecycle_record_from_user_v1<T>(",
        &["copy_bytes_from_user_classified(input_ptr, bytes).map_err(lifecycle_copy_refusal_v1)?;"],
    );
    in_order(
        CALLS,
        "fn prepare_lifecycle_output_v1(",
        &[
            "prepare_user_write_range_for_pid_diagnostic(pid, output_ptr, output_size)",
            ".map_err(lifecycle_copy_refusal_v1)",
        ],
    );
    // A refused preparation answers before the result; nothing was claimed.
    in_order(
        CALLS,
        "fn lifecycle_answer_v1(",
        &["Some(answer) => answer, None => Some(lifecycle_syscall_result_v1(result)),"],
    );
    in_order(
        "sched/execution_lifecycle.rs",
        "fn with_execution_lifecycle_dequeue_output_v1<W, C, O, E, R>(",
        &[
            "let output = prepare_output()?;",
            "operation(&wire, &mut core, &output)",
        ],
    );
    // The answer goes back to the frame: x0, or the same svc again.
    in_order(
        CALLS,
        "fn set_lifecycle_answer_v1(",
        &["Some(ret) => tf.set_x(0, ret as u64), None => restart_trapped_svc(),"],
    );
    // The ThreadClone receipt, copied after the admission committed, cannot
    // be repeated: it waits for a writer instead.
    in_order(
        CALLS,
        "fn sys_thread_clone_endpoint_decision_v1(",
        &[
            "if let Err(answer) = prepare_lifecycle_output_v1(output_ptr, output_size) {",
            "hand_thread_clone_decision_to_linux_personality_v1(current_pid, decision)",
            "copy::copy_bytes_to_user_quiescent_diagnostic(",
        ],
    );
}

/// Each copy of the image replacement endpoint's own records before the
/// call's effect holds no lock, so it waits for the writer of the endpoint's
/// address space instead of ending the exec with EFAULT.
#[test]
fn image_replacement_endpoint_copies_wait_for_a_writer_instead_of_efault() {
    in_order(
        "proc/own_image_custody.rs",
        "pub(crate) fn syscall(",
        &[
            "server_target_v1(&args)",
            "build_call(owner, Some(caller), ticket, args)",
        ],
    );
    in_order(
        "proc/own_image_custody.rs",
        "fn build_call(",
        &[
            "require_server(caller)?",
            "copy_batch(buffer, length)?",
            "decode_batch(&batch, by)?",
            "with_server_image(caller, owner, ticket,",
            ".take_build(owner, by, ticket)",
        ],
    );
    in_order(
        "proc/own_image_custody.rs",
        "fn with_server_image<T>(",
        &[
            "endpoint::lock()?",
            "OWN_IMAGES.lock()",
            "server != caller || !images.is_image_server(owner, ticket, caller, generation)",
            "apply(&mut images)",
        ],
    );
    // A commit reply leaves its queue only after its copy.
    in_order(
        "proc/own_image_custody.rs",
        "fn take_swapped(",
        &[
            "require_server(caller)?",
            "destination == 0 || length != IMAGE_SWAPPED_RECORD_BYTES_V2 as u64",
            "OWN_SWAPPED.lock().claim_oldest()",
            "io_copy::write_current(",
            "OWN_SWAPPED.lock().finish_delivery(sequence, delivered)",
        ],
    );
}

#[test]
fn a_completed_child_swap_precedes_the_first_possible_parent_swap() {
    in_order(
        "proc/own_image_custody.rs",
        "fn swap(caller: u32,",
        &[
            "payload.commit_after_selector(apply_attachments)",
            "retired.finish()",
            "OWN_SWAPPED.lock().fill(|sequence|",
            "release_image_parent_exact(parent, caller)",
            "release_vfork_parent_for_child_v1(caller)",
            "parked.enter(values.new_root)",
        ],
    );
}

/// A vfork child asks for names as its waiting parent. It can do so from its
/// first instruction, which the commit allows.
#[test]
fn a_vfork_child_is_announced_before_it_can_run() {
    in_order(
        "proc/clone_child.rs",
        "pub(crate) fn acknowledge_thread_clone_decision_v1(",
        &[
            "if vfork_parent {",
            "origin::announce_vfork_child_v1(parent_pid, child_pid)",
            "lifecycle::commit_thread_clone_permit_v1(",
            "origin::admit_clone_capture_v1(",
        ],
    );
}

/// A plain copy checks the current pid's address space; the exit of another
/// process copies with the forms that name it.
#[test]
fn proc_control_exit_copies_name_the_target_pid() {
    const EXIT: &str = "arch/aarch64/syscall/entry_resume_alloc_handoff.rs";
    in_order(
        EXIT,
        "pub(crate) fn begin_proc_control_exit_transaction(",
        &[
            "usermode::copy_bytes_from_user_for_pid(target_pid, PROC_CONTROL_UVA, &mut raw)",
            "write_proc_control_page(target_pid, &ctrl)",
        ],
    );
    in_order(
        EXIT,
        "fn write_proc_control_page(",
        &["usermode::copy_bytes_to_user_for_pid(target_pid, PROC_CONTROL_UVA, bytes)"],
    );
    for (signature, copy) in [
        (
            "pub(crate) fn copy_bytes_from_user_for_pid(",
            "with_user_copy_root(pid, || copy_bytes_from_user_impl(src_uva, buf, Some(pid)))",
        ),
        (
            "pub(crate) fn copy_bytes_to_user_for_pid(",
            "with_user_copy_root(pid, || copy_bytes_to_user_impl(dst_uva, bytes, Some(pid)))",
        ),
    ] {
        in_order("arch/aarch64/usermode/copy.rs", signature, &[copy]);
    }
}

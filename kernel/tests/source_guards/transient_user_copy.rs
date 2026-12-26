//! Source guard: a user copy that another core only made unavailable for a
//! moment (the address space's admission closed, or a page's preparation
//! contended) is never a call's EFAULT (12-10).
//!
//! With no lock held and before any effect that cannot be repeated, a copy
//! waits for the exact writer; under a lock, the trapped svc runs again. An
//! output taken after an effect is prepared (waiting) before the effect.
//! Mounted by `execution_lifecycle_output.rs`: no Cargo test target is added.
use super::in_order;

/// A copy with no lock held waits for a writer of the caller's address space:
/// a moment's refusal would lose what the call already took (ready bits, a
/// server's events, a receipt) or end a server's loop. The range and
/// permission checks are the same.
#[test]
fn unlocked_copies_wait_for_a_writer_and_events_leave_only_after_their_copy() {
    const COPIES: &str = "arch/aarch64/usermode/copy.rs";
    for signature in [
        "pub(crate) fn copy_bytes_to_user_quiescent_diagnostic(",
        "pub(crate) fn copy_bytes_from_user_quiescent_diagnostic(",
        "pub(crate) fn prepare_unlocked_user_write(",
    ] {
        in_order(COPIES, signature, &["UserCopyAdmissionV1::ExactWriter"]);
    }
    in_order(
        COPIES,
        "fn copy_bytes_from_user_with_admission(",
        &["if !validate_user_range(src_uva, buf.len()) { return Err("],
    );
    in_order(
        COPIES,
        "fn capture_detailed(",
        &["if permissions & required == 0 { return Err(failure(9)); }"],
    );
    for (signature, copy) in [
        (
            "pub(crate) fn read_current(",
            "copy::copy_bytes_from_user_quiescent_diagnostic(source, out)",
        ),
        (
            "pub(crate) fn write_current(",
            "copy::copy_bytes_to_user_quiescent_diagnostic(destination, bytes)",
        ),
    ] {
        in_order("memory/io_copy.rs", signature, &[copy]);
    }
    in_order(
        "proc/compat_connection_active.rs",
        "fn prepare_service_output(",
        &["copy::prepare_unlocked_user_write(out, len)"],
    );
    in_order(
        "proc/compat_connection_active.rs",
        "fn poll<C:",
        &[
            "let output = prepare_service_output(out,",
            "table.lock().poll(server, events)",
            "output.copy_prefix(",
            "finish(entry);",
        ],
    );
    in_order(
        "proc/compat_connection_active.rs",
        "pub(crate) fn adopt<",
        &[
            "let output = prepare_service_output(out,",
            ".adopt(id, slot, reference, server, live)?;",
            "output.copy_exact(connect_info_bytes(&info))",
        ],
    );
    // The gate is held until the mapping change is published.
    in_order(
        "memory/descriptor_mapping.rs",
        "pub(crate) fn change(",
        &[
            "let Some(_guard) = super::memory_change_gate::begin(pid) else {",
            "let result = match op {",
            "complete(result);",
        ],
    );
    // The ready bits are taken before the copy.
    in_order(
        "arch/aarch64/syscall/wait_memcpy_reclaim.rs",
        "fn sys_exo_waitset_wait(",
        &[
            "let ready = waitset_pop_ready(pid, mask);",
            "if copy_unlocked_to_user(out_events, &bytes).is_err() { return -EINVAL; }",
        ],
    );
    in_order(
        "arch/aarch64/syscall/initial_image_activation.rs",
        "fn sys_exo_initial_image_activate_v1(",
        &[
            "if copy_unlocked_to_user(output, &[0; a::RECEIPT_BYTES]).is_err() {",
            "reversible_daif_mask()",
            "if copy_bytes_to_user(output, lifecycle_record_bytes_v1(&receipt)).is_err() {",
        ],
    );
}

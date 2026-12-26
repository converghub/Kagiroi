use core::mem::{MaybeUninit, size_of};

use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1, EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1, EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1, ExecutionLifecycleCreatorAckV1,
    ExecutionLifecycleCreatorEventV1, ExecutionLifecycleEndpointBindRequestV1,
    ExecutionLifecycleEndpointBindResultV1, ExecutionLifecycleEndpointDecisionV1,
    ExecutionLifecycleEndpointEventV1, ExecutionLifecycleOfferSubmitV1,
};
use abi::protected_endpoint::{
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1,
    ProtectedEndpointLocalProjectionVerificationRequestV1,
};

const AARCH64_USER_ADDRESS_MASK_V1: u64 = 0x00ff_ffff_ffff_ffff;

fn lifecycle_exact_input_args_v1(
    input_ptr: u64,
    input_len: u64,
    expected_len: usize,
    unused: &[u64],
) -> bool {
    input_ptr != 0
        && input_len == expected_len as u64
        && unused.iter().all(|arg| *arg == 0)
        && validate_user_range(input_ptr, expected_len)
}

fn lifecycle_exact_output_args_v1(
    output_ptr: u64,
    output_len: u64,
    expected_len: usize,
    unused: &[u64],
) -> bool {
    output_ptr != 0
        && output_len == expected_len as u64
        && unused.iter().all(|arg| *arg == 0)
        && validate_user_range(output_ptr, expected_len)
}

fn lifecycle_ranges_disjoint_v1(
    first_ptr: u64,
    first_len: usize,
    second_ptr: u64,
    second_len: usize,
) -> bool {
    let first_start = first_ptr & AARCH64_USER_ADDRESS_MASK_V1;
    let second_start = second_ptr & AARCH64_USER_ADDRESS_MASK_V1;
    let Some(first_end) = first_start.checked_add(first_len as u64) else {
        return false;
    };
    let Some(second_end) = second_start.checked_add(second_len as u64) else {
        return false;
    };
    first_end <= second_start || second_end <= first_start
}

fn lifecycle_record_bytes_v1<T>(record: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts((record as *const T).cast::<u8>(), size_of::<T>()) }
}

/// What a lifecycle call leaves in x0, or `None`: a user record of the call
/// could not be copied only because other cores held the caller's address
/// space for a moment (its admission closed, or a page's preparation
/// contended; the same reading as a redirect frame's copy). Each such copy
/// comes before the call claims or changes anything, so the trapped svc runs
/// again (`restart_trapped_svc`). A refused page or range stays EFAULT. The
/// endpoint (LinuxCompat) and the creator read EFAULT as the end of their
/// port, and an endpoint whose port ended admits no Linux fork or exec.
type LifecycleAnswerV1 = Option<isize>;

/// x0 of a lifecycle call, or the same call again (`None`).
fn set_lifecycle_answer_v1(tf: &mut TrapFrame, answer: LifecycleAnswerV1) {
    match answer {
        Some(ret) => tf.set_x(0, ret as u64),
        None => restart_trapped_svc(),
    }
}

/// EFAULT for a refused copy, `None` (repeat) for a transient one.
fn lifecycle_copy_refusal_v1(
    failure: crate::arch::aarch64::usermode::copy::UserCopyFailureV1,
) -> LifecycleAnswerV1 {
    let transient = crate::proc::current_pid()
        .is_some_and(|pid| svc_redirect_copy_is_transient(failure, pid));
    (!transient).then_some(-abi::errno::EFAULT)
}

fn copy_lifecycle_record_from_user_v1<T>(
    input_ptr: u64,
    input_len: u64,
    expected_len: usize,
    unused: &[u64],
) -> Result<T, LifecycleAnswerV1> {
    if size_of::<T>() != expected_len
        || !lifecycle_exact_input_args_v1(input_ptr, input_len, expected_len, unused)
    {
        return Err(Some(-abi::errno::EINVAL));
    }
    let mut record = MaybeUninit::<T>::uninit();
    let bytes =
        unsafe { core::slice::from_raw_parts_mut(record.as_mut_ptr().cast::<u8>(), expected_len) };
    crate::arch::aarch64::usermode::copy::copy_bytes_from_user_classified(input_ptr, bytes)
        .map_err(lifecycle_copy_refusal_v1)?;
    Ok(unsafe { record.assume_init() })
}

/// The caller's output record, prepared without waiting for a writer of its
/// address space (a dequeue prepares it under the lifecycle locks, where no
/// wait is allowed).
fn prepare_lifecycle_output_v1(
    output_ptr: u64,
    output_size: usize,
) -> Result<crate::arch::aarch64::usermode::copy::PreparedUserWriteV1, LifecycleAnswerV1> {
    let pid = crate::proc::current_pid().ok_or(Some(-abi::errno::EFAULT))?;
    crate::arch::aarch64::usermode::copy::prepare_user_write_range_for_pid_diagnostic(
        pid,
        output_ptr,
        output_size,
    )
    .map_err(lifecycle_copy_refusal_v1)
}

/// x0 of a call whose output preparation was refused (`refused`, kept by the
/// preparation before anything was claimed) or of its result.
fn lifecycle_answer_v1(
    result: Result<(), crate::sched::execution_lifecycle_syscall::ExecutionLifecycleSyscallErrorV1>,
    refused: Option<LifecycleAnswerV1>,
) -> LifecycleAnswerV1 {
    match refused {
        Some(answer) => answer,
        None => Some(lifecycle_syscall_result_v1(result)),
    }
}

fn current_lifecycle_pid_v1() -> Result<u32, isize> {
    crate::proc::current_pid().ok_or(-abi::errno::EPERM)
}

fn lifecycle_syscall_result_v1(
    result: Result<(), crate::sched::execution_lifecycle_syscall::ExecutionLifecycleSyscallErrorV1>,
) -> isize {
    result.map(|()| 0).unwrap_or_else(|error| -error.errno())
}

fn sys_exo_protected_endpoint_local_projection_verify_v1(
    request_ptr: u64,
    request_len: u64,
    result_ptr: u64,
    result_len: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let request_size =
        usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1);
    let result_size = usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1);
    if !lifecycle_exact_input_args_v1(request_ptr, request_len, request_size, &[arg4, arg5])
        || !lifecycle_exact_output_args_v1(result_ptr, result_len, result_size, &[])
        || !lifecycle_ranges_disjoint_v1(request_ptr, request_size, result_ptr, result_size)
    {
        return Some(-abi::errno::EINVAL);
    }
    let request = match copy_lifecycle_record_from_user_v1::<
        ProtectedEndpointLocalProjectionVerificationRequestV1,
    >(request_ptr, request_len, request_size, &[arg4, arg5])
    {
        Ok(request) => request,
        Err(error) => return error,
    };
    let output = match prepare_lifecycle_output_v1(result_ptr, result_size) {
        Ok(output) => output,
        Err(answer) => return answer,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    let receipt = match crate::protected_endpoint::
        verify_activated_local_projection_wire_exact_v1(current_pid, request)
    {
        Ok(receipt) => receipt,
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::InvalidRequest(_)) => {
            return Some(-abi::errno::EINVAL);
        }
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            crate::protected_endpoint::ProtectedEndpointLocalProjectionVerificationErrorV1::EndpointNotActive,
        )) => return Some(-abi::errno::EAGAIN),
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            crate::protected_endpoint::ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
        )) => return Some(-abi::errno::EPERM),
    };
    Some(match output.copy_exact(lifecycle_record_bytes_v1(&receipt)) {
        Ok(()) => 0,
        Err(()) => -abi::errno::EFAULT,
    })
}

fn sys_exo_execution_lifecycle_bind_v1(
    request_ptr: u64,
    request_len: u64,
    result_ptr: u64,
    result_len: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let request_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1);
    let result_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1);
    if !lifecycle_exact_input_args_v1(request_ptr, request_len, request_size, &[arg4, arg5])
        || !lifecycle_exact_output_args_v1(result_ptr, result_len, result_size, &[])
        || !lifecycle_ranges_disjoint_v1(request_ptr, request_size, result_ptr, result_size)
    {
        return Some(-abi::errno::EINVAL);
    }
    let request = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleEndpointBindRequestV1>(
        request_ptr,
        request_len,
        request_size,
        &[arg4, arg5],
    ) {
        Ok(request) => request,
        Err(error) => return error,
    };
    let output = match prepare_lifecycle_output_v1(result_ptr, result_size) {
        Ok(output) => output,
        Err(answer) => return answer,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    Some(lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::bind_execution_lifecycle_endpoint_v1(
            current_pid,
            request,
            |result: &ExecutionLifecycleEndpointBindResultV1| {
                output.copy_exact(lifecycle_record_bytes_v1(result))
            },
        ),
    ))
}

fn sys_exo_execution_lifecycle_offer_submit_v1(
    input_ptr: u64,
    input_len: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let input_size = usize::from(EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1);
    let offer = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleOfferSubmitV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        Ok(offer) => offer,
        Err(error) => return error,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    Some(lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::submit_initial_process_offer_v1(
            current_pid,
            offer,
        ),
    ))
}

fn sys_exo_execution_lifecycle_endpoint_dequeue_v1(
    output_ptr: u64,
    output_len: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let output_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1);
    if !lifecycle_exact_output_args_v1(
        output_ptr,
        output_len,
        output_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        return Some(-abi::errno::EINVAL);
    }
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    let refused = core::cell::Cell::new(None);
    let result = crate::sched::execution_lifecycle_syscall::dequeue_execution_lifecycle_endpoint_v1(
        current_pid,
        || prepare_lifecycle_output_v1(output_ptr, output_size).map_err(|answer| refused.set(Some(answer))),
        |output, event: &ExecutionLifecycleEndpointEventV1| {
            output.copy_exact(lifecycle_record_bytes_v1(event))
        },
    );
    lifecycle_answer_v1(result, refused.get())
}

fn sys_exo_execution_lifecycle_endpoint_ack_v1(
    input_ptr: u64,
    input_len: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let input_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1);
    let decision = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleEndpointDecisionV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg4, arg5],
    ) {
        Ok(decision) => decision,
        Err(error) => return error,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    if decision.operation
        == abi::execution_lifecycle::ExecutionLifecycleOperationV1::ThreadClone as u16
    {
        #[cfg(not(kagiroi_linux_personality_active))]
        return Some(-abi::errno::ENOSYS);
        #[cfg(kagiroi_linux_personality_active)]
        return sys_thread_clone_endpoint_decision_v1(current_pid, decision, input_ptr, arg2, arg3);
    }
    if arg2 != 0 || arg3 != 0 {
        return Some(-abi::errno::EINVAL);
    }
    Some(lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::acknowledge_execution_lifecycle_endpoint_v1(
            current_pid,
            decision,
        ),
    ))
}

/// A4.2: a ThreadClone decision is served by the Kernel-internal creator. A
/// Permit carries exactly one admitted-receipt output; every other ThreadClone
/// decision has no output.
///
/// A prepared user write holds the global mapping-lease authority until it is
/// dropped, and the clone build (root member introduction, the parent TID
/// store) needs that same authority. So the output is only probed before any
/// effect, and is prepared again for the copy once the decision returns.
#[cfg(kagiroi_linux_personality_active)]
fn sys_thread_clone_endpoint_decision_v1(
    current_pid: u32,
    decision: ExecutionLifecycleEndpointDecisionV1,
    input_ptr: u64,
    output_ptr: u64,
    output_len: u64,
) -> LifecycleAnswerV1 {
    let output_size =
        usize::from(abi::execution_lifecycle::EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1);
    let permit = decision.decision_kind
        == abi::execution_lifecycle::ExecutionLifecycleDecisionKindV1::Permit as u16;
    if permit {
        if !lifecycle_exact_output_args_v1(output_ptr, output_len, output_size, &[])
            || !lifecycle_ranges_disjoint_v1(
                input_ptr,
                usize::from(EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1),
                output_ptr,
                output_size,
            )
        {
            return Some(-abi::errno::EINVAL);
        }
        if let Err(answer) = prepare_lifecycle_output_v1(output_ptr, output_size) {
            return answer;
        }
    } else if output_ptr != 0 || output_len != 0 {
        return Some(-abi::errno::EINVAL);
    }
    Some(match hand_thread_clone_decision_to_linux_personality_v1(current_pid, decision) {
        Ok(Some(receipt)) if permit => {
            // The admission committed and cannot run again, and no lock or
            // pin is held: the copy waits for a writer of the endpoint's own
            // installed address space (12-10) instead of turning a refusal
            // for a moment into EFAULT for a clone that happened. The receipt
            // is a value; waiting changes neither it nor the admission.
            match crate::arch::aarch64::usermode::copy::copy_bytes_to_user_quiescent_diagnostic(
                output_ptr,
                lifecycle_record_bytes_v1(&receipt),
            ) {
                Ok(()) => 0,
                // The admission committed, but the endpoint changed its own
                // output range after the probe: it cannot bind this receipt.
                Err(_) => -abi::errno::EFAULT,
            }
        }
        Ok(Some(_)) => crate::arch::aarch64::usermode::context::fail_stop_scoped_ttbr0_transition(),
        Ok(None) => 0,
        Err(errno) => errno,
    })
}

fn sys_exo_execution_lifecycle_creator_dequeue_v1(
    output_ptr: u64,
    output_len: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let output_size = usize::from(EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1);
    if !lifecycle_exact_output_args_v1(
        output_ptr,
        output_len,
        output_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        return Some(-abi::errno::EINVAL);
    }
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    let refused = core::cell::Cell::new(None);
    let result = crate::sched::execution_lifecycle_syscall::dequeue_execution_lifecycle_creator_v1(
        current_pid,
        || prepare_lifecycle_output_v1(output_ptr, output_size).map_err(|answer| refused.set(Some(answer))),
        |output, event: &ExecutionLifecycleCreatorEventV1| {
            output.copy_exact(lifecycle_record_bytes_v1(event))
        },
    );
    lifecycle_answer_v1(result, refused.get())
}

fn sys_exo_execution_lifecycle_creator_ack_v1(
    input_ptr: u64,
    input_len: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> LifecycleAnswerV1 {
    let input_size = usize::from(EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1);
    let ack = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleCreatorAckV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        Ok(ack) => ack,
        Err(error) => return error,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return Some(error),
    };
    Some(lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::acknowledge_execution_lifecycle_creator_v1(
            current_pid,
            ack,
        ),
    ))
}

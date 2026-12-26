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

fn lifecycle_exact_input_args_v1(
    input_ptr: usize,
    input_len: usize,
    expected_len: usize,
    unused: &[usize],
) -> bool {
    input_ptr != 0
        && input_len == expected_len
        && unused.iter().all(|arg| *arg == 0)
        && input_ptr.checked_add(expected_len).is_some()
}

fn lifecycle_exact_output_args_v1(
    output_ptr: usize,
    output_len: usize,
    expected_len: usize,
    unused: &[usize],
) -> bool {
    output_ptr != 0
        && output_len == expected_len
        && unused.iter().all(|arg| *arg == 0)
        && output_ptr.checked_add(expected_len).is_some()
}

fn lifecycle_ranges_disjoint_v1(
    first_ptr: usize,
    first_len: usize,
    second_ptr: usize,
    second_len: usize,
) -> bool {
    let Some(first_end) = first_ptr.checked_add(first_len) else {
        return false;
    };
    let Some(second_end) = second_ptr.checked_add(second_len) else {
        return false;
    };
    first_end <= second_ptr || second_end <= first_ptr
}

fn lifecycle_record_bytes_v1<T>(record: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts((record as *const T).cast::<u8>(), size_of::<T>()) }
}

fn lifecycle_physical_memory_offset_v1() -> Result<VirtAddr, isize> {
    crate::BOOT_INFO
        .get()
        .map(|info| VirtAddr::new(info.physical_memory_offset))
        .ok_or(-abi::errno::EFAULT)
}

fn copy_lifecycle_record_from_user_v1<T>(
    input_ptr: usize,
    input_len: usize,
    expected_len: usize,
    unused: &[usize],
) -> Result<T, isize> {
    if size_of::<T>() != expected_len
        || !lifecycle_exact_input_args_v1(input_ptr, input_len, expected_len, unused)
    {
        return Err(-abi::errno::EINVAL);
    }
    let phys_off = lifecycle_physical_memory_offset_v1()?;
    let mut record = MaybeUninit::<T>::uninit();
    let bytes =
        unsafe { core::slice::from_raw_parts_mut(record.as_mut_ptr().cast::<u8>(), expected_len) };
    copy_bytes_from_user(phys_off, input_ptr, 0, bytes).map_err(|_| -abi::errno::EFAULT)?;
    Ok(unsafe { record.assume_init() })
}

fn prepare_lifecycle_user_output_v1(
    output_ptr: usize,
    output_len: usize,
) -> Result<crate::arch::x86_64::paging::PreparedUserWriteV1, isize> {
    let phys_off = lifecycle_physical_memory_offset_v1()?;
    let (root, _) = x86_64::registers::control::Cr3::read();
    crate::arch::x86_64::paging::prepare_user_write_at_checked(
        root.start_address(),
        phys_off,
        output_ptr,
        output_len,
    )
    .map_err(|_| -abi::errno::EFAULT)
}

fn current_lifecycle_pid_v1() -> Result<u32, isize> {
    crate::proc::current_pid().ok_or(-abi::errno::EPERM)
}

fn lifecycle_syscall_result_v1(
    result: Result<(), crate::sched::execution_lifecycle_syscall::ExecutionLifecycleSyscallErrorV1>,
) -> usize {
    result
        .map(|()| 0)
        .unwrap_or_else(|error| (-error.errno()) as usize)
}

pub(super) fn sys_exo_protected_endpoint_local_projection_verify_v1(
    request_ptr: usize,
    request_len: usize,
    result_ptr: usize,
    result_len: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let request_size =
        usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1);
    let result_size = usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1);
    if !lifecycle_exact_input_args_v1(request_ptr, request_len, request_size, &[arg4, arg5])
        || !lifecycle_exact_output_args_v1(result_ptr, result_len, result_size, &[])
        || !lifecycle_ranges_disjoint_v1(request_ptr, request_size, result_ptr, result_size)
    {
        return (-abi::errno::EINVAL) as usize;
    }
    let request = match copy_lifecycle_record_from_user_v1::<
        ProtectedEndpointLocalProjectionVerificationRequestV1,
    >(request_ptr, request_len, request_size, &[arg4, arg5])
    {
        Ok(request) => request,
        Err(error) => return error as usize,
    };
    let output = match prepare_lifecycle_user_output_v1(result_ptr, result_size) {
        Ok(output) => output,
        Err(error) => return error as usize,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    let receipt = match crate::protected_endpoint::
        verify_activated_local_projection_wire_exact_v1(current_pid, request)
    {
        Ok(receipt) => receipt,
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::InvalidRequest(_)) => {
            return (-abi::errno::EINVAL) as usize;
        }
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            crate::protected_endpoint::ProtectedEndpointLocalProjectionVerificationErrorV1::EndpointNotActive,
        )) => return (-abi::errno::EAGAIN) as usize,
        Err(crate::protected_endpoint::ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            crate::protected_endpoint::ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
        )) => return (-abi::errno::EPERM) as usize,
    };
    match output.copy_exact(lifecycle_record_bytes_v1(&receipt)) {
        Ok(()) => 0,
        Err(()) => (-abi::errno::EFAULT) as usize,
    }
}

pub(super) fn sys_exo_execution_lifecycle_bind_v1(
    request_ptr: usize,
    request_len: usize,
    result_ptr: usize,
    result_len: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let request_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1);
    let result_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1);
    if !lifecycle_exact_input_args_v1(request_ptr, request_len, request_size, &[arg4, arg5])
        || !lifecycle_exact_output_args_v1(result_ptr, result_len, result_size, &[])
        || !lifecycle_ranges_disjoint_v1(request_ptr, request_size, result_ptr, result_size)
    {
        return (-abi::errno::EINVAL) as usize;
    }
    let request = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleEndpointBindRequestV1>(
        request_ptr,
        request_len,
        request_size,
        &[arg4, arg5],
    ) {
        Ok(request) => request,
        Err(error) => return error as usize,
    };
    let output = match prepare_lifecycle_user_output_v1(result_ptr, result_size) {
        Ok(output) => output,
        Err(error) => return error as usize,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::bind_execution_lifecycle_endpoint_v1(
            current_pid,
            request,
            |result: &ExecutionLifecycleEndpointBindResultV1| {
                output.copy_exact(lifecycle_record_bytes_v1(result))
            },
        ),
    )
}

pub(super) fn sys_exo_execution_lifecycle_offer_submit_v1(
    input_ptr: usize,
    input_len: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let input_size = usize::from(EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1);
    let offer = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleOfferSubmitV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        Ok(offer) => offer,
        Err(error) => return error as usize,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::submit_initial_process_offer_v1(
            current_pid,
            offer,
        ),
    )
}

pub(super) fn sys_exo_execution_lifecycle_endpoint_dequeue_v1(
    output_ptr: usize,
    output_len: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let output_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1);
    if !lifecycle_exact_output_args_v1(
        output_ptr,
        output_len,
        output_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        return (-abi::errno::EINVAL) as usize;
    }
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::dequeue_execution_lifecycle_endpoint_v1(
            current_pid,
            || prepare_lifecycle_user_output_v1(output_ptr, output_size),
            |output, event: &ExecutionLifecycleEndpointEventV1| {
                output.copy_exact(lifecycle_record_bytes_v1(event))
            },
        ),
    )
}

pub(super) fn sys_exo_execution_lifecycle_endpoint_ack_v1(
    input_ptr: usize,
    input_len: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let input_size = usize::from(EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1);
    let decision = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleEndpointDecisionV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        Ok(decision) => decision,
        Err(error) => return error as usize,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::acknowledge_execution_lifecycle_endpoint_v1(
            current_pid,
            decision,
        ),
    )
}

pub(super) fn sys_exo_execution_lifecycle_creator_dequeue_v1(
    output_ptr: usize,
    output_len: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let output_size = usize::from(EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1);
    if !lifecycle_exact_output_args_v1(
        output_ptr,
        output_len,
        output_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        return (-abi::errno::EINVAL) as usize;
    }
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::dequeue_execution_lifecycle_creator_v1(
            current_pid,
            || prepare_lifecycle_user_output_v1(output_ptr, output_size),
            |output, event: &ExecutionLifecycleCreatorEventV1| {
                output.copy_exact(lifecycle_record_bytes_v1(event))
            },
        ),
    )
}

pub(super) fn sys_exo_execution_lifecycle_creator_ack_v1(
    input_ptr: usize,
    input_len: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
) -> usize {
    let input_size = usize::from(EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1);
    let ack = match copy_lifecycle_record_from_user_v1::<ExecutionLifecycleCreatorAckV1>(
        input_ptr,
        input_len,
        input_size,
        &[arg2, arg3, arg4, arg5],
    ) {
        Ok(ack) => ack,
        Err(error) => return error as usize,
    };
    let current_pid = match current_lifecycle_pid_v1() {
        Ok(pid) => pid,
        Err(error) => return error as usize,
    };
    lifecycle_syscall_result_v1(
        crate::sched::execution_lifecycle_syscall::acknowledge_execution_lifecycle_creator_v1(
            current_pid,
            ack,
        ),
    )
}

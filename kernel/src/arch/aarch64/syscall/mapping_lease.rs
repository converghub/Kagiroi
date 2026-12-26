use abi::mapping_lease::{
    MAPPING_LEASE_MAX_RANGES_V1, MAPPING_LEASE_MAX_SPANS_V1, MappingLeaseAbiErrorV1,
    MappingLeaseBindRequestV1, MappingLeaseRangeV1, MappingLeaseReceiptV1,
    validate_mapping_lease_request_v1,
};

const MAPPING_LEASE_REQUEST_BYTES_MAX: usize = core::mem::size_of::<MappingLeaseBindRequestV1>()
    + MAPPING_LEASE_MAX_RANGES_V1 * core::mem::size_of::<MappingLeaseRangeV1>();

fn mapping_lease_errno(error: crate::memory::mapping_lease::MappingLeaseKernelError) -> isize {
    use crate::memory::mapping_lease::MappingLeaseKernelError;
    match error {
        MappingLeaseKernelError::Invalid => abi::errno::EINVAL,
        MappingLeaseKernelError::Fault => abi::errno::EFAULT,
        MappingLeaseKernelError::PermissionDenied => abi::errno::EACCES,
        MappingLeaseKernelError::IncarnationMismatch => abi::errno::EAGAIN,
        MappingLeaseKernelError::Busy => abi::errno::EBUSY,
        MappingLeaseKernelError::SpanCapacity(_) | MappingLeaseKernelError::NoMemory => {
            abi::errno::ENOMEM
        }
        MappingLeaseKernelError::RangeExhausted => abi::errno::ERANGE,
    }
}

fn mapping_lease_read_request(
    request_ptr: u64,
    request_len: usize,
) -> Result<
    (
        MappingLeaseBindRequestV1,
        [MappingLeaseRangeV1; MAPPING_LEASE_MAX_RANGES_V1],
        usize,
    ),
    isize,
> {
    if request_len < core::mem::size_of::<MappingLeaseBindRequestV1>()
        || request_len > MAPPING_LEASE_REQUEST_BYTES_MAX
    {
        return Err(-abi::errno::EINVAL);
    }
    if request_ptr == 0 {
        return Err(-abi::errno::EFAULT);
    }
    let mut bytes = [0u8; MAPPING_LEASE_REQUEST_BYTES_MAX];
    // Read before any lease or custody (`copy_unlocked_from_user`).
    copy_unlocked_from_user(request_ptr, &mut bytes[..request_len])
        .map_err(|_| -abi::errno::EFAULT)?;
    let request =
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<MappingLeaseBindRequestV1>()) };
    let range_count = usize::try_from(request.range_count).map_err(|_| -abi::errno::EINVAL)?;
    if range_count == 0 || range_count > MAPPING_LEASE_MAX_RANGES_V1 {
        return Err(-abi::errno::EINVAL);
    }
    let expected_len = core::mem::size_of::<MappingLeaseBindRequestV1>()
        .checked_add(
            range_count
                .checked_mul(core::mem::size_of::<MappingLeaseRangeV1>())
                .ok_or(-abi::errno::EINVAL)?,
        )
        .ok_or(-abi::errno::EINVAL)?;
    if request_len != expected_len {
        return Err(-abi::errno::EINVAL);
    }
    let mut ranges = [MappingLeaseRangeV1::default(); MAPPING_LEASE_MAX_RANGES_V1];
    let range_base = unsafe {
        bytes
            .as_ptr()
            .add(core::mem::size_of::<MappingLeaseBindRequestV1>())
    };
    for (index, range) in ranges.iter_mut().take(range_count).enumerate() {
        *range = unsafe {
            core::ptr::read_unaligned(
                range_base
                    .add(index * core::mem::size_of::<MappingLeaseRangeV1>())
                    .cast::<MappingLeaseRangeV1>(),
            )
        };
    }
    validate_mapping_lease_request_v1(&request, &ranges[..range_count])
        .map_err(|error| -mapping_lease_abi_errno(error))?;
    Ok((request, ranges, range_count))
}

fn mapping_lease_abi_errno(error: MappingLeaseAbiErrorV1) -> isize {
    match error {
        MappingLeaseAbiErrorV1::RangeOverflow | MappingLeaseAbiErrorV1::PhysicalSpanOverflow => {
            abi::errno::ERANGE
        }
        _ => abi::errno::EINVAL,
    }
}

pub(crate) fn sys_exo_mapping_lease_bind(
    request_ptr: u64,
    request_len: u64,
    receipt_ptr: u64,
    receipt_len: u64,
    spans_ptr: u64,
    span_capacity: u64,
) -> isize {
    if receipt_len != core::mem::size_of::<MappingLeaseReceiptV1>() as u64
        || span_capacity > MAPPING_LEASE_MAX_SPANS_V1 as u64
    {
        return -abi::errno::EINVAL;
    }
    let Ok(request_len) = usize::try_from(request_len) else {
        return -abi::errno::EINVAL;
    };
    let Ok(span_capacity) = usize::try_from(span_capacity) else {
        return -abi::errno::EINVAL;
    };
    if receipt_ptr == 0 || (span_capacity != 0 && spans_ptr == 0) {
        return -abi::errno::EFAULT;
    }
    let (request, ranges, range_count) = match mapping_lease_read_request(request_ptr, request_len)
    {
        Ok(value) => value,
        Err(error) => return error,
    };
    let mut output = match crate::arch::aarch64::usermode::copy::prepare_mapping_lease_output(
        receipt_ptr,
        spans_ptr,
        span_capacity,
    ) {
        Ok(output) => output,
        Err(error) => return -mapping_lease_errno(error),
    };
    match output.bind_and_publish(request, &ranges[..range_count]) {
        Ok(()) => 0,
        Err(error) => -mapping_lease_errno(error),
    }
}

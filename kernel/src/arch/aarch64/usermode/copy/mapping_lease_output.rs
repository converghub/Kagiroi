//! Sys605's two outputs share one current-address-space custody and bind transaction.

use super::{
    MappingLeaseKernelError, MappingLeasePageObservation, current_pid,
    observe_user_mapping_for_lease,
};
use super::{UserCopyAddressCustodyV1, prefault_user_write_range, untag_user_addr};
use abi::mapping_lease::{
    MAPPING_LEASE_MAX_SPANS_V1, MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_VERSION_V1,
    MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1, validate_mapping_lease_request_v1,
};

#[must_use = "both outputs must retain one custody through bind, copyout and rollback"]
pub(crate) struct PreparedMappingLeaseOutputV1 {
    custody: UserCopyAddressCustodyV1,
    spans_start: u64,
    span_capacity: usize,
}

pub(crate) fn prepare_mapping_lease_output(
    receipt_start: u64,
    spans_start: u64,
    span_capacity: usize,
) -> Result<PreparedMappingLeaseOutputV1, MappingLeaseKernelError> {
    if span_capacity > MAPPING_LEASE_MAX_SPANS_V1 {
        return Err(MappingLeaseKernelError::Invalid);
    }
    let receipt_start = untag_user_addr(receipt_start);
    let spans_start = untag_user_addr(spans_start);
    let receipt_len = core::mem::size_of::<MappingLeaseReceiptV1>();
    let spans_len = span_capacity
        .checked_mul(core::mem::size_of::<MappingLeasePhysicalSpanV1>())
        .ok_or(MappingLeaseKernelError::RangeExhausted)?;
    let receipt_end = receipt_start
        .checked_add(receipt_len as u64)
        .ok_or(MappingLeaseKernelError::Fault)?;
    let spans_end = spans_start
        .checked_add(spans_len as u64)
        .ok_or(MappingLeaseKernelError::Fault)?;
    if spans_len != 0 && receipt_start < spans_end && spans_start < receipt_end {
        // Tagged aliases must not overwrite one output with the other.
        return Err(MappingLeaseKernelError::Invalid);
    }
    let pid = current_pid().ok_or(MappingLeaseKernelError::Fault)?;
    prefault_user_write_range(receipt_start, receipt_len)
        .map_err(|_| MappingLeaseKernelError::Fault)?;
    if spans_len != 0 {
        prefault_user_write_range(spans_start, spans_len)
            .map_err(|_| MappingLeaseKernelError::Fault)?;
    }
    let ranges = [(receipt_start, receipt_len), (spans_start, spans_len)];
    let count = if spans_len == 0 { 1 } else { 2 };
    let custody = UserCopyAddressCustodyV1::capture(pid, &ranges[..count], true)
        .map_err(|_| MappingLeaseKernelError::Fault)?;
    Ok(PreparedMappingLeaseOutputV1 {
        custody,
        spans_start,
        span_capacity,
    })
}

impl PreparedMappingLeaseOutputV1 {
    pub(crate) fn bind_and_publish(
        &mut self,
        request: MappingLeaseBindRequestV1,
        ranges: &[MappingLeaseRangeV1],
    ) -> Result<(), MappingLeaseKernelError> {
        let page_count = validate_mapping_lease_request_v1(&request, ranges)
            .map_err(|_| MappingLeaseKernelError::Invalid)?;
        if !self.custody.revalidate() {
            return Err(MappingLeaseKernelError::Fault);
        }
        // Borrow the guard separately from its pinned output witnesses. The
        // callback never calls generic usercopy and cannot recursively lock it.
        let UserCopyAddressCustodyV1 {
            pinned_tables,
            _mapping,
            _user_access,
            pid,
            root,
            address_space_incarnation,
            address_revision,
            start,
            ..
        } = &mut self.custody;
        let result = _mapping.bind_and_publish(
            *pid,
            request,
            ranges,
            self.span_capacity,
            |root, va| {
                let (physical, actual_perms) = observe_user_mapping_for_lease(root, va)?;
                Some(MappingLeasePageObservation {
                    physical_base: physical & !(MAPPING_LEASE_PAGE_SIZE_V1 - 1),
                    actual_perms,
                })
            },
            |receipt, spans| {
                if super::ttbr_base(unsafe { super::read_ttbr0() }) != *root
                    || !pinned_tables.revalidate()
                    || !_user_access.matches_exact(
                        *pid,
                        *root,
                        *address_space_incarnation,
                        *address_revision,
                    )
                    || spans.len() > self.span_capacity
                {
                    return Err(());
                }
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        spans.as_ptr().cast::<u8>(),
                        core::mem::size_of_val(spans),
                    )
                };
                super::output::copy_bytes_to_pinned_user_root(*root, self.spans_start, bytes)?;
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        (receipt as *const MappingLeaseReceiptV1).cast::<u8>(),
                        core::mem::size_of::<MappingLeaseReceiptV1>(),
                    )
                };
                super::output::copy_bytes_to_pinned_user_root(*root, *start, bytes)
            },
        );
        if let Err(MappingLeaseKernelError::SpanCapacity(required)) = result {
            let receipt = MappingLeaseReceiptV1 {
                version: MAPPING_LEASE_VERSION_V1,
                size: core::mem::size_of::<MappingLeaseReceiptV1>() as u16,
                flags: 0,
                lease_id: 0,
                client_request_id: request.client_request_id,
                address_space_incarnation: self.custody.address_space_incarnation,
                mapping_epoch: 0,
                range_count: request.range_count,
                page_count,
                span_count: 0,
                required_span_count: required,
                reserved0: 0,
                receipt_digest: Default::default(),
            };
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&receipt as *const MappingLeaseReceiptV1).cast::<u8>(),
                    core::mem::size_of::<MappingLeaseReceiptV1>(),
                )
            };
            self.custody
                .copy_to_user(bytes)
                .map_err(|_| MappingLeaseKernelError::Fault)?;
        }
        result
    }
}

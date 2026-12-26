use core::mem::size_of;

use super::{
    MAPPING_LEASE_INVALIDATION_ADDRESS_SPACE_REPLACED,
    MAPPING_LEASE_INVALIDATION_KERNEL_INVARIANT_FAILURE, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
    MAPPING_LEASE_MAX_PAGES_V1, MAPPING_LEASE_MAX_RANGES_V1, MAPPING_LEASE_MAX_SPANS_V1,
    MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_PERMS_V1, MAPPING_LEASE_VERSION_V1,
    MappingLeaseAbiErrorV1, MappingLeaseBindRequestV1, MappingLeaseBoundV1,
    MappingLeaseInvalidatedV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1,
};

pub fn validate_mapping_lease_request_v1(
    request: &MappingLeaseBindRequestV1,
    ranges: &[MappingLeaseRangeV1],
) -> Result<u32, MappingLeaseAbiErrorV1> {
    if request.version != MAPPING_LEASE_VERSION_V1 {
        return Err(MappingLeaseAbiErrorV1::UnsupportedVersion);
    }
    if usize::from(request.header_len) != size_of::<MappingLeaseBindRequestV1>() {
        return Err(MappingLeaseAbiErrorV1::InvalidHeaderLength);
    }
    if request.flags != 0 {
        return Err(MappingLeaseAbiErrorV1::UnknownFlags);
    }
    if request.reserved0 != 0 {
        return Err(MappingLeaseAbiErrorV1::NonZeroReserved);
    }
    if request.range_count == 0 || ranges.is_empty() {
        return Err(MappingLeaseAbiErrorV1::EmptyRanges);
    }
    if ranges.len() > MAPPING_LEASE_MAX_RANGES_V1 {
        return Err(MappingLeaseAbiErrorV1::TooManyRanges);
    }
    if usize::try_from(request.range_count).ok() != Some(ranges.len()) {
        return Err(MappingLeaseAbiErrorV1::RangeCountMismatch);
    }
    if request.client_request_id == 0 {
        return Err(MappingLeaseAbiErrorV1::ZeroClientRequestId);
    }

    let mut page_count = 0u64;
    let mut previous_start = 0u64;
    let mut previous_end = 0u64;
    for (index, range) in ranges.iter().enumerate() {
        if range.reserved0 != 0 {
            return Err(MappingLeaseAbiErrorV1::NonZeroReserved);
        }
        if range.start_va % MAPPING_LEASE_PAGE_SIZE_V1 != 0
            || range.byte_len % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        {
            return Err(MappingLeaseAbiErrorV1::MisalignedRange);
        }
        if range.byte_len == 0 {
            return Err(MappingLeaseAbiErrorV1::EmptyRange);
        }
        if range.required_perms & !MAPPING_LEASE_PERMS_V1 != 0 {
            return Err(MappingLeaseAbiErrorV1::UnknownPermissions);
        }
        let end = range
            .start_va
            .checked_add(range.byte_len)
            .ok_or(MappingLeaseAbiErrorV1::RangeOverflow)?;
        if index != 0 {
            if range.start_va < previous_start {
                return Err(MappingLeaseAbiErrorV1::OutOfOrderRanges);
            }
            if range.start_va < previous_end {
                return Err(MappingLeaseAbiErrorV1::OverlappingRanges);
            }
        }
        page_count = page_count
            .checked_add(range.byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
            .ok_or(MappingLeaseAbiErrorV1::TooManyPages)?;
        if page_count > u64::from(MAPPING_LEASE_MAX_PAGES_V1) {
            return Err(MappingLeaseAbiErrorV1::TooManyPages);
        }
        previous_start = range.start_va;
        previous_end = end;
    }

    u32::try_from(page_count).map_err(|_| MappingLeaseAbiErrorV1::TooManyPages)
}

pub(super) fn validate_mapping_lease_receipt_shape_v1(
    request: &MappingLeaseBindRequestV1,
    ranges: &[MappingLeaseRangeV1],
    receipt: &MappingLeaseReceiptV1,
    spans: &[MappingLeasePhysicalSpanV1],
    require_digest: bool,
) -> Result<(), MappingLeaseAbiErrorV1> {
    let expected_page_count = validate_mapping_lease_request_v1(request, ranges)?;
    if receipt.version != MAPPING_LEASE_VERSION_V1 {
        return Err(MappingLeaseAbiErrorV1::UnsupportedVersion);
    }
    if usize::from(receipt.size) != size_of::<MappingLeaseReceiptV1>() {
        return Err(MappingLeaseAbiErrorV1::InvalidReceiptSize);
    }
    if receipt.flags != 0 {
        return Err(MappingLeaseAbiErrorV1::UnknownFlags);
    }
    if receipt.reserved0 != 0 {
        return Err(MappingLeaseAbiErrorV1::NonZeroReserved);
    }
    if receipt.lease_id == 0
        || receipt.client_request_id == 0
        || receipt.address_space_incarnation == 0
        || receipt.mapping_epoch == 0
    {
        return Err(MappingLeaseAbiErrorV1::ZeroAuthorityIdentity);
    }
    if receipt.client_request_id != request.client_request_id
        || (request.expected_address_space_incarnation != 0
            && receipt.address_space_incarnation != request.expected_address_space_incarnation)
    {
        return Err(MappingLeaseAbiErrorV1::AuthorityIdentityMismatch);
    }
    if receipt.range_count != request.range_count || receipt.page_count != expected_page_count {
        return Err(MappingLeaseAbiErrorV1::ReceiptCountMismatch);
    }
    if spans.is_empty()
        || spans.len() > MAPPING_LEASE_MAX_SPANS_V1
        || usize::try_from(receipt.span_count).ok() != Some(spans.len())
        || receipt.required_span_count != receipt.span_count
    {
        return Err(MappingLeaseAbiErrorV1::SpanCountMismatch);
    }
    if require_digest && receipt.receipt_digest.is_zero() {
        return Err(MappingLeaseAbiErrorV1::ZeroReceiptDigest);
    }

    let mut current_range = 0usize;
    let mut next_page = 0u32;
    let mut covered_pages = 0u32;
    for span in spans {
        let range_index = usize::try_from(span.range_index)
            .map_err(|_| MappingLeaseAbiErrorV1::InvalidSpanRange)?;
        if range_index >= ranges.len() {
            return Err(MappingLeaseAbiErrorV1::InvalidSpanRange);
        }
        if range_index < current_range {
            return Err(MappingLeaseAbiErrorV1::InvalidSpanOrder);
        }
        while current_range < range_index {
            let range_pages =
                u32::try_from(ranges[current_range].byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
                    .map_err(|_| MappingLeaseAbiErrorV1::TooManyPages)?;
            if next_page != range_pages {
                return Err(MappingLeaseAbiErrorV1::InvalidSpanCoverage);
            }
            current_range += 1;
            next_page = 0;
        }
        if span.first_page_index != next_page {
            return Err(MappingLeaseAbiErrorV1::InvalidSpanCoverage);
        }
        if span.physical_base % MAPPING_LEASE_PAGE_SIZE_V1 != 0 {
            return Err(MappingLeaseAbiErrorV1::MisalignedPhysicalSpan);
        }
        if span.page_count == 0 {
            return Err(MappingLeaseAbiErrorV1::EmptyPhysicalSpan);
        }
        if span.actual_perms & !MAPPING_LEASE_PERMS_V1 != 0 {
            return Err(MappingLeaseAbiErrorV1::UnknownPermissions);
        }
        if span.actual_perms & ranges[current_range].required_perms
            != ranges[current_range].required_perms
        {
            return Err(MappingLeaseAbiErrorV1::InsufficientActualPermissions);
        }
        let span_bytes = u64::from(span.page_count)
            .checked_mul(MAPPING_LEASE_PAGE_SIZE_V1)
            .ok_or(MappingLeaseAbiErrorV1::PhysicalSpanOverflow)?;
        span.physical_base
            .checked_add(span_bytes)
            .ok_or(MappingLeaseAbiErrorV1::PhysicalSpanOverflow)?;
        next_page = next_page
            .checked_add(span.page_count)
            .ok_or(MappingLeaseAbiErrorV1::InvalidSpanCoverage)?;
        let range_pages =
            u32::try_from(ranges[current_range].byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
                .map_err(|_| MappingLeaseAbiErrorV1::TooManyPages)?;
        if next_page > range_pages {
            return Err(MappingLeaseAbiErrorV1::InvalidSpanCoverage);
        }
        covered_pages = covered_pages
            .checked_add(span.page_count)
            .ok_or(MappingLeaseAbiErrorV1::InvalidSpanCoverage)?;
    }
    while current_range < ranges.len() {
        let range_pages =
            u32::try_from(ranges[current_range].byte_len / MAPPING_LEASE_PAGE_SIZE_V1)
                .map_err(|_| MappingLeaseAbiErrorV1::TooManyPages)?;
        if next_page != range_pages {
            return Err(MappingLeaseAbiErrorV1::InvalidSpanCoverage);
        }
        current_range += 1;
        next_page = 0;
    }
    if covered_pages != receipt.page_count {
        return Err(MappingLeaseAbiErrorV1::InvalidSpanCoverage);
    }
    Ok(())
}

pub fn validate_mapping_lease_receipt_v1(
    request: &MappingLeaseBindRequestV1,
    ranges: &[MappingLeaseRangeV1],
    receipt: &MappingLeaseReceiptV1,
    spans: &[MappingLeasePhysicalSpanV1],
) -> Result<(), MappingLeaseAbiErrorV1> {
    validate_mapping_lease_receipt_shape_v1(request, ranges, receipt, spans, true)?;
    let expected = super::digest::mapping_lease_receipt_digest_v1(request, ranges, receipt, spans)?;
    if expected != receipt.receipt_digest {
        return Err(MappingLeaseAbiErrorV1::ReceiptDigestMismatch);
    }
    Ok(())
}

pub fn validate_mapping_lease_bound_v1(
    event: &MappingLeaseBoundV1,
) -> Result<(), MappingLeaseAbiErrorV1> {
    if event.version != MAPPING_LEASE_VERSION_V1 {
        return Err(MappingLeaseAbiErrorV1::UnsupportedVersion);
    }
    if usize::from(event.size) != size_of::<MappingLeaseBoundV1>() {
        return Err(MappingLeaseAbiErrorV1::InvalidEventSize);
    }
    if event.flags != 0 {
        return Err(MappingLeaseAbiErrorV1::UnknownFlags);
    }
    if event.lease_id == 0 || event.address_space_incarnation == 0 || event.mapping_epoch == 0 {
        return Err(MappingLeaseAbiErrorV1::ZeroAuthorityIdentity);
    }
    let range_count = usize::try_from(event.range_count)
        .map_err(|_| MappingLeaseAbiErrorV1::ReceiptCountMismatch)?;
    let span_count = usize::try_from(event.span_count)
        .map_err(|_| MappingLeaseAbiErrorV1::ReceiptCountMismatch)?;
    if range_count == 0
        || range_count > MAPPING_LEASE_MAX_RANGES_V1
        || span_count == 0
        || span_count > MAPPING_LEASE_MAX_SPANS_V1
    {
        return Err(MappingLeaseAbiErrorV1::ReceiptCountMismatch);
    }
    if event.receipt_digest.is_zero() {
        return Err(MappingLeaseAbiErrorV1::ZeroReceiptDigest);
    }
    Ok(())
}

pub fn validate_mapping_lease_invalidated_v1(
    event: &MappingLeaseInvalidatedV1,
) -> Result<(), MappingLeaseAbiErrorV1> {
    if event.version != MAPPING_LEASE_VERSION_V1 {
        return Err(MappingLeaseAbiErrorV1::UnsupportedVersion);
    }
    if usize::from(event.size) != size_of::<MappingLeaseInvalidatedV1>() {
        return Err(MappingLeaseAbiErrorV1::InvalidEventSize);
    }
    if event.flags != 0 {
        return Err(MappingLeaseAbiErrorV1::UnknownFlags);
    }
    if event.reserved0 != 0 {
        return Err(MappingLeaseAbiErrorV1::NonZeroReserved);
    }
    if event.lease_id == 0 || event.address_space_incarnation == 0 || event.mapping_epoch == 0 {
        return Err(MappingLeaseAbiErrorV1::ZeroAuthorityIdentity);
    }
    if !matches!(
        event.reason,
        MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN
            | MAPPING_LEASE_INVALIDATION_ADDRESS_SPACE_REPLACED
            | MAPPING_LEASE_INVALIDATION_KERNEL_INVARIANT_FAILURE
    ) {
        return Err(MappingLeaseAbiErrorV1::UnknownInvalidationReason);
    }
    if event.receipt_digest.is_zero() {
        return Err(MappingLeaseAbiErrorV1::ZeroReceiptDigest);
    }
    Ok(())
}

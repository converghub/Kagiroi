use core::mem::size_of;

use crate::proof::Digest256;

use super::*;

fn fixture() -> (
    MappingLeaseBindRequestV1,
    [MappingLeaseRangeV1; 2],
    MappingLeaseReceiptV1,
    [MappingLeasePhysicalSpanV1; 2],
) {
    let request = MappingLeaseBindRequestV1 {
        version: MAPPING_LEASE_VERSION_V1,
        header_len: size_of::<MappingLeaseBindRequestV1>() as u16,
        flags: 0,
        range_count: 2,
        reserved0: 0,
        client_request_id: 0x1122_3344_5566_7788,
        expected_address_space_incarnation: 0,
    };
    let ranges = [
        MappingLeaseRangeV1 {
            start_va: 0x1000,
            byte_len: 0x2000,
            required_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
            reserved0: 0,
        },
        MappingLeaseRangeV1 {
            start_va: 0x8000,
            byte_len: 0x1000,
            required_perms: MAPPING_LEASE_PERM_READ,
            reserved0: 0,
        },
    ];
    let receipt = MappingLeaseReceiptV1 {
        version: MAPPING_LEASE_VERSION_V1,
        size: size_of::<MappingLeaseReceiptV1>() as u16,
        flags: 0,
        lease_id: 0x10,
        client_request_id: request.client_request_id,
        address_space_incarnation: 0x20,
        mapping_epoch: 0x30,
        range_count: 2,
        page_count: 3,
        span_count: 2,
        required_span_count: 2,
        reserved0: 0,
        receipt_digest: Digest256::zero(),
    };
    let spans = [
        MappingLeasePhysicalSpanV1 {
            range_index: 0,
            first_page_index: 0,
            physical_base: 0x10_0000,
            page_count: 2,
            actual_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        },
        MappingLeasePhysicalSpanV1 {
            range_index: 1,
            first_page_index: 0,
            physical_base: 0x20_0000,
            page_count: 1,
            actual_perms: MAPPING_LEASE_PERM_READ,
        },
    ];
    (request, ranges, receipt, spans)
}

#[test]
fn bounded_request_validation_rejects_limit_overflow() {
    let (mut request, _, _, _) = fixture();
    request.range_count = 1;
    let ranges = [MappingLeaseRangeV1 {
        start_va: 0x1000,
        byte_len: (u64::from(MAPPING_LEASE_MAX_PAGES_V1) + 1) * MAPPING_LEASE_PAGE_SIZE_V1,
        required_perms: MAPPING_LEASE_PERM_READ,
        reserved0: 0,
    }];
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::TooManyPages)
    );

    let too_many_ranges = [MappingLeaseRangeV1::default(); MAPPING_LEASE_MAX_RANGES_V1 + 1];
    request.range_count = too_many_ranges.len() as u32;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &too_many_ranges),
        Err(MappingLeaseAbiErrorV1::TooManyRanges)
    );
}

#[test]
fn request_validation_rejects_unknown_and_reserved_fields() {
    let (mut request, mut ranges, _, _) = fixture();
    request.flags = 1;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::UnknownFlags)
    );
    request.flags = 0;
    ranges[0].reserved0 = 1;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::NonZeroReserved)
    );
    ranges[0].reserved0 = 0;
    ranges[0].required_perms = 1 << 31;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::UnknownPermissions)
    );
}

#[test]
fn request_validation_rejects_overlap_and_overflow() {
    let (request, mut ranges, _, _) = fixture();
    ranges[1].start_va = 0x2000;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::OverlappingRanges)
    );
    ranges[1].start_va = u64::MAX & !(MAPPING_LEASE_PAGE_SIZE_V1 - 1);
    ranges[1].byte_len = MAPPING_LEASE_PAGE_SIZE_V1;
    assert_eq!(
        validate_mapping_lease_request_v1(&request, &ranges),
        Err(MappingLeaseAbiErrorV1::RangeOverflow)
    );
}

#[test]
fn canonical_receipt_digest_is_stable_and_validated() {
    let (request, ranges, mut receipt, spans) = fixture();
    receipt.receipt_digest =
        mapping_lease_receipt_digest_v1(&request, &ranges, &receipt, &spans).unwrap();
    assert_eq!(
        receipt.receipt_digest,
        Digest256::from_bytes([
            0x03, 0xc7, 0x42, 0xa6, 0x9c, 0xa8, 0xb5, 0x29, 0x5e, 0xa6, 0x01, 0xb7, 0xbf, 0xa8,
            0x83, 0xc0, 0x26, 0xbe, 0x01, 0xf3, 0xe6, 0x33, 0x0c, 0xc5, 0x40, 0x65, 0x98, 0x5b,
            0xbd, 0x0c, 0x0e, 0x1c,
        ])
    );
    assert_eq!(
        validate_mapping_lease_receipt_v1(&request, &ranges, &receipt, &spans),
        Ok(())
    );
}

#[test]
fn receipt_digest_covers_ordered_physical_spans() {
    let (request, ranges, mut receipt, mut spans) = fixture();
    receipt.receipt_digest =
        mapping_lease_receipt_digest_v1(&request, &ranges, &receipt, &spans).unwrap();
    spans[1].physical_base += MAPPING_LEASE_PAGE_SIZE_V1;
    assert_eq!(
        validate_mapping_lease_receipt_v1(&request, &ranges, &receipt, &spans),
        Err(MappingLeaseAbiErrorV1::ReceiptDigestMismatch)
    );
}

#[test]
fn bound_event_reserves_receipt_digest_for_m1_authority_binding() {
    let (request, ranges, mut receipt, spans) = fixture();
    receipt.receipt_digest =
        mapping_lease_receipt_digest_v1(&request, &ranges, &receipt, &spans).unwrap();
    let event = MappingLeaseBoundV1 {
        version: MAPPING_LEASE_VERSION_V1,
        size: size_of::<MappingLeaseBoundV1>() as u16,
        flags: 0,
        lease_id: receipt.lease_id,
        address_space_incarnation: receipt.address_space_incarnation,
        mapping_epoch: receipt.mapping_epoch,
        range_count: receipt.range_count,
        span_count: receipt.span_count,
        receipt_digest: receipt.receipt_digest,
    };
    assert_eq!(validate_mapping_lease_bound_v1(&event), Ok(()));
    assert_eq!(event.receipt_digest, receipt.receipt_digest);
    assert!(!event.receipt_digest.is_zero());

    let mut invalidated = MappingLeaseInvalidatedV1 {
        version: MAPPING_LEASE_VERSION_V1,
        size: size_of::<MappingLeaseInvalidatedV1>() as u16,
        flags: 0,
        lease_id: event.lease_id,
        address_space_incarnation: event.address_space_incarnation,
        mapping_epoch: event.mapping_epoch,
        reason: MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
        reserved0: 0,
        receipt_digest: event.receipt_digest,
    };
    assert_eq!(validate_mapping_lease_invalidated_v1(&invalidated), Ok(()));
    invalidated.reason = u32::MAX;
    assert_eq!(
        validate_mapping_lease_invalidated_v1(&invalidated),
        Err(MappingLeaseAbiErrorV1::UnknownInvalidationReason)
    );
}

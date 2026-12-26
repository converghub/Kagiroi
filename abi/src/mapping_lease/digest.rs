use sha2::{Digest, Sha256};

use crate::proof::Digest256;

use super::validation::validate_mapping_lease_receipt_shape_v1;
use super::{
    MAPPING_LEASE_RECEIPT_DIGEST_DOMAIN_V1, MappingLeaseAbiErrorV1, MappingLeaseBindRequestV1,
    MappingLeasePhysicalSpanV1, MappingLeaseRangeV1, MappingLeaseReceiptV1,
};

fn digest_u16(hasher: &mut Sha256, value: u16) {
    hasher.update(value.to_le_bytes());
}

fn digest_u32(hasher: &mut Sha256, value: u32) {
    hasher.update(value.to_le_bytes());
}

fn digest_u64(hasher: &mut Sha256, value: u64) {
    hasher.update(value.to_le_bytes());
}

/// Computes the canonical receipt digest without hashing native struct padding.
/// The `receipt_digest` field is represented by exactly 32 zero bytes under
/// this versioned domain.
pub fn mapping_lease_receipt_digest_v1(
    request: &MappingLeaseBindRequestV1,
    ranges: &[MappingLeaseRangeV1],
    receipt: &MappingLeaseReceiptV1,
    spans: &[MappingLeasePhysicalSpanV1],
) -> Result<Digest256, MappingLeaseAbiErrorV1> {
    validate_mapping_lease_receipt_shape_v1(request, ranges, receipt, spans, false)?;

    let mut hasher = Sha256::new();
    hasher.update(MAPPING_LEASE_RECEIPT_DIGEST_DOMAIN_V1);
    digest_u16(&mut hasher, request.version);
    digest_u16(&mut hasher, request.header_len);
    digest_u32(&mut hasher, request.flags);
    digest_u32(&mut hasher, request.range_count);
    digest_u32(&mut hasher, request.reserved0);
    digest_u64(&mut hasher, request.client_request_id);
    digest_u64(&mut hasher, request.expected_address_space_incarnation);
    for range in ranges {
        digest_u64(&mut hasher, range.start_va);
        digest_u64(&mut hasher, range.byte_len);
        digest_u32(&mut hasher, range.required_perms);
        digest_u32(&mut hasher, range.reserved0);
    }
    digest_u16(&mut hasher, receipt.version);
    digest_u16(&mut hasher, receipt.size);
    digest_u32(&mut hasher, receipt.flags);
    digest_u64(&mut hasher, receipt.lease_id);
    digest_u64(&mut hasher, receipt.client_request_id);
    digest_u64(&mut hasher, receipt.address_space_incarnation);
    digest_u64(&mut hasher, receipt.mapping_epoch);
    digest_u32(&mut hasher, receipt.range_count);
    digest_u32(&mut hasher, receipt.page_count);
    digest_u32(&mut hasher, receipt.span_count);
    digest_u32(&mut hasher, receipt.required_span_count);
    digest_u64(&mut hasher, receipt.reserved0);
    hasher.update([0u8; 32]);
    for span in spans {
        digest_u32(&mut hasher, span.range_index);
        digest_u32(&mut hasher, span.first_page_index);
        digest_u64(&mut hasher, span.physical_base);
        digest_u32(&mut hasher, span.page_count);
        digest_u32(&mut hasher, span.actual_perms);
    }
    Ok(Digest256::from_bytes(hasher.finalize().into()))
}

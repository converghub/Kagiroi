extern crate alloc;

use alloc::vec::Vec;
use core::mem::size_of;

use abi::mapping_lease::{
    MAPPING_LEASE_MAX_RANGES_V1, MAPPING_LEASE_VERSION_V1, MappingLeaseAbiErrorV1,
    MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1, validate_mapping_lease_receipt_v1, validate_mapping_lease_request_v1,
};
use sha2::{Digest, Sha256};

const REQUEST_WIRE_BYTES_MAX: usize = size_of::<MappingLeaseBindRequestV1>()
    + MAPPING_LEASE_MAX_RANGES_V1 * size_of::<MappingLeaseRangeV1>();

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappingLeaseBindingV1 {
    pub request: MappingLeaseBindRequestV1,
    pub ranges: Vec<MappingLeaseRangeV1>,
    pub receipt: MappingLeaseReceiptV1,
    pub spans: Vec<MappingLeasePhysicalSpanV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingLeaseClientErrorV1 {
    FeatureUnavailable,
    InvalidRequest(MappingLeaseAbiErrorV1),
    AllocationFailed,
    SyscallFailed(isize),
    InvalidReceipt(MappingLeaseAbiErrorV1),
}

pub fn mapping_lease_spans_digest_v1(spans: &[MappingLeasePhysicalSpanV1]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.mapping_lease.spans.v1\0");
    hasher.update((spans.len() as u64).to_le_bytes());
    for span in spans {
        hasher.update(span.range_index.to_le_bytes());
        hasher.update(span.first_page_index.to_le_bytes());
        hasher.update(span.physical_base.to_le_bytes());
        hasher.update(span.page_count.to_le_bytes());
        hasher.update(span.actual_perms.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest);
    bytes
}

pub fn bind_current_address_space_v1(
    boot_info: &crate::bootinfo::BootInfo,
    client_request_id: u64,
    expected_address_space_incarnation: u64,
    ranges: &[MappingLeaseRangeV1],
) -> Result<MappingLeaseBindingV1, MappingLeaseClientErrorV1> {
    let feature_available =
        boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_PINNED_MAPPING_LEASE_V1);
    bind_current_address_space_v1_with(
        feature_available,
        client_request_id,
        expected_address_space_incarnation,
        ranges,
        |request_ptr, request_len, receipt_ptr, receipt_len, spans_ptr, span_capacity| unsafe {
            super::raw_syscall6(
                abi::syscall::SYS_EXO_MAPPING_LEASE_BIND,
                request_ptr,
                request_len,
                receipt_ptr,
                receipt_len,
                spans_ptr,
                span_capacity,
            )
        },
    )
}

fn bind_current_address_space_v1_with<F>(
    feature_available: bool,
    client_request_id: u64,
    expected_address_space_incarnation: u64,
    ranges: &[MappingLeaseRangeV1],
    mut syscall: F,
) -> Result<MappingLeaseBindingV1, MappingLeaseClientErrorV1>
where
    F: FnMut(usize, usize, usize, usize, usize, usize) -> isize,
{
    if !feature_available {
        return Err(MappingLeaseClientErrorV1::FeatureUnavailable);
    }
    let range_count = u32::try_from(ranges.len()).map_err(|_| {
        MappingLeaseClientErrorV1::InvalidRequest(MappingLeaseAbiErrorV1::TooManyRanges)
    })?;
    let request = MappingLeaseBindRequestV1 {
        version: MAPPING_LEASE_VERSION_V1,
        header_len: size_of::<MappingLeaseBindRequestV1>() as u16,
        flags: 0,
        range_count,
        reserved0: 0,
        client_request_id,
        expected_address_space_incarnation,
    };
    let page_count = validate_mapping_lease_request_v1(&request, ranges)
        .map_err(MappingLeaseClientErrorV1::InvalidRequest)?;
    let request_len = size_of::<MappingLeaseBindRequestV1>()
        .checked_add(
            ranges
                .len()
                .checked_mul(size_of::<MappingLeaseRangeV1>())
                .ok_or(MappingLeaseClientErrorV1::AllocationFailed)?,
        )
        .ok_or(MappingLeaseClientErrorV1::AllocationFailed)?;
    if request_len > REQUEST_WIRE_BYTES_MAX {
        return Err(MappingLeaseClientErrorV1::InvalidRequest(
            MappingLeaseAbiErrorV1::TooManyRanges,
        ));
    }
    let mut request_wire = [0u8; REQUEST_WIRE_BYTES_MAX];
    unsafe {
        core::ptr::copy_nonoverlapping(
            (&request as *const MappingLeaseBindRequestV1).cast::<u8>(),
            request_wire.as_mut_ptr(),
            size_of::<MappingLeaseBindRequestV1>(),
        );
        core::ptr::copy_nonoverlapping(
            ranges.as_ptr().cast::<u8>(),
            request_wire
                .as_mut_ptr()
                .add(size_of::<MappingLeaseBindRequestV1>()),
            ranges.len() * size_of::<MappingLeaseRangeV1>(),
        );
    }

    let span_capacity =
        usize::try_from(page_count).map_err(|_| MappingLeaseClientErrorV1::AllocationFailed)?;
    let mut spans = Vec::new();
    spans
        .try_reserve_exact(span_capacity)
        .map_err(|_| MappingLeaseClientErrorV1::AllocationFailed)?;
    spans.resize(span_capacity, MappingLeasePhysicalSpanV1::default());
    let mut receipt = MappingLeaseReceiptV1::default();
    let ret = syscall(
        request_wire.as_ptr() as usize,
        request_len,
        (&mut receipt as *mut MappingLeaseReceiptV1) as usize,
        size_of::<MappingLeaseReceiptV1>(),
        spans.as_mut_ptr() as usize,
        span_capacity,
    );
    if ret != 0 {
        return Err(MappingLeaseClientErrorV1::SyscallFailed(ret));
    }
    let span_count = usize::try_from(receipt.span_count).map_err(|_| {
        MappingLeaseClientErrorV1::InvalidReceipt(MappingLeaseAbiErrorV1::SpanCountMismatch)
    })?;
    if span_count > spans.len() {
        return Err(MappingLeaseClientErrorV1::InvalidReceipt(
            MappingLeaseAbiErrorV1::SpanCountMismatch,
        ));
    }
    spans.truncate(span_count);
    validate_mapping_lease_receipt_v1(&request, ranges, &receipt, &spans)
        .map_err(MappingLeaseClientErrorV1::InvalidReceipt)?;
    let mut owned_ranges = Vec::new();
    owned_ranges
        .try_reserve_exact(ranges.len())
        .map_err(|_| MappingLeaseClientErrorV1::AllocationFailed)?;
    owned_ranges.extend_from_slice(ranges);
    Ok(MappingLeaseBindingV1 {
        request,
        ranges: owned_ranges,
        receipt,
        spans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::mapping_lease::{
        MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE,
        mapping_lease_receipt_digest_v1,
    };

    fn range(start_va: u64, pages: u64) -> MappingLeaseRangeV1 {
        MappingLeaseRangeV1 {
            start_va,
            byte_len: pages * MAPPING_LEASE_PAGE_SIZE_V1,
            required_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
            reserved0: 0,
        }
    }

    #[test]
    fn unavailable_feature_never_invokes_syscall() {
        let mut called = false;
        let result = bind_current_address_space_v1_with(
            false,
            7,
            0,
            &[range(0x3000_0000, 1)],
            |_, _, _, _, _, _| {
                called = true;
                0
            },
        );
        assert_eq!(result, Err(MappingLeaseClientErrorV1::FeatureUnavailable));
        assert!(!called);
    }

    #[test]
    fn exact_wire_and_kernel_receipt_are_revalidated() {
        let ranges = [range(0x3000_0000, 2), range(0x3000_2000, 1)];
        let binding = bind_current_address_space_v1_with(
            true,
            9,
            0,
            &ranges,
            |request_ptr, request_len, receipt_ptr, receipt_len, spans_ptr, span_capacity| {
                assert_eq!(
                    request_len,
                    size_of::<MappingLeaseBindRequestV1>() + 2 * size_of::<MappingLeaseRangeV1>()
                );
                assert_eq!(receipt_len, size_of::<MappingLeaseReceiptV1>());
                assert_eq!(span_capacity, 3);
                let request = unsafe {
                    core::ptr::read_unaligned(request_ptr as *const MappingLeaseBindRequestV1)
                };
                let wire_ranges = unsafe {
                    core::slice::from_raw_parts(
                        (request_ptr + size_of::<MappingLeaseBindRequestV1>())
                            as *const MappingLeaseRangeV1,
                        2,
                    )
                };
                assert_eq!(wire_ranges, &ranges);
                let output_spans = unsafe {
                    core::slice::from_raw_parts_mut(
                        spans_ptr as *mut MappingLeasePhysicalSpanV1,
                        span_capacity,
                    )
                };
                output_spans[0] = MappingLeasePhysicalSpanV1 {
                    range_index: 0,
                    first_page_index: 0,
                    physical_base: 0x8000_0000,
                    page_count: 2,
                    actual_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
                };
                output_spans[1] = MappingLeasePhysicalSpanV1 {
                    range_index: 1,
                    first_page_index: 0,
                    physical_base: 0x9000_0000,
                    page_count: 1,
                    actual_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
                };
                let mut receipt = MappingLeaseReceiptV1 {
                    version: MAPPING_LEASE_VERSION_V1,
                    size: size_of::<MappingLeaseReceiptV1>() as u16,
                    flags: 0,
                    lease_id: 11,
                    client_request_id: request.client_request_id,
                    address_space_incarnation: 12,
                    mapping_epoch: 13,
                    range_count: 2,
                    page_count: 3,
                    span_count: 2,
                    required_span_count: 2,
                    reserved0: 0,
                    receipt_digest: Default::default(),
                };
                receipt.receipt_digest = mapping_lease_receipt_digest_v1(
                    &request,
                    wire_ranges,
                    &receipt,
                    &output_spans[..2],
                )
                .unwrap();
                unsafe {
                    core::ptr::write(receipt_ptr as *mut MappingLeaseReceiptV1, receipt);
                }
                0
            },
        )
        .unwrap();
        assert_eq!(binding.receipt.lease_id, 11);
        assert_eq!(binding.receipt.mapping_epoch, 13);
        assert_eq!(binding.spans.len(), 2);
    }

    #[test]
    fn malformed_success_receipt_is_rejected() {
        let result = bind_current_address_space_v1_with(
            true,
            17,
            0,
            &[range(0x3000_0000, 1)],
            |_, _, _, _, _, _| 0,
        );
        assert!(matches!(
            result,
            Err(MappingLeaseClientErrorV1::InvalidReceipt(_))
        ));
    }

    #[test]
    fn spans_digest_is_ordered_and_tamper_evident() {
        let spans = [
            MappingLeasePhysicalSpanV1 {
                range_index: 0,
                first_page_index: 0,
                physical_base: 0x8000_0000,
                page_count: 2,
                actual_perms: MAPPING_LEASE_PERM_READ,
            },
            MappingLeasePhysicalSpanV1 {
                range_index: 1,
                first_page_index: 0,
                physical_base: 0x9000_0000,
                page_count: 1,
                actual_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
            },
        ];
        let digest = mapping_lease_spans_digest_v1(&spans);
        let mut changed = spans;
        changed[1].physical_base += MAPPING_LEASE_PAGE_SIZE_V1;
        assert_ne!(mapping_lease_spans_digest_v1(&changed), digest);
        changed = spans;
        changed.swap(0, 1);
        assert_ne!(mapping_lease_spans_digest_v1(&changed), digest);
    }
}

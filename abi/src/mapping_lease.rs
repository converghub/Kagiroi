//! Pinned mapping lease ABI reservation.
//!
//! M0 defines fixed-layout, policy-free wire types and canonical validation.
//! Kernel state, page-table sealing, and KLog2 event publication belong to M1
//! and are deliberately absent while the feature bit remains off.

use core::mem::size_of;

use crate::proof::Digest256;

mod digest;
mod validation;

pub use digest::mapping_lease_receipt_digest_v1;
pub use validation::{
    validate_mapping_lease_bound_v1, validate_mapping_lease_invalidated_v1,
    validate_mapping_lease_receipt_v1, validate_mapping_lease_request_v1,
};

pub const MAPPING_LEASE_VERSION_V1: u16 = 1;
pub const MAPPING_LEASE_PAGE_SIZE_V1: u64 = 4096;
pub const MAPPING_LEASE_MAX_RANGES_V1: usize = 16;
pub const MAPPING_LEASE_MAX_PAGES_V1: u32 = 4096;
pub const MAPPING_LEASE_MAX_SPANS_V1: usize = 4096;

pub const MAPPING_LEASE_PERM_READ: u32 = 1 << 0;
pub const MAPPING_LEASE_PERM_WRITE: u32 = 1 << 1;
pub const MAPPING_LEASE_PERM_EXEC: u32 = 1 << 2;
pub const MAPPING_LEASE_PERMS_V1: u32 =
    MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE | MAPPING_LEASE_PERM_EXEC;

pub const MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN: u32 = 1;
pub const MAPPING_LEASE_INVALIDATION_ADDRESS_SPACE_REPLACED: u32 = 2;
pub const MAPPING_LEASE_INVALIDATION_KERNEL_INVARIANT_FAILURE: u32 = 3;

/// Canonical digest domain. The terminating NUL is part of the domain.
pub const MAPPING_LEASE_RECEIPT_DIGEST_DOMAIN_V1: &[u8] = b"kagiroi.mapping_lease.receipt.v1\0";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeaseBindRequestV1 {
    pub version: u16,
    pub header_len: u16,
    /// V1 accepts zero only.
    pub flags: u32,
    pub range_count: u32,
    pub reserved0: u32,
    /// Nonzero caller-selected idempotency key, scoped to one address space.
    pub client_request_id: u64,
    /// Zero for the first bind; nonzero requires exact lifetime identity.
    pub expected_address_space_incarnation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeaseRangeV1 {
    pub start_va: u64,
    pub byte_len: u64,
    pub required_perms: u32,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeaseReceiptV1 {
    pub version: u16,
    pub size: u16,
    /// V1 accepts zero only.
    pub flags: u32,
    pub lease_id: u64,
    pub client_request_id: u64,
    pub address_space_incarnation: u64,
    pub mapping_epoch: u64,
    pub range_count: u32,
    pub page_count: u32,
    pub span_count: u32,
    pub required_span_count: u32,
    pub reserved0: u64,
    /// SHA-256 over the canonical request, zeroed digest field, and spans.
    pub receipt_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeasePhysicalSpanV1 {
    pub range_index: u32,
    pub first_page_index: u32,
    pub physical_base: u64,
    pub page_count: u32,
    pub actual_perms: u32,
}

/// Reserved M1 KLog2 payload. M0 does not assign an event id or emit it.
/// M1 must publish this after the authoritative Kernel lease is installed so
/// host consumers can bind the control page to Kernel authority.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeaseBoundV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub lease_id: u64,
    pub address_space_incarnation: u64,
    pub mapping_epoch: u64,
    pub range_count: u32,
    pub span_count: u32,
    pub receipt_digest: Digest256,
}

/// Reserved M1 KLog2 payload for teardown or address-space replacement.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MappingLeaseInvalidatedV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub lease_id: u64,
    pub address_space_incarnation: u64,
    pub mapping_epoch: u64,
    pub reason: u32,
    pub reserved0: u32,
    pub receipt_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingLeaseAbiErrorV1 {
    UnsupportedVersion,
    InvalidHeaderLength,
    UnknownFlags,
    NonZeroReserved,
    EmptyRanges,
    RangeCountMismatch,
    TooManyRanges,
    ZeroClientRequestId,
    MisalignedRange,
    EmptyRange,
    RangeOverflow,
    UnknownPermissions,
    OutOfOrderRanges,
    OverlappingRanges,
    TooManyPages,
    InvalidReceiptSize,
    InvalidEventSize,
    ZeroAuthorityIdentity,
    AuthorityIdentityMismatch,
    ReceiptCountMismatch,
    SpanCountMismatch,
    InvalidSpanRange,
    InvalidSpanOrder,
    InvalidSpanCoverage,
    MisalignedPhysicalSpan,
    EmptyPhysicalSpan,
    PhysicalSpanOverflow,
    InsufficientActualPermissions,
    ZeroReceiptDigest,
    ReceiptDigestMismatch,
    UnknownInvalidationReason,
}

const _: [(); 32] = [(); size_of::<MappingLeaseBindRequestV1>()];
const _: [(); 24] = [(); size_of::<MappingLeaseRangeV1>()];
const _: [(); 96] = [(); size_of::<MappingLeaseReceiptV1>()];
const _: [(); 24] = [(); size_of::<MappingLeasePhysicalSpanV1>()];
const _: [(); 72] = [(); size_of::<MappingLeaseBoundV1>()];
const _: [(); 72] = [(); size_of::<MappingLeaseInvalidatedV1>()];

#[cfg(test)]
mod tests;

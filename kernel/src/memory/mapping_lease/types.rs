use alloc::vec::Vec;

use abi::mapping_lease::{
    MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddressSpaceIdentity {
    pub root: u64,
    /// Architecture-supplied canonical page-table context. AArch64 binds the
    /// low/userhi L2 roots; x86_64 may use zero aux words when the PML4 root is
    /// the complete mutation authority.
    pub arch_context: abi::aarch64_private_memory::L2Context,
}

impl AddressSpaceIdentity {
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) const fn aarch_context(
        low: u64,
        high12: u64,
        high13: u64,
        private: abi::aarch64_private_memory::PrivateL2,
    ) -> abi::aarch64_private_memory::L2Context {
        abi::aarch64_private_memory::l2_context(low, high12, high13, private)
    }

    pub const fn is_complete(self) -> bool {
        self.root != 0
    }
}

pub(crate) const PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1: usize =
    abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1;
pub(crate) const PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1: usize =
    abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1 * 2;
const _: [(); 4] = [(); PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1];
const _: [(); 128] = [(); PROTECTED_ENDPOINT_MAPPING_LEASE_CAPACITY_V1];

/// Exact architecture-neutral request for one target's Kernel-owned protected
/// endpoint mapping. It deliberately has four in-line ranges and spans; the
/// public variable-length MappingLease bind path is not an authority source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointMappingLeaseSpecV1 {
    target: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    endpoint_generation: u64,
    ranges: [MappingLeaseRangeV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1],
    spans: [MappingLeasePhysicalSpanV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1],
    page_count: u32,
}

impl ProtectedEndpointMappingLeaseSpecV1 {
    pub(crate) fn try_new(
        target: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        endpoint_generation: u64,
        ranges: [MappingLeaseRangeV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1],
        spans: [MappingLeasePhysicalSpanV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1],
    ) -> Option<Self> {
        if endpoint_generation == 0 {
            return None;
        }
        let mut page_count = 0u32;
        let mut previous_end = 0u64;
        for index in 0..PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1 {
            let range = ranges[index];
            let span = spans[index];
            let end = range.start_va.checked_add(range.byte_len)?;
            let range_pages =
                u32::try_from(range.byte_len / abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)
                    .ok()?;
            span.physical_base.checked_add(
                u64::from(span.page_count)
                    .checked_mul(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)?,
            )?;
            let allowed_perms = abi::mapping_lease::MAPPING_LEASE_PERM_READ
                | abi::mapping_lease::MAPPING_LEASE_PERM_WRITE;
            if range.start_va % abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || range.byte_len == 0
                || range.byte_len % abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || range.required_perms == 0
                || range.required_perms & !allowed_perms != 0
                || range.reserved0 != 0
                || (index != 0 && range.start_va < previous_end)
                || span.range_index != index as u32
                || span.first_page_index != 0
                || span.physical_base % abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || span.page_count != range_pages
                || span.actual_perms != range.required_perms
            {
                return None;
            }
            page_count = page_count.checked_add(range_pages)?;
            previous_end = end;
        }
        if usize::try_from(page_count).ok()?
            > abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1
        {
            return None;
        }
        Some(Self {
            target,
            endpoint_generation,
            ranges,
            spans,
            page_count,
        })
    }

    pub(crate) const fn target(
        self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.target
    }

    pub(crate) const fn endpoint_generation(self) -> u64 {
        self.endpoint_generation
    }

    pub(crate) const fn ranges(
        self,
    ) -> [MappingLeaseRangeV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1] {
        self.ranges
    }

    pub(crate) const fn spans(
        self,
    ) -> [MappingLeasePhysicalSpanV1; PROTECTED_ENDPOINT_MAPPING_RANGE_COUNT_V1] {
        self.spans
    }

    pub(crate) const fn page_count(self) -> u32 {
        self.page_count
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn overlaps_physical(self, physical: u64, len: u64) -> bool {
        let Some(end) = physical.checked_add(len) else {
            return true;
        };
        self.spans.iter().any(|span| {
            let Some(span_end) = u64::from(span.page_count)
                .checked_mul(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)
                .and_then(|len| span.physical_base.checked_add(len))
            else {
                return true;
            };
            physical < span_end && span.physical_base < end
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn overlaps(self, va: u64, physical: u64, len: u64) -> bool {
        let Some(end) = va.checked_add(len) else {
            return true;
        };
        self.ranges.iter().any(|range| {
            range
                .start_va
                .checked_add(range.byte_len)
                .is_none_or(|range_end| va < range_end && range.start_va < end)
        }) || self.overlaps_physical(physical, len)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointMappingLeaseReceiptV1 {
    lease_id: u64,
    target_pid: u32,
    target_root: u64,
    target_root_generation: u64,
    endpoint_generation: u64,
    page_count: u32,
    receipt_digest: [u8; 32],
}

impl ProtectedEndpointMappingLeaseReceiptV1 {
    pub(super) const fn new(
        lease_id: u64,
        target_pid: u32,
        target_root: u64,
        target_root_generation: u64,
        endpoint_generation: u64,
        page_count: u32,
        receipt_digest: [u8; 32],
    ) -> Self {
        Self {
            lease_id,
            target_pid,
            target_root,
            target_root_generation,
            endpoint_generation,
            page_count,
            receipt_digest,
        }
    }

    pub(crate) const fn lease_id(self) -> u64 {
        self.lease_id
    }

    pub(crate) const fn target_pid(self) -> u32 {
        self.target_pid
    }

    pub(crate) const fn endpoint_generation(self) -> u64 {
        self.endpoint_generation
    }

    pub(crate) const fn page_count(self) -> u32 {
        self.page_count
    }

    pub(crate) const fn receipt_digest(self) -> [u8; 32] {
        self.receipt_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtectedEndpointMappingLeaseErrorV1 {
    WrongMappingEffectOwner,
    CapacityExhausted,
    IdentityDrift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingLeasePageObservation {
    pub physical_base: u64,
    pub actual_perms: u32,
}

pub const MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1: usize = 2;
pub const MAPPING_LEASE_MAX_TRANSIENT_OUTPUTS_V1: usize = 4;

/// Canonical page-by-page identity for a bounded Kernel output range. Unlike
/// public physical spans, this representation never coalesces adjacent pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingLeaseExactOutputPageV1 {
    pub(super) page_index: u32,
    pub(super) virtual_page_base: u64,
    pub(super) physical_page_base: u64,
    pub(super) actual_perms: u32,
}

impl MappingLeaseExactOutputPageV1 {
    #[cfg(any(test, target_arch = "aarch64"))]
    pub const fn new(
        page_index: u32,
        virtual_page_base: u64,
        physical_page_base: u64,
        actual_perms: u32,
    ) -> Self {
        Self {
            page_index,
            virtual_page_base,
            physical_page_base,
            actual_perms,
        }
    }

    #[cfg(test)]
    pub const fn page_index(self) -> u32 {
        self.page_index
    }

    #[cfg(test)]
    pub const fn virtual_page_base(self) -> u64 {
        self.virtual_page_base
    }

    #[cfg(test)]
    pub const fn physical_page_base(self) -> u64 {
        self.physical_page_base
    }

    #[cfg(test)]
    pub const fn actual_perms(self) -> u32 {
        self.actual_perms
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MappingLeaseTransientOutputSnapshotV1 {
    pub lease_id: u64,
    pub address_space_incarnation: u64,
    pub mapping_epoch: u64,
    pub mapping_generation: u64,
    pub permission_generation: u64,
    pub full_pid: u32,
    pub root: u64,
    pub address_revision: u64,
    pub exact_start: u64,
    pub exact_len: u64,
    pub page_count: u8,
    pub pages: [MappingLeaseExactOutputPageV1; MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1],
    pub canonical_digest: [u8; 32],
}

#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "only the Arm64 protected call lends an output mapping"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MappingLeaseTransientOutputPhaseV1 {
    Live,
    QuarantinedOwnerLost,
}

/// Low-level linear identity for one internal output-publication MappingLease.
/// Production may obtain it only through the Proc-pin-owning compositor in the
/// parent module; the host core library uses it solely as a mechanism harness.
#[must_use = "transient output mapping custody must be released or quarantined exactly"]
#[derive(Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct MappingLeaseTransientOutputOwnerV1 {
    pub(super) snapshot: MappingLeaseTransientOutputSnapshotV1,
    pub(super) _not_send_sync: core::marker::PhantomData<*mut ()>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl MappingLeaseTransientOutputOwnerV1 {
    #[cfg(test)]
    pub const fn lease_id(&self) -> u64 {
        self.snapshot.lease_id
    }

    #[cfg(test)]
    pub const fn address_space_incarnation(&self) -> u64 {
        self.snapshot.address_space_incarnation
    }

    #[cfg(test)]
    pub const fn mapping_epoch(&self) -> u64 {
        self.snapshot.mapping_epoch
    }

    #[cfg(test)]
    pub const fn mapping_generation(&self) -> u64 {
        self.snapshot.mapping_generation
    }

    #[cfg(test)]
    pub const fn permission_generation(&self) -> u64 {
        self.snapshot.permission_generation
    }

    #[cfg(test)]
    pub const fn full_pid(&self) -> u32 {
        self.snapshot.full_pid
    }

    #[cfg(test)]
    pub const fn root(&self) -> u64 {
        self.snapshot.root
    }

    #[cfg(test)]
    pub const fn address_revision(&self) -> u64 {
        self.snapshot.address_revision
    }

    #[cfg(test)]
    pub const fn exact_range(&self) -> (u64, u64) {
        (self.snapshot.exact_start, self.snapshot.exact_len)
    }

    #[cfg(test)]
    pub fn ordered_pages(&self) -> &[MappingLeaseExactOutputPageV1] {
        &self.snapshot.pages[..usize::from(self.snapshot.page_count)]
    }

    #[cfg(test)]
    pub const fn canonical_digest(&self) -> [u8; 32] {
        self.snapshot.canonical_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MappingLeaseTransientOutputEntryV1 {
    pub snapshot: MappingLeaseTransientOutputSnapshotV1,
    pub phase: MappingLeaseTransientOutputPhaseV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingLeaseKernelError {
    Invalid,
    Fault,
    PermissionDenied,
    IncarnationMismatch,
    Busy,
    SpanCapacity(u32),
    NoMemory,
    RangeExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappingLeaseBindOutcome {
    pub receipt: MappingLeaseReceiptV1,
    pub spans: Vec<MappingLeasePhysicalSpanV1>,
    pub created: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappingLeaseEntry {
    pub request: MappingLeaseBindRequestV1,
    pub ranges: Vec<MappingLeaseRangeV1>,
    pub receipt: MappingLeaseReceiptV1,
    pub spans: Vec<MappingLeasePhysicalSpanV1>,
}

#[derive(Debug)]
pub(super) struct AddressSpaceLeaseState {
    pub identity: AddressSpaceIdentity,
    pub incarnation: u64,
    pub member_admission: super::member_admission::RootMemberAdmissionV1,
    pub next_epoch: u64,
    pub mapping_generation: u64,
    pub permission_generation: u64,
    pub members: Vec<u32>,
    pub leases: Vec<MappingLeaseEntry>,
    pub transient_outputs:
        heapless::Vec<MappingLeaseTransientOutputEntryV1, MAPPING_LEASE_MAX_TRANSIENT_OUTPUTS_V1>,
    pub dying: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RetiringAddressSpace {
    pub root: u64,
    pub incarnation: u64,
}

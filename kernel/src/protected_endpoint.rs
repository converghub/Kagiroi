//! Retained producer-isolated SPSC endpoint mechanism.
//!
//! ABI minor `0x0012` advertises the lifecycle profile on x86_64 and AArch64.
//! Both architectures supply exact four-range page-table effect owners and
//! matching fresh contiguous allocation custody to the architecture-specific
//! compositor. Common code accepts only architecture-owned preparation and
//! cannot create a marker-only activation path.

#![cfg_attr(
    test,
    allow(
        dead_code,
        reason = "host tests compile the complete dormant Phase 5 graph; non-test targets retain item-level dead-code enforcement"
    )
)]

use core::marker::PhantomData;
use core::mem::{ManuallyDrop, size_of};

use crate::sync::{Mutex, MutexGuard};
use abi::bootinfo::BootCapRangeV1;
use abi::capability::CapabilityDomain;
use abi::mapping_lease::{
    MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE,
    MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
};
use abi::namespace::NamespaceId;
use abi::proof::Digest256;
use abi::protected_endpoint::{
    LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
    PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1, PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
    PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1, PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1,
    PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1, PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1,
    PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
    PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1,
    PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1, PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1,
    PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1, PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1,
    PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1, PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1,
    PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1,
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1,
    PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
    PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1,
    PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1, ProducerIsolatedSpscBootGrantV1,
    ProducerIsolatedSpscControlPageHeaderV1, ProducerIsolatedSpscDataPageHeaderV1,
    ProducerIsolatedSpscDirectionV1, ProducerIsolatedSpscLocalRoleV1,
    ProducerIsolatedSpscRuntimeReasonV1, ProducerIsolatedSpscSlotStateV1,
    ProtectedEndpointContiguousExtentV1, ProtectedEndpointLocalProjectionValidationErrorV1,
    ProtectedEndpointLocalProjectionVerificationReceiptV1 as AbiProtectedEndpointLocalProjectionVerificationReceiptV1,
    ProtectedEndpointLocalProjectionVerificationRequestV1 as AbiProtectedEndpointLocalProjectionVerificationRequestV1,
    ProtectedEndpointRegionRoleV1, encode_producer_isolated_spsc_boot_grant_v1,
    encode_protected_endpoint_contiguous_extent_v1,
    producer_isolated_spsc_local_projection_digest_v1, producer_isolated_spsc_publication_word_v1,
    protected_endpoint_eventtx_rights_are_exact_v1, protected_endpoint_region_rights_are_exact_v1,
    protected_endpoint_region_rights_v1,
    validate_producer_isolated_spsc_control_header_snapshot_v1,
    validate_producer_isolated_spsc_data_header_snapshot_v1,
    validate_protected_endpoint_local_projection_verification_request_v1,
};
use sha2::{Digest, Sha256};

#[cfg(test)]
use crate::bootinfo_seal::{
    BootInfoProtectedEndpointWriteReceiptV1, BootInfoProtectedEndpointWriteRequestV1,
    BootInfoSealBindingSourceV1, ProtectedEndpointBootInfoSealBindingV1,
    bind_protected_endpoint_write_pair_to_retained_seals_exact_v1,
};
use crate::cap::res_table::{
    RES_TABLE, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
    ResContiguousFreshGroupCustodyV1, ResDependencyPinV1,
};
use crate::cap::resid::ResId;
use crate::cap::table::CapTablePublicationIdentityV1;
use crate::cap::table::{
    CapTableCohortGenerationPairCustodyV1, CapTableProtectedEndpointActivationSnapshotV1,
    CapTableUnpublishedEndpointPairCustodyV1, CapTableUnpublishedEndpointPairPreflightV1,
    CapTableUnpublishedGenerationBindingV1, CapTableUnpublishedProjectionV1,
    ExecutionLifecycleBindingCapSlotOwnerV1, ExecutionLifecycleBindingCapSlotReservationV1,
    preflight_unpublished_protected_endpoint_pair_exact,
    reserve_execution_lifecycle_binding_cap_slot_hidden_v1,
    reserve_unpublished_protected_endpoint_pair_exact,
};
use crate::cap::{Capability, make_mac};
use crate::event::tx::{ProtectedEndpointEventTxOwnerV1, prepare_protected_endpoint_event};
use crate::memory::mapping_lease::{
    ProtectedEndpointArchitectureMappingCustodyV1, ProtectedEndpointMappingEffectOwnerV1,
    ProtectedEndpointMappingLeaseOwnerV1, ProtectedEndpointMappingLeaseReceiptV1,
    ProtectedEndpointMappingLeaseSpecV1,
    protected_endpoint_mapping_pair_receipts_resident_exact_v1,
    reserve_protected_endpoint_mapping_lease,
};
#[cfg(not(test))]
use crate::proc::bootinfo_seal::{
    BootInfoProtectedEndpointWriteReceiptV1, BootInfoProtectedEndpointWriteRequestV1,
    BootInfoSealBindingSourceV1, ProtectedEndpointBootInfoSealBindingV1,
    bind_protected_endpoint_write_pair_to_retained_seals_exact_v1,
};
use crate::proc::unpublished_generation::{
    ExecutionGenerationCohortAuxiliaryCustodyV1, ExecutionGenerationCohortCommitIdentityV1,
    UnpublishedGenerationIdentityV1, published_execution_generation_admission_for_pid_exact,
};

const REGION_COUNT: usize = PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1;
#[cfg(any(test, target_arch = "aarch64"))]
#[path = "protected_endpoint/initial_export.rs"]
pub(crate) mod initial_export;
const TARGET_CAP_COUNT: usize =
    abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1;
const TARGET_COUNT: usize = 2;
const EVENT_COUNT: usize = 2;
const ENDPOINT_PHASE_PROJECTED_HIDDEN_V1: u8 = 1;
const LIFECYCLE_BINDING_PHASE_ACTIVE_RETAINED_V1: u16 = 1;
#[cfg(test)]
const LIFECYCLE_BINDING_PHASE_RETIRING_V1: u16 = 2;
const EXECUTION_LIFECYCLE_ENDPOINT_BINDING_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.execution_lifecycle.endpoint_binding.v1\0";
const PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.contiguous_extent.v1\0";
const PROTECTED_ENDPOINT_COMMON_BINDING_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.common_binding.v1\0";
const PROTECTED_ENDPOINT_SET_BINDING_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.set_binding.v1\0";
const PROTECTED_ENDPOINT_LOCAL_VERIFICATION_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.local_verification.v1\0";
const PROTECTED_ENDPOINT_COMMON_PAIR_AUXILIARY_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.common_pair_auxiliary.v1\0";
const PRODUCER_ISOLATED_SPSC_ENDPOINT_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.producer_isolated_spsc.endpoint.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtectedEndpointOwnerPhaseV1 {
    Hidden,
    VisibleRetained,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtectedEndpointSetOwnerPhaseV1 {
    ProjectedHidden,
    BootInfoSealed,
    ActiveRetained,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtectedEndpointCommonPairAuxiliaryPhaseV1 {
    HiddenResident,
    StagedHiddenResident,
    VisibleRetained,
    Terminal,
}

const _: [(); 4] = [(); REGION_COUNT];
const _: [(); 6] = [(); TARGET_CAP_COUNT];
const _: [(); 64] = [(); PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1];
const _: [(); 256] = [(); PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1];
const _: [(); 1] = [(); PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtectedEndpointPrepareErrorV1 {
    InvalidPlan,
    ParticipantIdentity,
    CapTablePreflight,
    ExtentAuthority,
    MappingLease,
    EventTx,
    RegistryCapacity,
    ResourceAuthority,
    CapProjection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointPlanV1 {
    extents: [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    producer_ranges: [MappingLeaseRangeV1; REGION_COUNT],
    consumer_ranges: [MappingLeaseRangeV1; REGION_COUNT],
    producer_window_uva: u64,
    consumer_window_uva: u64,
    window_bytes: u64,
    producer_namespace: NamespaceId,
    consumer_namespace: NamespaceId,
    event_rate: u32,
    event_burst: u32,
}

impl ProtectedEndpointPlanV1 {
    pub(crate) fn try_new(
        extents: [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
        producer_ranges: [MappingLeaseRangeV1; REGION_COUNT],
        consumer_ranges: [MappingLeaseRangeV1; REGION_COUNT],
        producer_window_uva: u64,
        consumer_window_uva: u64,
        window_bytes: u64,
        producer_namespace: NamespaceId,
        consumer_namespace: NamespaceId,
        event_rate: u32,
        event_burst: u32,
    ) -> Option<Self> {
        if producer_namespace.is_unbound()
            || consumer_namespace.is_unbound()
            || event_rate == 0
            || event_burst == 0
            || !extent_set_geometry_is_exact(&extents)
            || extents
                .iter()
                .any(|extent| extent.extent_generation != 0 || !extent.extent_digest.is_zero())
            || !target_ranges_are_exact(
                &extents,
                ProducerIsolatedSpscLocalRoleV1::Producer,
                &producer_ranges,
            )
            || !target_ranges_are_exact(
                &extents,
                ProducerIsolatedSpscLocalRoleV1::Consumer,
                &consumer_ranges,
            )
            || !window_contains_ranges_exact(producer_window_uva, window_bytes, &producer_ranges)
            || !window_contains_ranges_exact(consumer_window_uva, window_bytes, &consumer_ranges)
        {
            return None;
        }
        Some(Self {
            extents,
            producer_ranges,
            consumer_ranges,
            producer_window_uva,
            consumer_window_uva,
            window_bytes,
            producer_namespace,
            consumer_namespace,
            event_rate,
            event_burst,
        })
    }
}

/// Construct the canonical lifecycle-service admission profile from four
/// still-unpublished contiguous allocation owners.
///
/// The helper chooses only ABI-frozen geometry and rights. It does not claim,
/// map, seal, publish, or select either generation.
pub(crate) fn lifecycle_service_admission_initial_pair_profile_exact_v1<
    AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1,
>(
    allocations: &[AllocationOwner; REGION_COUNT],
) -> Option<(
    ProtectedEndpointPlanV1,
    ProtectedEndpointBootInfoGrantLayoutShapeV1,
)> {
    use abi::protected_endpoint::{
        LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1,
        LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
        LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1,
    };
    let offsets = [
        LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1,
        LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1,
    ];
    if allocations.iter().any(|allocation| {
        !allocation.resident_exact() || allocation.base_pfn() == 0 || allocation.page_count() != 1
    }) {
        return None;
    }
    let extents = core::array::from_fn(|index| ProtectedEndpointContiguousExtentV1 {
        version: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1,
        size: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1,
        region_role: (index + 1) as u16,
        flags: 0,
        base_pfn: allocations[index].base_pfn(),
        page_count: allocations[index].page_count(),
        extent_generation: 0,
        extent_digest: Digest256::zero(),
        reserved0: [0; 8],
    });
    let ranges_for_role =
        |local_role: ProducerIsolatedSpscLocalRoleV1| -> Option<[MappingLeaseRangeV1;
            REGION_COUNT]> {
            let mut ranges = [MappingLeaseRangeV1::default(); REGION_COUNT];
            for index in 0..REGION_COUNT {
                let rights =
                    protected_endpoint_region_rights_v1((index + 1) as u16, local_role as u16)?;
                ranges[index] = MappingLeaseRangeV1 {
                    start_va: LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1
                        .checked_add(offsets[index])?,
                    byte_len: LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
                    required_perms: MAPPING_LEASE_PERM_READ
                        | if rights & abi::capability::Rights::W.bits() != 0 {
                            MAPPING_LEASE_PERM_WRITE
                        } else {
                            0
                        },
                    reserved0: 0,
                };
            }
            Some(ranges)
        };
    let plan = ProtectedEndpointPlanV1::try_new(
        extents,
        ranges_for_role(ProducerIsolatedSpscLocalRoleV1::Producer)?,
        ranges_for_role(ProducerIsolatedSpscLocalRoleV1::Consumer)?,
        LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1,
        LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1,
        LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1,
        NamespaceId::root(),
        NamespaceId::root(),
        1,
        1,
    )?;
    let cap_ranges = core::array::from_fn(|_| {
        core::array::from_fn(|index| BootCapRangeV1 {
            offset: index as u32,
            count: 1,
        })
    });
    let layout = ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new(
        cap_ranges,
        [TARGET_CAP_COUNT as u32; TARGET_COUNT],
        [0; TARGET_COUNT],
    )?;
    Some((plan, layout))
}

fn extent_set_geometry_is_exact(
    extents: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
) -> bool {
    let mut total_pages = 0usize;
    for (index, extent) in extents.iter().enumerate() {
        let Some(end_pfn) = extent.base_pfn.checked_add(extent.page_count) else {
            return false;
        };
        if extent.version != PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1
            || extent.size != PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1
            || extent.region_role != (index + 1) as u16
            || extent.flags != 0
            || extent.page_count == 0
            || extent.page_count as usize
                > abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_MAX_REGION_PAGES_V1
            || extent.reserved0 != [0; 8]
            || end_pfn <= extent.base_pfn
        {
            return false;
        }
        let Some(next_total) = total_pages.checked_add(extent.page_count as usize) else {
            return false;
        };
        total_pages = next_total;
        for prior in &extents[..index] {
            let Some(prior_end) = prior.base_pfn.checked_add(prior.page_count) else {
                return false;
            };
            if extent.base_pfn < prior_end && prior.base_pfn < end_pfn {
                return false;
            }
        }
    }
    total_pages <= PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains exact target-range validation for the disconnected plan constructor"
    )
)]
fn target_ranges_are_exact(
    extents: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    local_role: ProducerIsolatedSpscLocalRoleV1,
    ranges: &[MappingLeaseRangeV1; REGION_COUNT],
) -> bool {
    let mut previous_end = 0u64;
    for index in 0..REGION_COUNT {
        let range = ranges[index];
        let Some(end) = range.start_va.checked_add(range.byte_len) else {
            return false;
        };
        let Some(expected_cap_rights) =
            protected_endpoint_region_rights_v1((index + 1) as u16, local_role as u16)
        else {
            return false;
        };
        let expected_mapping_perms = MAPPING_LEASE_PERM_READ
            | if expected_cap_rights & abi::capability::Rights::W.bits() != 0 {
                MAPPING_LEASE_PERM_WRITE
            } else {
                0
            };
        if range.start_va % MAPPING_LEASE_PAGE_SIZE_V1 != 0
            || range.byte_len != u64::from(extents[index].page_count) * MAPPING_LEASE_PAGE_SIZE_V1
            || range.required_perms != expected_mapping_perms
            || range.reserved0 != 0
            || (index != 0 && range.start_va < previous_end)
        {
            return false;
        }
        previous_end = end;
    }
    true
}

fn window_contains_ranges_exact(
    window_uva: u64,
    window_bytes: u64,
    ranges: &[MappingLeaseRangeV1; REGION_COUNT],
) -> bool {
    let Some(window_end) = window_uva.checked_add(window_bytes) else {
        return false;
    };
    window_uva != 0
        && window_uva % MAPPING_LEASE_PAGE_SIZE_V1 == 0
        && window_bytes != 0
        && window_bytes % MAPPING_LEASE_PAGE_SIZE_V1 == 0
        && ranges.iter().all(|range| {
            range
                .start_va
                .checked_add(range.byte_len)
                .is_some_and(|range_end| {
                    range.start_va >= window_uva
                        && range_end <= window_end
                        && range_end > range.start_va
                })
        })
}

fn mapping_spec(
    target: UnpublishedGenerationIdentityV1,
    endpoint_generation: u64,
    extents: [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    ranges: [MappingLeaseRangeV1; REGION_COUNT],
) -> Option<ProtectedEndpointMappingLeaseSpecV1> {
    let spans = core::array::from_fn(|index| MappingLeasePhysicalSpanV1 {
        range_index: index as u32,
        first_page_index: 0,
        physical_base: u64::from(extents[index].base_pfn) * MAPPING_LEASE_PAGE_SIZE_V1,
        page_count: extents[index].page_count,
        actual_perms: ranges[index].required_perms,
    });
    ProtectedEndpointMappingLeaseSpecV1::try_new(target, endpoint_generation, ranges, spans)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EndpointRegistryEntryV1 {
    phase: u8,
    endpoint_generation: u64,
    producer: UnpublishedGenerationIdentityV1,
    consumer: UnpublishedGenerationIdentityV1,
    region_indices: [u16; REGION_COUNT],
    region_resources: [ResId; REGION_COUNT],
    request_event_id: u32,
    request_event_generation: u16,
    response_event_id: u32,
    response_event_generation: u16,
    mapping_receipts: [ProtectedEndpointMappingLeaseReceiptV1; TARGET_COUNT],
    local_window_uvas: [u64; TARGET_COUNT],
    window_bytes: u64,
    page_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RegionRegistryEntryV1 {
    object_kind: u16,
    endpoint_slot: u16,
    endpoint_generation: u64,
    authority_pid: u32,
    producer_pid: u32,
    consumer_pid: u32,
    region_role: u16,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    extent: ProtectedEndpointContiguousExtentV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LifecycleRegistryEntryV1 {
    object_kind: u16,
    phase: u16,
    endpoint_pid: u32,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    cap_publication: CapTablePublicationIdentityV1,
    binding_generation: u64,
    endpoint_root: u64,
    endpoint_address_revision: u64,
    endpoint_address_space_incarnation: u64,
    endpoint_role_digest: Digest256,
    namespace: NamespaceId,
    bind_request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    binding_digest: Digest256,
}

/// Immutable, copy-only activation correlation stored beside the protected
/// endpoint registry entry.
///
/// The record contains no owner, lease, CapSlot, or operation authority.  A
/// syscall must revalidate its exact live endpoint/region entries, both
/// MappingLease receipts, the active CapTable cohort and every RES
/// incarnation before this record can produce a proof-false correlation
/// receipt.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ProtectedEndpointPairActivationRecordV1 {
    endpoint_index: usize,
    endpoint_entry: EndpointRegistryEntryV1,
    region_entries: [RegionRegistryEntryV1; REGION_COUNT],
    receipt: ProtectedEndpointSetReceiptV1,
    grant_set: ProtectedEndpointBootGrantSetV1,
    bootinfo_bindings: [ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT],
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    cap_table: CapTableProtectedEndpointActivationSnapshotV1,
    common_auxiliary_binding_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtectedEndpointPairActivationRegistrationExpectationV1 {
    Absent,
    PresentExact,
}

struct ProtectedEndpointRegistryV1 {
    #[cfg(any(test, target_arch = "aarch64"))]
    initial_export: Option<initial_export::InitialExportRegistryEntryV1>,
    endpoints:
        [Option<EndpointRegistryEntryV1>; PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1],
    regions: [Option<RegionRegistryEntryV1>; PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1],
    activations: [Option<ProtectedEndpointPairActivationRecordV1>;
        PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1],
    lifecycle: [Option<LifecycleRegistryEntryV1>; PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1],
    next_endpoint_generation: u64,
    next_lifecycle_binding_generation: u64,
    next_object_payload: u32,
    total_pages: usize,
}

impl ProtectedEndpointRegistryV1 {
    const fn new() -> Self {
        Self {
            #[cfg(any(test, target_arch = "aarch64"))]
            initial_export: None,
            endpoints: [None; PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1],
            regions: [None; PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1],
            activations: [None; PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1],
            lifecycle: [None; PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1],
            next_endpoint_generation: 1,
            next_lifecycle_binding_generation: 1,
            next_object_payload: 1,
            total_pages: 0,
        }
    }
}

const _: [(); 1] = [(); (size_of::<ProtectedEndpointRegistryV1>()
    <= abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_CORE_MAX_BYTES_V1)
    as usize];
const _: [(); PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1 as usize] = [(); 1];
const _: [(); PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1 as usize] = [(); 2];

static PROTECTED_ENDPOINT_REGISTRY_V1: Mutex<ProtectedEndpointRegistryV1> =
    Mutex::new(ProtectedEndpointRegistryV1::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExecutionLifecycleEndpointIdentityV1 {
    endpoint_pid: u32,
    root: u64,
    address_revision: u64,
    address_space_incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleBindingPrepareErrorV1 {
    InvalidIdentity,
    RegistryBusy,
    SequenceExhausted,
    ResourceAuthority,
    CapSlot,
    WrongDigest,
}

type LifecycleBindingClaimV1 = ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>;
type LifecycleBindingPinV1 = ResDependencyPinV1<'static, RES_TABLE_SIZE>;

#[must_use = "prepared execution-lifecycle binding must publish or roll back exactly"]
pub(crate) struct PreparedExecutionLifecycleBindingV1 {
    guard: Option<MutexGuard<'static, ProtectedEndpointRegistryV1>>,
    entry: LifecycleRegistryEntryV1,
    result: abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    resource_claim: Option<LifecycleBindingClaimV1>,
    cap_slot: Option<ExecutionLifecycleBindingCapSlotReservationV1>,
    next_binding_generation_after_commit: u64,
    next_object_payload_after_commit: u32,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[must_use = "prepared BIND output must consume an exact copy-completion claim"]
pub(crate) struct ExecutionLifecycleBindingPreparedOutputV1 {
    prepared: Option<PreparedExecutionLifecycleBindingV1>,
    result: abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Opaque proof that the exact 72-byte BIND result completed copyout.
///
/// Slice B supplies the production constructor beside its architecture-owned
/// output claim. Until then only the test-only mint below can create this
/// non-Copy completion owner.
#[must_use = "exact BIND output completion must be consumed by the prepared output"]
#[cfg(test)]
pub(crate) struct ExecutionLifecycleBindingOutputCompletionV1 {
    result: abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    _not_send_sync: PhantomData<*mut ()>,
}

#[must_use = "fresh BIND preparation must complete output or roll back"]
pub(crate) enum ExecutionLifecycleBindingPrepareOutcomeV1 {
    Fresh(PreparedExecutionLifecycleBindingV1),
    Retained(abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1),
}

#[must_use = "live execution-lifecycle binding must remain retained until exact retirement"]
pub(crate) struct ExecutionLifecycleBindingOwnerV1 {
    entry: LifecycleRegistryEntryV1,
    cap_slot: Option<ExecutionLifecycleBindingCapSlotOwnerV1>,
    resource_pin: Option<LifecycleBindingPinV1>,
    terminal: bool,
}

/// Authority-free metadata projected only after exact residency is verified
/// while the retained production BIND owner is locked. A copied projection may
/// outlive that lock, but cannot bind, retire, or delegate the endpoint; every
/// authority-bearing consumer must re-enter through the exact owner store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionLifecycleBindingProjectionV1 {
    pub(crate) endpoint_pid: u32,
    pub(crate) resource_id: u32,
    pub(crate) resource_authority_generation: u64,
    pub(crate) resource_incarnation: u64,
    pub(crate) binding_generation: u64,
    pub(crate) endpoint_root: u64,
    pub(crate) endpoint_address_revision: u64,
    pub(crate) endpoint_address_space_incarnation: u64,
    pub(crate) endpoint_role_digest: Digest256,
    pub(crate) binding_digest: Digest256,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExecutionLifecycleBindingPublishErrorV1<E> {
    Prepare(ExecutionLifecycleBindingPrepareErrorV1),
    Copy(E),
}

static PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1: Mutex<
    Option<ExecutionLifecycleBindingOwnerV1>,
> = Mutex::new(None);

fn update_execution_lifecycle_binding_record(
    hasher: &mut Sha256,
    result: &abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
) {
    hasher.update(result.version.to_le_bytes());
    hasher.update(result.size.to_le_bytes());
    hasher.update([result.acceptance_eligible]);
    hasher.update([result.release_proof]);
    hasher.update(result.reserved0);
    hasher.update(result.endpoint_pid.to_le_bytes());
    hasher.update(result.object_kind.to_le_bytes());
    hasher.update(result.reserved1);
    hasher.update(result.binding_generation.to_le_bytes());
    hasher.update(result.token.res_id.to_le_bytes());
    hasher.update(result.token.rights.to_le_bytes());
    hasher.update(result.token.mac.to_le_bytes());
    hasher.update([0u8; 32]);
}

fn update_execution_lifecycle_binding_context(
    hasher: &mut Sha256,
    identity: ExecutionLifecycleEndpointIdentityV1,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    binding_generation: u64,
    endpoint_role_digest: Digest256,
) {
    hasher.update(abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1.to_le_bytes());
    hasher.update(
        (abi::execution_lifecycle::ExecutionLifecycleDigestLaneV1::Binding as u16).to_le_bytes(),
    );
    hasher.update(
        (abi::execution_lifecycle::ExecutionLifecycleDigestRecordKindV1::EndpointBinding as u16)
            .to_le_bytes(),
    );
    hasher.update(0u16.to_le_bytes());
    hasher.update(u32::MAX.to_le_bytes());
    hasher.update(identity.endpoint_pid.to_le_bytes());
    hasher.update(0u32.to_le_bytes());
    hasher.update(0u32.to_le_bytes());
    hasher.update(identity.endpoint_pid.to_le_bytes());
    hasher.update(resource.0.to_le_bytes());
    hasher.update(identity.root.to_le_bytes());
    hasher.update(identity.address_revision.to_le_bytes());
    hasher.update(identity.address_space_incarnation.to_le_bytes());
    hasher.update(0u64.to_le_bytes());
    hasher.update(binding_generation.to_le_bytes());
    for _ in 0..4 {
        hasher.update(0u64.to_le_bytes());
    }
    hasher.update(u64::from(authority.meta.generation).to_le_bytes());
    hasher.update(authority.incarnation.to_le_bytes());
    hasher.update(endpoint_role_digest.as_bytes());
    hasher.update([0u8; 32]);
    hasher.update([0u8; 8]);
}

fn execution_lifecycle_binding_digest(
    result: &abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    identity: ExecutionLifecycleEndpointIdentityV1,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
    endpoint_role_digest: Digest256,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(abi::execution_lifecycle::EXECUTION_LIFECYCLE_DIGEST_FRAME_MAGIC_V1);
    hasher.update(
        abi::execution_lifecycle::EXECUTION_LIFECYCLE_DIGEST_FRAMING_VERSION_V1.to_le_bytes(),
    );
    hasher.update(
        u16::try_from(EXECUTION_LIFECYCLE_ENDPOINT_BINDING_DIGEST_DOMAIN_V1.len())
            .unwrap_or_else(|_| protected_endpoint_fail_stop())
            .to_le_bytes(),
    );
    hasher.update(
        u32::from(abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1)
            .to_le_bytes(),
    );
    hasher
        .update(abi::execution_lifecycle::EXECUTION_LIFECYCLE_DIGEST_CONTEXT_SIZE_V1.to_le_bytes());
    hasher.update(EXECUTION_LIFECYCLE_ENDPOINT_BINDING_DIGEST_DOMAIN_V1);
    update_execution_lifecycle_binding_record(&mut hasher, result);
    update_execution_lifecycle_binding_context(
        &mut hasher,
        identity,
        resource,
        authority,
        result.binding_generation,
        endpoint_role_digest,
    );
    Digest256::from_bytes(hasher.finalize().into())
}

fn next_execution_lifecycle_binding_identities_v1(
    binding_generation: u64,
    object_payload: u32,
) -> Result<(u64, u32), ExecutionLifecycleBindingPrepareErrorV1> {
    let next_binding_generation = binding_generation
        .checked_add(1)
        .filter(|_| binding_generation != 0)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::SequenceExhausted)?;
    let next_object_payload = object_payload
        .checked_add(1)
        .filter(|payload| object_payload != 0 && *payload < (1 << 28))
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::SequenceExhausted)?;
    Ok((next_binding_generation, next_object_payload))
}

#[cfg(test)]
fn prepare_execution_lifecycle_binding_with_identity_v1(
    identity: ExecutionLifecycleEndpointIdentityV1,
    endpoint_role_digest: Digest256,
    namespace: NamespaceId,
) -> Result<PreparedExecutionLifecycleBindingV1, ExecutionLifecycleBindingPrepareErrorV1> {
    let request = abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1 {
        version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        endpoint_role_digest,
    };
    prepare_fresh_execution_lifecycle_binding_with_identity_v1(identity, request, namespace)
}

fn bind_request_is_canonical_v1(
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
) -> bool {
    request.version == abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1
        && request.size
            == abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1
        && request.acceptance_eligible == 0
        && request.release_proof == 0
        && request.reserved0 == [0; 2]
        && !request.endpoint_role_digest.is_zero()
}

fn execution_lifecycle_binding_identity_is_valid_v1(
    identity: ExecutionLifecycleEndpointIdentityV1,
    namespace: NamespaceId,
) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(identity.endpoint_pid)
        && identity.root != 0
        && identity.root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 == 0
        && identity.address_revision != 0
        && identity.address_space_incarnation != 0
        && !namespace.is_unbound()
}

fn retained_binding_result_v1(
    entry: LifecycleRegistryEntryV1,
) -> abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1 {
    abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1 {
        version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        endpoint_pid: entry.endpoint_pid,
        object_kind: entry.object_kind,
        reserved1: [0; 2],
        binding_generation: entry.binding_generation,
        token: entry.cap_publication.capability(),
        binding_digest: entry.binding_digest,
    }
}

fn prepare_fresh_execution_lifecycle_binding_with_identity_v1(
    identity: ExecutionLifecycleEndpointIdentityV1,
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    namespace: NamespaceId,
) -> Result<PreparedExecutionLifecycleBindingV1, ExecutionLifecycleBindingPrepareErrorV1> {
    let endpoint_role_digest = request.endpoint_role_digest;
    if !execution_lifecycle_binding_identity_is_valid_v1(identity, namespace)
        || !bind_request_is_canonical_v1(request)
    {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity);
    }
    let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
    if guard.lifecycle[0].is_some() {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy);
    }
    let binding_generation = guard.next_lifecycle_binding_generation;
    let object_payload = guard.next_object_payload;
    let (next_binding_generation_after_commit, next_object_payload_after_commit) =
        next_execution_lifecycle_binding_identities_v1(binding_generation, object_payload)?;
    let resource = ResId::try_make(
        abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
        object_payload,
    )
    .ok_or(ExecutionLifecycleBindingPrepareErrorV1::SequenceExhausted)?;
    let resource_claim = RES_TABLE
        .claim_with_publication_custody(resource, identity.endpoint_pid)
        .map_err(|_| ExecutionLifecycleBindingPrepareErrorV1::ResourceAuthority)?;
    let authority = resource_claim
        .newly_acquired_authority_exact(resource, identity.endpoint_pid)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::ResourceAuthority)?;
    let rights = abi::protected_endpoint::PROTECTED_ENDPOINT_EXECUTION_LIFECYCLE_BINDING_RIGHTS_V1;
    let token = Capability {
        res_id: resource.0,
        rights,
        mac: make_mac(resource.0, rights),
    };
    let cap_slot = reserve_execution_lifecycle_binding_cap_slot_hidden_v1(
        identity.endpoint_pid,
        token,
        namespace,
        authority,
    )
    .map_err(|_| ExecutionLifecycleBindingPrepareErrorV1::CapSlot)?;
    let cap_publication = cap_slot.reserved_identity();
    let mut result = abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1 {
        version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        endpoint_pid: identity.endpoint_pid,
        object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
        reserved1: [0; 2],
        binding_generation,
        token,
        binding_digest: Digest256::zero(),
    };
    result.binding_digest = execution_lifecycle_binding_digest(
        &result,
        identity,
        resource,
        authority,
        endpoint_role_digest,
    );
    if result.binding_digest.is_zero()
        || cap_slot.capability() != token
        || !abi::protected_endpoint::protected_endpoint_lifecycle_binding_rights_are_exact_v1(
            token.rights,
            result.object_kind,
        )
    {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::CapSlot);
    }
    let entry = LifecycleRegistryEntryV1 {
        object_kind: result.object_kind,
        phase: LIFECYCLE_BINDING_PHASE_ACTIVE_RETAINED_V1,
        endpoint_pid: identity.endpoint_pid,
        resource,
        authority,
        cap_publication,
        binding_generation,
        endpoint_root: identity.root,
        endpoint_address_revision: identity.address_revision,
        endpoint_address_space_incarnation: identity.address_space_incarnation,
        endpoint_role_digest,
        namespace,
        bind_request: request,
        binding_digest: result.binding_digest,
    };
    Ok(PreparedExecutionLifecycleBindingV1 {
        guard: Some(guard),
        entry,
        result,
        resource_claim: Some(resource_claim),
        cap_slot: Some(cap_slot),
        next_binding_generation_after_commit,
        next_object_payload_after_commit,
        terminal: false,
        _not_send_sync: PhantomData,
    })
}

fn prepare_or_retry_execution_lifecycle_binding_with_identity_v1(
    identity: ExecutionLifecycleEndpointIdentityV1,
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    namespace: NamespaceId,
) -> Result<ExecutionLifecycleBindingPrepareOutcomeV1, ExecutionLifecycleBindingPrepareErrorV1> {
    if !execution_lifecycle_binding_identity_is_valid_v1(identity, namespace)
        || !bind_request_is_canonical_v1(request)
    {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity);
    }
    {
        let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        if let Some(entry) = guard.lifecycle[0] {
            if entry.endpoint_pid != identity.endpoint_pid {
                return Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy);
            }
            if entry.phase != LIFECYCLE_BINDING_PHASE_ACTIVE_RETAINED_V1 {
                return Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy);
            }
            if entry.endpoint_root != identity.root
                || entry.endpoint_address_revision != identity.address_revision
                || entry.endpoint_address_space_incarnation != identity.address_space_incarnation
                || entry.endpoint_role_digest != request.endpoint_role_digest
                || entry.namespace != namespace
                || entry.bind_request != request
            {
                return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
            }
            if !crate::cap::table::execution_lifecycle_binding_publication_is_exact_v1(
                entry.cap_publication,
                entry.namespace,
            ) || crate::RES_TABLE.authority_snapshot_of(entry.resource) != Some(entry.authority)
            {
                return Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy);
            }
            let retained = retained_binding_result_v1(entry);
            if execution_lifecycle_binding_digest(
                &retained,
                identity,
                entry.resource,
                entry.authority,
                request.endpoint_role_digest,
            ) != entry.binding_digest
            {
                return Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy);
            }
            return Ok(ExecutionLifecycleBindingPrepareOutcomeV1::Retained(
                retained,
            ));
        }
    }
    let prepared =
        prepare_fresh_execution_lifecycle_binding_with_identity_v1(identity, request, namespace)?;
    Ok(ExecutionLifecycleBindingPrepareOutcomeV1::Fresh(prepared))
}

#[cfg(test)]
#[cfg(feature = "kernel-build")]
pub(crate) fn prepare_execution_lifecycle_binding_v1(
    endpoint_pid: u32,
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    namespace: NamespaceId,
) -> Result<ExecutionLifecycleBindingPrepareOutcomeV1, ExecutionLifecycleBindingPrepareErrorV1> {
    let proc_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            endpoint_pid,
        )
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity)?;
    let (mapping_root, address_space_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(endpoint_pid)
            .ok_or(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity)?;
    if proc_identity.pid != endpoint_pid || proc_identity.root != mapping_root {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity);
    }
    prepare_or_retry_execution_lifecycle_binding_with_identity_v1(
        ExecutionLifecycleEndpointIdentityV1 {
            endpoint_pid,
            root: proc_identity.root,
            address_revision: proc_identity.address_revision,
            address_space_incarnation,
        },
        request,
        namespace,
    )
}

impl PreparedExecutionLifecycleBindingV1 {
    #[cfg(test)]
    pub(crate) const fn bind_result(
        &self,
    ) -> abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1 {
        self.result
    }

    pub(crate) fn prepare_output(self) -> ExecutionLifecycleBindingPreparedOutputV1 {
        let result = self.result;
        ExecutionLifecycleBindingPreparedOutputV1 {
            prepared: Some(self),
            result,
            _not_send_sync: PhantomData,
        }
    }

    fn commit_hidden_infallible(mut self) -> ExecutionLifecycleBindingOwnerV1 {
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        if guard.lifecycle[0].is_some()
            || guard.next_lifecycle_binding_generation != self.entry.binding_generation
            || guard.next_object_payload != self.entry.resource.payload()
        {
            protected_endpoint_fail_stop();
        }
        guard.lifecycle[0] = Some(self.entry);
        guard.next_lifecycle_binding_generation = self.next_binding_generation_after_commit;
        guard.next_object_payload = self.next_object_payload_after_commit;
        let cap_slot = self
            .cap_slot
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        let resource_claim = self
            .resource_claim
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        let (cap_slot, resource_pin) = cap_slot.commit_infallible_with_resource_pin(resource_claim);
        if cap_slot.identity() != self.entry.cap_publication {
            protected_endpoint_fail_stop();
        }
        drop(guard);
        self.terminal = true;
        ExecutionLifecycleBindingOwnerV1 {
            entry: self.entry,
            cap_slot: Some(cap_slot),
            resource_pin: Some(resource_pin),
            terminal: false,
        }
    }
}

impl ExecutionLifecycleBindingPreparedOutputV1 {
    pub(crate) const fn bind_result(
        &self,
    ) -> abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1 {
        self.result
    }

    #[cfg(test)]
    pub(crate) fn complete(
        mut self,
        completion: ExecutionLifecycleBindingOutputCompletionV1,
    ) -> Result<ExecutionLifecycleBindingOwnerV1, ExecutionLifecycleBindingPrepareErrorV1> {
        if completion.result != self.result {
            return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
        }
        let prepared = self
            .prepared
            .take()
            .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
        Ok(prepared.commit_hidden_infallible())
    }

    /// Perform the exact prepared copyout while every BIND publication remains
    /// reversible, then cross the bounded infallible publication suffix.
    ///
    /// The architecture caller must acquire its fixed 72-byte output custody
    /// before constructing this BIND transaction. Returning an error from the
    /// closure drops the complete staged prefix without publishing authority.
    pub(crate) fn copy_out_and_commit_infallible<E>(
        mut self,
        copy_exact: impl FnOnce(
            &abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
        ) -> Result<(), E>,
    ) -> Result<ExecutionLifecycleBindingOwnerV1, E> {
        copy_exact(&self.result)?;
        let prepared = self
            .prepared
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        Ok(prepared.commit_hidden_infallible())
    }
}

#[cfg(test)]
impl ExecutionLifecycleBindingOutputCompletionV1 {
    #[cfg(test)]
    fn from_exact_copy_completion_for_test(
        result: abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ) -> Self {
        Self {
            result,
            _not_send_sync: PhantomData,
        }
    }
}

impl Drop for PreparedExecutionLifecycleBindingV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.cap_slot.take();
        self.resource_claim.take();
        self.guard.take();
    }
}

impl ExecutionLifecycleBindingOwnerV1 {
    pub(crate) fn resident_projection_exact_v1(
        &self,
    ) -> Option<ExecutionLifecycleBindingProjectionV1> {
        self.resident_exact()
            .then_some(ExecutionLifecycleBindingProjectionV1 {
                endpoint_pid: self.entry.endpoint_pid,
                resource_id: self.entry.resource.0,
                resource_authority_generation: u64::from(self.entry.authority.meta.generation),
                resource_incarnation: self.entry.authority.incarnation,
                binding_generation: self.entry.binding_generation,
                endpoint_root: self.entry.endpoint_root,
                endpoint_address_revision: self.entry.endpoint_address_revision,
                endpoint_address_space_incarnation: self.entry.endpoint_address_space_incarnation,
                endpoint_role_digest: self.entry.endpoint_role_digest,
                binding_digest: self.entry.binding_digest,
            })
    }

    fn matches_retained_result_exact(
        &self,
        identity: ExecutionLifecycleEndpointIdentityV1,
        result: abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ) -> bool {
        self.entry.endpoint_pid == identity.endpoint_pid
            && self.entry.endpoint_root == identity.root
            && self.entry.endpoint_address_revision == identity.address_revision
            && self.entry.endpoint_address_space_incarnation == identity.address_space_incarnation
            && retained_binding_result_v1(self.entry) == result
            && self.resident_exact()
    }

    pub(crate) fn resident_exact(&self) -> bool {
        if self.terminal
            || self.entry.object_kind
                != PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1
            || !abi::protected_endpoint::protected_endpoint_lifecycle_binding_rights_are_exact_v1(
                self.entry.cap_publication.capability().rights,
                self.entry.object_kind,
            )
            || self.cap_slot.as_ref().is_none_or(|cap_slot| {
                cap_slot.identity() != self.entry.cap_publication || !cap_slot.resident_exact()
            })
            || self.resource_pin.as_ref().is_none_or(|pin| {
                !pin.matches_authority_exact(self.entry.resource, self.entry.authority)
            })
        {
            return false;
        }
        PROTECTED_ENDPOINT_REGISTRY_V1.lock().lifecycle[0] == Some(self.entry)
    }

    #[cfg(test)]
    pub(crate) fn retire_exact_infallible(mut self) {
        if !self.resident_exact() {
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        {
            let mut guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
            let mut entry = guard.lifecycle[0].unwrap_or_else(|| protected_endpoint_fail_stop());
            if entry != self.entry {
                protected_endpoint_fail_stop();
            }
            entry.phase = LIFECYCLE_BINDING_PHASE_RETIRING_V1;
            guard.lifecycle[0] = Some(entry);
        }
        self.cap_slot
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .retire_exact_infallible();
        let mut resource_pin = self
            .resource_pin
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        if resource_pin
            .release_owned_resource_exact(self.entry.resource, self.entry.endpoint_pid)
            .is_err()
        {
            core::mem::forget(resource_pin);
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        drop(resource_pin);
        let mut guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        let mut retiring = self.entry;
        retiring.phase = LIFECYCLE_BINDING_PHASE_RETIRING_V1;
        if guard.lifecycle[0] != Some(retiring) {
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        guard.lifecycle[0] = None;
        self.terminal = true;
    }
}

impl Drop for ExecutionLifecycleBindingOwnerV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.terminal = true;
        protected_endpoint_fail_stop();
    }
}

fn bind_production_execution_lifecycle_endpoint_with_identity_v1<E>(
    identity: ExecutionLifecycleEndpointIdentityV1,
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    namespace: NamespaceId,
    copy_exact: impl FnOnce(
        &abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ) -> Result<(), E>,
) -> Result<
    abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ExecutionLifecycleBindingPublishErrorV1<E>,
> {
    let mut retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
    let prepared =
        prepare_or_retry_execution_lifecycle_binding_with_identity_v1(identity, request, namespace)
            .map_err(ExecutionLifecycleBindingPublishErrorV1::Prepare)?;
    match prepared {
        ExecutionLifecycleBindingPrepareOutcomeV1::Fresh(prepared) => {
            if retained_owner.is_some() {
                drop(prepared);
                protected_endpoint_fail_stop();
            }
            let prepared_output = prepared.prepare_output();
            let result = prepared_output.bind_result();
            let owner = prepared_output
                .copy_out_and_commit_infallible(copy_exact)
                .map_err(ExecutionLifecycleBindingPublishErrorV1::Copy)?;
            if !owner.matches_retained_result_exact(identity, result) {
                core::mem::forget(owner);
                protected_endpoint_fail_stop();
            }
            *retained_owner = Some(owner);
            Ok(result)
        }
        ExecutionLifecycleBindingPrepareOutcomeV1::Retained(result) => {
            let owner =
                retained_owner
                    .as_ref()
                    .ok_or(ExecutionLifecycleBindingPublishErrorV1::Prepare(
                        ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy,
                    ))?;
            if !owner.matches_retained_result_exact(identity, result) {
                return Err(ExecutionLifecycleBindingPublishErrorV1::Prepare(
                    ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy,
                ));
            }
            copy_exact(&result).map_err(ExecutionLifecycleBindingPublishErrorV1::Copy)?;
            Ok(result)
        }
    }
}

#[cfg(feature = "kernel-build")]
pub(crate) fn bind_production_execution_lifecycle_endpoint_v1<E>(
    endpoint_pid: u32,
    request: abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1,
    namespace: NamespaceId,
    copy_exact: impl FnOnce(
        &abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ) -> Result<(), E>,
) -> Result<
    abi::execution_lifecycle::ExecutionLifecycleEndpointBindResultV1,
    ExecutionLifecycleBindingPublishErrorV1<E>,
> {
    let proc_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            endpoint_pid,
        )
        .ok_or(ExecutionLifecycleBindingPublishErrorV1::Prepare(
            ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity,
        ))?;
    let (mapping_root, address_space_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(endpoint_pid).ok_or(
            ExecutionLifecycleBindingPublishErrorV1::Prepare(
                ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity,
            ),
        )?;
    if proc_identity.pid != endpoint_pid || proc_identity.root != mapping_root {
        return Err(ExecutionLifecycleBindingPublishErrorV1::Prepare(
            ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity,
        ));
    }
    bind_production_execution_lifecycle_endpoint_with_identity_v1(
        ExecutionLifecycleEndpointIdentityV1 {
            endpoint_pid,
            root: proc_identity.root,
            address_revision: proc_identity.address_revision,
            address_space_incarnation,
        },
        request,
        namespace,
        copy_exact,
    )
}

pub(crate) fn with_production_execution_lifecycle_binding_exact_v1<R>(
    endpoint_pid: u32,
    binding_generation: u64,
    endpoint_role_digest: Digest256,
    binding_digest: Digest256,
    use_projection: impl FnOnce(ExecutionLifecycleBindingProjectionV1) -> R,
) -> Result<R, ExecutionLifecycleBindingPrepareErrorV1> {
    let retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
    let projection = retained_owner
        .as_ref()
        .and_then(ExecutionLifecycleBindingOwnerV1::resident_projection_exact_v1)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
    if projection.endpoint_pid != endpoint_pid
        || projection.binding_generation != binding_generation
        || projection.endpoint_role_digest != endpoint_role_digest
        || projection.binding_digest != binding_digest
    {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
    }
    Ok(use_projection(projection))
}

/// Resolve the calling endpoint independently of pending mailbox offers.
///
/// DEQUEUE has no caller-supplied descriptor: its authority is the exact live
/// BIND owner for the full current PID. Keep that owner locked throughout the
/// operation, including the empty-queue case. A queued offer is correlation
/// data and must never be required to discover this authority.
pub(crate) fn with_production_execution_lifecycle_binding_for_endpoint_exact_v1<R>(
    endpoint_pid: u32,
    use_projection: impl FnOnce(ExecutionLifecycleBindingProjectionV1) -> R,
) -> Result<R, ExecutionLifecycleBindingPrepareErrorV1> {
    let retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
    let projection = retained_owner
        .as_ref()
        .and_then(ExecutionLifecycleBindingOwnerV1::resident_projection_exact_v1)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
    if projection.endpoint_pid != endpoint_pid {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
    }
    Ok(use_projection(projection))
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The resident lifecycle endpoint that receives Kernel-built offers (the
/// A4.2 clone capture has no caller-supplied endpoint). Kernel-internal
/// use-only projection with the owner locked: no descriptor query, and no
/// token or authority is exported.
#[cfg(target_arch = "aarch64")]
pub(crate) fn with_resident_production_execution_lifecycle_binding_v1<R>(
    use_projection: impl FnOnce(ExecutionLifecycleBindingProjectionV1) -> R,
) -> Result<R, ExecutionLifecycleBindingPrepareErrorV1> {
    let retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
    let projection = retained_owner
        .as_ref()
        .and_then(ExecutionLifecycleBindingOwnerV1::resident_projection_exact_v1)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
    Ok(use_projection(projection))
}

/// Revalidate the exact resident lifecycle endpoint selected by an offer.
///
/// `ExecutionLifecycleOfferSubmitV1` intentionally carries the endpoint role
/// and generation but not the Kernel-minted binding digest.  The syscall
/// adapter must therefore recover that digest only from the retained owner,
/// while the owner and its hidden CapSlot/ResTable custody remain locked.
/// This is a Kernel-internal use-only projection; it is not a descriptor query
/// and exports no token or authority to userspace.
pub(crate) fn with_production_execution_lifecycle_binding_for_offer_exact_v1<R>(
    endpoint_pid: u32,
    binding_generation: u64,
    endpoint_role_digest: Digest256,
    use_projection: impl FnOnce(ExecutionLifecycleBindingProjectionV1) -> R,
) -> Result<R, ExecutionLifecycleBindingPrepareErrorV1> {
    let retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
    let projection = retained_owner
        .as_ref()
        .and_then(ExecutionLifecycleBindingOwnerV1::resident_projection_exact_v1)
        .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
    if projection.endpoint_pid != endpoint_pid
        || projection.binding_generation != binding_generation
        || projection.endpoint_role_digest != endpoint_role_digest
    {
        return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
    }
    Ok(use_projection(projection))
}

#[cfg(test)]
pub(crate) fn retire_production_execution_lifecycle_binding_exact_v1(
    endpoint_pid: u32,
    binding_generation: u64,
    endpoint_role_digest: Digest256,
    binding_digest: Digest256,
) -> Result<(), ExecutionLifecycleBindingPrepareErrorV1> {
    let owner = {
        let mut retained_owner = PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1.lock();
        let projection = retained_owner
            .as_ref()
            .and_then(ExecutionLifecycleBindingOwnerV1::resident_projection_exact_v1)
            .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?;
        if projection.endpoint_pid != endpoint_pid
            || projection.binding_generation != binding_generation
            || projection.endpoint_role_digest != endpoint_role_digest
            || projection.binding_digest != binding_digest
        {
            return Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest);
        }
        retained_owner
            .take()
            .ok_or(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)?
    };
    owner.retire_exact_infallible();
    Ok(())
}

#[derive(Clone, Copy)]
struct ProtectedEndpointRegistryPreflightV1 {
    endpoint_index: usize,
    region_indices: [usize; REGION_COUNT],
    endpoint_generation: u64,
    object_payloads: [u32; REGION_COUNT],
    observed_total_pages: usize,
    page_count: usize,
}

fn preflight_registry(
    plan: ProtectedEndpointPlanV1,
) -> Result<ProtectedEndpointRegistryPreflightV1, ProtectedEndpointPrepareErrorV1> {
    let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
    let endpoint_index = guard
        .endpoints
        .iter()
        .position(Option::is_none)
        .ok_or(ProtectedEndpointPrepareErrorV1::RegistryCapacity)?;
    let mut region_indices = [usize::MAX; REGION_COUNT];
    let mut found = 0usize;
    for (index, entry) in guard.regions.iter().enumerate() {
        if entry.is_none() {
            region_indices[found] = index;
            found += 1;
            if found == REGION_COUNT {
                break;
            }
        }
    }
    if found != REGION_COUNT || guard.next_endpoint_generation == 0 {
        return Err(ProtectedEndpointPrepareErrorV1::RegistryCapacity);
    }
    let page_count = plan
        .extents
        .iter()
        .try_fold(0usize, |total, extent| {
            total.checked_add(extent.page_count as usize)
        })
        .ok_or(ProtectedEndpointPrepareErrorV1::InvalidPlan)?;
    if !protected_endpoint_total_page_budget_allows(guard.total_pages, page_count) {
        return Err(ProtectedEndpointPrepareErrorV1::RegistryCapacity);
    }
    let mut object_payloads = [0u32; REGION_COUNT];
    for (index, payload) in object_payloads.iter_mut().enumerate() {
        *payload = guard
            .next_object_payload
            .checked_add(index as u32)
            .filter(|payload| *payload != 0 && *payload < (1 << 28))
            .ok_or(ProtectedEndpointPrepareErrorV1::RegistryCapacity)?;
    }
    Ok(ProtectedEndpointRegistryPreflightV1 {
        endpoint_index,
        region_indices,
        endpoint_generation: guard.next_endpoint_generation,
        object_payloads,
        observed_total_pages: guard.total_pages,
        page_count,
    })
}

fn protected_endpoint_total_page_budget_allows(
    resident_pages: usize,
    additional_pages: usize,
) -> bool {
    resident_pages
        .checked_add(additional_pages)
        .is_some_and(|total| total <= PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1)
}

type ExtentGroupPinV1 = ResContiguousFreshGroupCustodyV1<'static, RES_TABLE_SIZE>;

/// Concrete architecture frame owners implement this per contiguous region.
///
/// `Drop` must return the exact allocation only after the enclosing endpoint
/// has released mapping and RES custody. A copied PFN range or borrowed page
/// marker is not an implementation of this contract.
pub(crate) trait ProtectedEndpointContiguousAllocationCustodyV1 {
    fn base_pfn(&self) -> u32;
    fn page_count(&self) -> u32;
    fn resident_exact(&self) -> bool;
    fn initialize_lifecycle_service_admission_region_exact(
        &mut self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool;
    fn lifecycle_service_admission_region_initialized_exact(
        &self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool;
}

/// Initialize one still-unpublished lifecycle-admission region.
///
/// The caller owns the entire physically contiguous region exclusively. No
/// target mapping, endpoint registry entry, or userspace reference may exist
/// until this function returns true. That pre-publication frontier permits a
/// normal byte initialization; live SPSC code must instead use the ABI's
/// atomic publication overlay and detached snapshots.
///
/// # Safety
///
/// `region` must be page-aligned, writable for `region_bytes`, and backed by
/// the exact allocation custody that will retain the resulting endpoint.
pub(crate) unsafe fn initialize_lifecycle_service_admission_region_exact_v1(
    region: *mut u8,
    region_bytes: usize,
    region_role: u16,
    endpoint_generation: u64,
) -> bool {
    let Some(max_region_bytes) =
        abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_MAX_REGION_PAGES_V1
            .checked_mul(MAPPING_LEASE_PAGE_SIZE_V1 as usize)
    else {
        return false;
    };
    let direction = match region_role {
        role if role == ProtectedEndpointRegionRoleV1::RequestData as u16
            || role == ProtectedEndpointRegionRoleV1::RequestControl as u16 =>
        {
            ProducerIsolatedSpscDirectionV1::Request
        }
        role if role == ProtectedEndpointRegionRoleV1::ResponseData as u16
            || role == ProtectedEndpointRegionRoleV1::ResponseControl as u16 =>
        {
            ProducerIsolatedSpscDirectionV1::Response
        }
        _ => return false,
    };
    if region.is_null()
        || (region as usize) & (MAPPING_LEASE_PAGE_SIZE_V1 as usize - 1) != 0
        || region_bytes < LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1 as usize
        || region_bytes > max_region_bytes
        || region_bytes % MAPPING_LEASE_PAGE_SIZE_V1 as usize != 0
        || endpoint_generation == 0
        || endpoint_generation == u64::MAX
    {
        return false;
    }
    let Some(publication) = producer_isolated_spsc_publication_word_v1(
        direction,
        ProducerIsolatedSpscSlotStateV1::Empty,
    ) else {
        return false;
    };

    unsafe { core::ptr::write_bytes(region, 0, region_bytes) };
    let initialized_header_bytes = if region_role
        == ProtectedEndpointRegionRoleV1::RequestData as u16
        || region_role == ProtectedEndpointRegionRoleV1::ResponseData as u16
    {
        let expected = ProducerIsolatedSpscDataPageHeaderV1 {
            magic: PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1,
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
            publication,
            endpoint_generation,
            tail_sequence: 1,
            direction_generation: 1,
            payload_len: 0,
            reserved0: 0,
            payload_digest: Digest256::zero(),
            reserved1: [0; 48],
        };
        unsafe { core::ptr::write(region.cast(), expected) };
        let observed = unsafe { core::ptr::read(region.cast()) };
        if observed != expected
            || validate_producer_isolated_spsc_data_header_snapshot_v1(
                &observed,
                region_bytes as u64,
            )
            .is_err()
        {
            return false;
        }
        size_of::<ProducerIsolatedSpscDataPageHeaderV1>()
    } else {
        let expected = ProducerIsolatedSpscControlPageHeaderV1 {
            magic: PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1,
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1,
            publication,
            endpoint_generation,
            head_sequence: 0,
            ack_sequence: 0,
            ack_direction_generation: 0,
            event_sequence: 0,
            runtime_reason: ProducerIsolatedSpscRuntimeReasonV1::None as u16,
            reserved0: 0,
            reserved1: 0,
        };
        unsafe { core::ptr::write(region.cast(), expected) };
        let observed = unsafe { core::ptr::read(region.cast()) };
        if observed != expected
            || validate_producer_isolated_spsc_control_header_snapshot_v1(&observed).is_err()
        {
            return false;
        }
        size_of::<ProducerIsolatedSpscControlPageHeaderV1>()
    };
    (initialized_header_bytes..region_bytes)
        .all(|offset| unsafe { core::ptr::read(region.add(offset)) == 0 })
}

/// Four non-decomposable compact PHYS_PAGE group custodies.
///
/// Page authority never appears in a target CapTable. Each group retains one
/// compact RES owner and rescans the exact member tuples for every residency
/// check; the endpoint descriptor digest is derived here, never accepted from
/// a plan or caller.
pub(crate) struct ProtectedEndpointExtentOwnerV1<
    AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1,
> {
    extents: [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    endpoint_generation: u64,
    groups: [ManuallyDrop<ExtentGroupPinV1>; REGION_COUNT],
    allocations: [ManuallyDrop<AllocationOwner>; REGION_COUNT],
    #[cfg(any(test, target_arch = "aarch64"))]
    retirement_epoch: Option<u64>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

pub(crate) trait ProtectedEndpointExtentCustodyV1 {
    fn resident_exact(
        &self,
        expected: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    ) -> bool;
}

impl<AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1>
    ProtectedEndpointExtentCustodyV1 for ProtectedEndpointExtentOwnerV1<AllocationOwner>
{
    fn resident_exact(
        &self,
        expected: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    ) -> bool {
        self.resident_with_exact_group_scan(expected, |extent, group| {
            if !group.resident_exact() {
                return None;
            }
            canonical_extent_from_group(extent, group)
        })
    }
}

impl<AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1>
    ProtectedEndpointExtentOwnerV1<AllocationOwner>
{
    fn resident_with_exact_group_scan(
        &self,
        expected: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
        mut canonical: impl FnMut(
            ProtectedEndpointContiguousExtentV1,
            &ExtentGroupPinV1,
        ) -> Option<ProtectedEndpointContiguousExtentV1>,
    ) -> bool {
        if self.terminal
            || self.extents != *expected
            || self.endpoint_generation == 0
            || self.endpoint_generation == u64::MAX
            || !extent_set_geometry_is_exact(expected)
        {
            return false;
        }
        let exact_owner = self.groups[0].exact_owner_full_pid();
        if exact_owner == 0 {
            return false;
        }
        for (index, group) in self.groups.iter().enumerate() {
            let extent = expected[index];
            if !self.allocations[index].resident_exact()
                || !self.allocations[index].lifecycle_service_admission_region_initialized_exact(
                    extent.region_role,
                    self.endpoint_generation,
                )
                || self.allocations[index].base_pfn() != extent.base_pfn
                || self.allocations[index].page_count() != extent.page_count
                || group.exact_owner_full_pid() != exact_owner
                || group.base().ty() != 0
                || group.base().payload() != extent.base_pfn
                || group.page_count() != extent.page_count
                || group.group_authority_epoch() != extent.extent_generation
                || canonical(extent, group) != Some(extent)
            {
                return false;
            }
        }
        true
    }
}

impl<AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1> Drop
    for ProtectedEndpointExtentOwnerV1<AllocationOwner>
{
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        #[cfg(any(test, target_arch = "aarch64"))]
        if self.retirement_epoch.is_some() {
            self.terminal = true;
            protected_endpoint_fail_stop();
        }
        // MappingLease owners are destroyed before the registry/extent owner.
        // RES ownership is then retired before physical frames become
        // returnable to either architecture allocator.
        for group in self.groups.iter_mut().rev() {
            unsafe { ManuallyDrop::drop(group) };
        }
        for allocation in self.allocations.iter_mut().rev() {
            unsafe { ManuallyDrop::drop(allocation) };
        }
        self.terminal = true;
    }
}

fn canonical_extent_from_group<const N: usize>(
    geometry: ProtectedEndpointContiguousExtentV1,
    group: &ResContiguousFreshGroupCustodyV1<'_, N>,
) -> Option<ProtectedEndpointContiguousExtentV1> {
    canonical_extent_from_group_scan(geometry, group, |visit| {
        group.for_each_authority_tuple_exact(visit)
    })
}

fn canonical_extent_from_group_scan<const N: usize>(
    geometry: ProtectedEndpointContiguousExtentV1,
    group: &ResContiguousFreshGroupCustodyV1<'_, N>,
    scan: impl FnOnce(&mut dyn FnMut([u8; 24])) -> bool,
) -> Option<ProtectedEndpointContiguousExtentV1> {
    if geometry.version != PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1
        || geometry.size != PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1
        || geometry.flags != 0
        || geometry.reserved0 != [0; 8]
        || group.base().ty() != 0
        || group.base().payload() != geometry.base_pfn
        || group.page_count() != geometry.page_count
        || group.exact_owner_full_pid() == 0
        || group.group_authority_epoch() == 0
    {
        return None;
    }
    let mut canonical = geometry;
    canonical.extent_generation = group.group_authority_epoch();
    canonical.extent_digest = abi::proof::Digest256::zero();
    canonical.reserved0 = [0; 8];

    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_DIGEST_DOMAIN_V1);
    hasher.update(canonical.version.to_le_bytes());
    hasher.update(canonical.size.to_le_bytes());
    hasher.update(canonical.region_role.to_le_bytes());
    hasher.update(canonical.flags.to_le_bytes());
    hasher.update(canonical.base_pfn.to_le_bytes());
    hasher.update(canonical.page_count.to_le_bytes());
    hasher.update(canonical.extent_generation.to_le_bytes());
    hasher.update([0u8; 32]);
    hasher.update([0u8; 8]);
    if !scan(&mut |tuple| hasher.update(tuple)) {
        return None;
    }
    let digest = abi::proof::Digest256::from_bytes(hasher.finalize().into());
    if digest.is_zero() {
        return None;
    }
    canonical.extent_digest = digest;
    Some(canonical)
}

fn prepare_extent_owner<AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1>(
    mut plan: ProtectedEndpointPlanV1,
    exact_owner_full_pid: u32,
    endpoint_generation: u64,
    mut allocation_owners: [AllocationOwner; REGION_COUNT],
) -> Result<
    (
        ProtectedEndpointPlanV1,
        ProtectedEndpointExtentOwnerV1<AllocationOwner>,
    ),
    ProtectedEndpointPrepareErrorV1,
> {
    if exact_owner_full_pid == 0
        || endpoint_generation == 0
        || endpoint_generation == u64::MAX
        || !extent_set_geometry_is_exact(&plan.extents)
    {
        return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
    }
    for (index, allocation) in allocation_owners.iter().enumerate() {
        if !allocation.resident_exact()
            || allocation.base_pfn() != plan.extents[index].base_pfn
            || allocation.page_count() != plan.extents[index].page_count
        {
            return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
        }
    }
    for (index, allocation) in allocation_owners.iter_mut().enumerate() {
        let region_role = plan.extents[index].region_role;
        if !allocation
            .initialize_lifecycle_service_admission_region_exact(region_role, endpoint_generation)
            || !allocation.lifecycle_service_admission_region_initialized_exact(
                region_role,
                endpoint_generation,
            )
        {
            return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
        }
    }
    let mut groups: [Option<ExtentGroupPinV1>; REGION_COUNT] = core::array::from_fn(|_| None);
    for index in 0..REGION_COUNT {
        let geometry = plan.extents[index];
        let Some(base) = ResId::try_make(0, geometry.base_pfn) else {
            for prior in groups.iter_mut().rev() {
                prior.take();
            }
            return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
        };
        let group = match RES_TABLE.claim_fresh_contiguous_group_dependency_authority(
            base,
            geometry.page_count,
            exact_owner_full_pid,
        ) {
            Ok(group) => group,
            Err(_) => {
                for prior in groups.iter_mut().rev() {
                    prior.take();
                }
                return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
            }
        };
        let Some(canonical) = canonical_extent_from_group(geometry, &group) else {
            drop(group);
            for prior in groups.iter_mut().rev() {
                prior.take();
            }
            return Err(ProtectedEndpointPrepareErrorV1::ExtentAuthority);
        };
        plan.extents[index] = canonical;
        groups[index] = Some(group);
    }
    let groups = groups
        .map(|group| ManuallyDrop::new(group.unwrap_or_else(|| protected_endpoint_fail_stop())));
    let owner = ProtectedEndpointExtentOwnerV1 {
        extents: plan.extents,
        endpoint_generation,
        groups,
        allocations: allocation_owners.map(ManuallyDrop::new),
        #[cfg(any(test, target_arch = "aarch64"))]
        retirement_epoch: None,
        terminal: false,
        _not_send_sync: PhantomData,
    };
    if !owner.resident_exact(&plan.extents) {
        protected_endpoint_fail_stop();
    }
    Ok((plan, owner))
}

type RegionClaimV1 = ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>;
type RegionPinV1 = ResDependencyPinV1<'static, RES_TABLE_SIZE>;

#[must_use = "protected registry reservation must commit or roll back all RES claims"]
struct ProtectedEndpointRegistryReservationV1 {
    guard: Option<MutexGuard<'static, ProtectedEndpointRegistryV1>>,
    preflight: ProtectedEndpointRegistryPreflightV1,
    endpoint_entry: EndpointRegistryEntryV1,
    region_entries: [RegionRegistryEntryV1; REGION_COUNT],
    claims: [Option<RegionClaimV1>; REGION_COUNT],
    next_endpoint_generation_after_commit: u64,
    next_object_payload_after_commit: u32,
    terminal: bool,
}

fn reserve_registry<ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1>(
    preflight: ProtectedEndpointRegistryPreflightV1,
    plan: ProtectedEndpointPlanV1,
    producer: UnpublishedGenerationIdentityV1,
    consumer: UnpublishedGenerationIdentityV1,
    events: &[ProtectedEndpointEventTxOwnerV1; EVENT_COUNT],
    mappings: &[ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner>; TARGET_COUNT],
) -> Result<ProtectedEndpointRegistryReservationV1, ProtectedEndpointPrepareErrorV1> {
    let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
    if guard.next_endpoint_generation != preflight.endpoint_generation
        || guard.next_object_payload != preflight.object_payloads[0]
        || guard.total_pages != preflight.observed_total_pages
        || guard.endpoints[preflight.endpoint_index].is_some()
        || guard.activations[preflight.endpoint_index].is_some()
        || preflight
            .region_indices
            .iter()
            .any(|index| guard.regions[*index].is_some())
    {
        return Err(ProtectedEndpointPrepareErrorV1::RegistryCapacity);
    }
    let next_endpoint_generation_after_commit = preflight
        .endpoint_generation
        .checked_add(1)
        .ok_or(ProtectedEndpointPrepareErrorV1::RegistryCapacity)?;
    let next_object_payload_after_commit = preflight.object_payloads[REGION_COUNT - 1]
        .checked_add(1)
        .filter(|payload| *payload < (1 << 28))
        .ok_or(ProtectedEndpointPrepareErrorV1::RegistryCapacity)?;
    let resources: [ResId; REGION_COUNT] = core::array::from_fn(|index| {
        ResId::try_make(
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            preflight.object_payloads[index],
        )
        .unwrap_or(ResId::new(0))
    });
    if resources.iter().any(|resource| resource.0 == 0) {
        return Err(ProtectedEndpointPrepareErrorV1::RegistryCapacity);
    }
    let mut claims: [Option<RegionClaimV1>; REGION_COUNT] = core::array::from_fn(|_| None);
    let mut authorities: [Option<ResAuthoritySnapshotV1>; REGION_COUNT] = [None; REGION_COUNT];
    for index in 0..REGION_COUNT {
        let claim = RES_TABLE
            .claim_with_publication_custody(resources[index], producer.full_pid())
            .map_err(|_| ProtectedEndpointPrepareErrorV1::ResourceAuthority)?;
        let Some(authority) =
            claim.newly_acquired_authority_exact(resources[index], producer.full_pid())
        else {
            return Err(ProtectedEndpointPrepareErrorV1::ResourceAuthority);
        };
        authorities[index] = Some(authority);
        claims[index] = Some(claim);
    }
    let region_entries = core::array::from_fn(|index| RegionRegistryEntryV1 {
        object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1,
        endpoint_slot: preflight.endpoint_index as u16,
        endpoint_generation: preflight.endpoint_generation,
        authority_pid: producer.full_pid(),
        producer_pid: producer.full_pid(),
        consumer_pid: consumer.full_pid(),
        region_role: (index + 1) as u16,
        resource: resources[index],
        authority: authorities[index].unwrap_or_else(|| protected_endpoint_fail_stop()),
        extent: plan.extents[index],
    });
    let endpoint_entry = EndpointRegistryEntryV1 {
        phase: ENDPOINT_PHASE_PROJECTED_HIDDEN_V1,
        endpoint_generation: preflight.endpoint_generation,
        producer,
        consumer,
        region_indices: preflight.region_indices.map(|index| index as u16),
        region_resources: resources,
        request_event_id: events[0].event_id(),
        request_event_generation: events[0].generation(),
        response_event_id: events[1].event_id(),
        response_event_generation: events[1].generation(),
        mapping_receipts: [mappings[0].receipt(), mappings[1].receipt()],
        local_window_uvas: [plan.producer_window_uva, plan.consumer_window_uva],
        window_bytes: plan.window_bytes,
        page_count: preflight.page_count as u32,
    };
    Ok(ProtectedEndpointRegistryReservationV1 {
        guard: Some(guard),
        preflight,
        endpoint_entry,
        region_entries,
        claims,
        next_endpoint_generation_after_commit,
        next_object_payload_after_commit,
        terminal: false,
    })
}

impl ProtectedEndpointRegistryReservationV1 {
    fn commit_hidden_infallible<ExtentOwner: ProtectedEndpointExtentCustodyV1>(
        mut self,
        extent_owner: ExtentOwner,
    ) -> ProtectedEndpointRegistryOwnerV1<ExtentOwner> {
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        if guard.next_endpoint_generation != self.preflight.endpoint_generation
            || guard.next_object_payload != self.preflight.object_payloads[0]
            || guard.total_pages != self.preflight.observed_total_pages
            || guard.endpoints[self.preflight.endpoint_index].is_some()
            || guard.activations[self.preflight.endpoint_index].is_some()
            || self
                .preflight
                .region_indices
                .iter()
                .any(|index| guard.regions[*index].is_some())
        {
            protected_endpoint_fail_stop();
        }
        for index in 0..REGION_COUNT {
            guard.regions[self.preflight.region_indices[index]] = Some(self.region_entries[index]);
        }
        guard.endpoints[self.preflight.endpoint_index] = Some(self.endpoint_entry);
        guard.next_endpoint_generation = self.next_endpoint_generation_after_commit;
        guard.next_object_payload = self.next_object_payload_after_commit;
        guard.total_pages = guard
            .total_pages
            .checked_add(self.preflight.page_count)
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        drop(guard);
        let pins = core::array::from_fn(|index| {
            ManuallyDrop::new(
                self.claims[index]
                    .take()
                    .unwrap_or_else(|| protected_endpoint_fail_stop())
                    .complete_publication_with_dependency_pin(),
            )
        });
        self.terminal = true;
        ProtectedEndpointRegistryOwnerV1 {
            endpoint_index: self.preflight.endpoint_index,
            endpoint_entry: self.endpoint_entry,
            region_entries: self.region_entries,
            pins,
            extent_owner: ManuallyDrop::new(extent_owner),
            phase: ProtectedEndpointOwnerPhaseV1::Hidden,
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }
}

impl Drop for ProtectedEndpointRegistryReservationV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.guard.take();
        for claim in self.claims.iter_mut().rev() {
            claim.take();
        }
    }
}

#[must_use = "protected registry owner must be retained or fully rolled back"]
struct ProtectedEndpointRegistryOwnerV1<ExtentOwner: ProtectedEndpointExtentCustodyV1> {
    endpoint_index: usize,
    endpoint_entry: EndpointRegistryEntryV1,
    region_entries: [RegionRegistryEntryV1; REGION_COUNT],
    pins: [ManuallyDrop<RegionPinV1>; REGION_COUNT],
    extent_owner: ManuallyDrop<ExtentOwner>,
    phase: ProtectedEndpointOwnerPhaseV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<ExtentOwner: ProtectedEndpointExtentCustodyV1> ProtectedEndpointRegistryOwnerV1<ExtentOwner> {
    fn projection(
        &self,
        region_index: usize,
        local_role: ProducerIsolatedSpscLocalRoleV1,
        namespace: NamespaceId,
    ) -> Option<CapTableUnpublishedProjectionV1> {
        let entry = *self.region_entries.get(region_index)?;
        if entry.object_kind != PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1
            || entry.region_role != (region_index + 1) as u16
        {
            return None;
        }
        let rights = protected_endpoint_region_rights_v1(entry.region_role, local_role as u16)?;
        let cap = Capability {
            res_id: entry.resource.0,
            rights,
            mac: make_mac(entry.resource.0, rights),
        };
        CapTableUnpublishedProjectionV1::new(cap, entry.authority, namespace, CapabilityDomain::PID)
    }

    fn resident_exact(&self) -> bool {
        if !self
            .extent_owner
            .resident_exact(&self.region_entries.map(|entry| entry.extent))
        {
            return false;
        }
        let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        if guard.endpoints.get(self.endpoint_index) != Some(&Some(self.endpoint_entry)) {
            return false;
        }
        for index in 0..REGION_COUNT {
            if guard
                .regions
                .get(self.endpoint_entry.region_indices[index] as usize)
                != Some(&Some(self.region_entries[index]))
                || self.region_entries[index].object_kind
                    != PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1
                || !self.pins[index].matches_authority_exact(
                    self.region_entries[index].resource,
                    self.region_entries[index].authority,
                )
            {
                return false;
            }
        }
        true
    }

    fn mark_visible_retained(&mut self) -> Result<(), ProtectedEndpointPrepareErrorV1> {
        if self.terminal
            || self.phase != ProtectedEndpointOwnerPhaseV1::Hidden
            || !self.resident_exact()
        {
            return Err(ProtectedEndpointPrepareErrorV1::ParticipantIdentity);
        }
        self.phase = ProtectedEndpointOwnerPhaseV1::VisibleRetained;
        Ok(())
    }

    fn rollback_hidden_in_place(&mut self) {
        if self.terminal || self.phase != ProtectedEndpointOwnerPhaseV1::Hidden {
            return;
        }
        self.release_resident_exact_in_place();
    }

    fn release_resident_exact_in_place(&mut self) {
        let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        let activation = guard
            .activations
            .get(self.endpoint_index)
            .copied()
            .flatten();
        let activation_shape_is_exact = match self.phase {
            ProtectedEndpointOwnerPhaseV1::Hidden => activation.is_none(),
            ProtectedEndpointOwnerPhaseV1::VisibleRetained => activation.is_some_and(|record| {
                record.endpoint_index == self.endpoint_index
                    && record.endpoint_entry == self.endpoint_entry
                    && record.region_entries == self.region_entries
            }),
        };
        if guard.endpoints.get(self.endpoint_index) != Some(&Some(self.endpoint_entry))
            || !activation_shape_is_exact
            || self
                .region_entries
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    guard
                        .regions
                        .get(self.endpoint_entry.region_indices[index] as usize)
                        != Some(&Some(*entry))
                })
            || guard.total_pages < self.endpoint_entry.page_count as usize
        {
            protected_endpoint_fail_stop();
        }
        drop(guard);
        // The registry entries are the capacity reservation. Keep them
        // occupied until all exact region RES claims, page-group authority,
        // and physical allocation owners have been released. A panic or
        // fail-stop after this point must not retry a moved owner.
        self.terminal = true;
        for index in (0..REGION_COUNT).rev() {
            let mut pin = ManuallyDrop::new(unsafe { ManuallyDrop::take(&mut self.pins[index]) });
            if pin
                .release_owned_resource_exact(
                    self.region_entries[index].resource,
                    self.region_entries[index].authority_pid,
                )
                .is_err()
            {
                protected_endpoint_fail_stop();
            }
        }
        let extent_owner = unsafe { ManuallyDrop::take(&mut self.extent_owner) };
        drop(extent_owner);
        let mut guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        let activation = guard
            .activations
            .get(self.endpoint_index)
            .copied()
            .flatten();
        let activation_shape_is_exact = match self.phase {
            ProtectedEndpointOwnerPhaseV1::Hidden => activation.is_none(),
            ProtectedEndpointOwnerPhaseV1::VisibleRetained => activation.is_some_and(|record| {
                record.endpoint_index == self.endpoint_index
                    && record.endpoint_entry == self.endpoint_entry
                    && record.region_entries == self.region_entries
            }),
        };
        if guard.endpoints.get(self.endpoint_index) != Some(&Some(self.endpoint_entry))
            || !activation_shape_is_exact
            || self
                .region_entries
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    guard
                        .regions
                        .get(self.endpoint_entry.region_indices[index] as usize)
                        != Some(&Some(*entry))
                })
            || guard.total_pages < self.endpoint_entry.page_count as usize
        {
            protected_endpoint_fail_stop();
        }
        guard.endpoints[self.endpoint_index] = None;
        guard.activations[self.endpoint_index] = None;
        for index in (0..REGION_COUNT).rev() {
            guard.regions[self.endpoint_entry.region_indices[index] as usize] = None;
        }
        guard.total_pages -= self.endpoint_entry.page_count as usize;
    }
}

impl<ExtentOwner: ProtectedEndpointExtentCustodyV1> Drop
    for ProtectedEndpointRegistryOwnerV1<ExtentOwner>
{
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        match self.phase {
            ProtectedEndpointOwnerPhaseV1::Hidden => self.rollback_hidden_in_place(),
            ProtectedEndpointOwnerPhaseV1::VisibleRetained => {
                self.terminal = true;
                protected_endpoint_fail_stop();
            }
        }
    }
}

/// Architecture-neutral, still-reversible prefix handed to an exact
/// unpublished-root mapping adapter.
///
/// Callers must perform their architecture availability/capacity preflight
/// before constructing this value. Construction pins the four live PHYS_PAGE
/// groups and derives their descriptors, but does not mutate either target
/// page table, MappingLease registry, EventTx, CapTable, or endpoint registry.
#[must_use = "architecture preparation must become two exact mapping effects or roll back"]
pub(crate) struct ProtectedEndpointArchitecturePreparationV1<
    'generation,
    AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1,
> {
    producer_binding: CapTableUnpublishedGenerationBindingV1<'generation>,
    consumer_binding: CapTableUnpublishedGenerationBindingV1<'generation>,
    cap_preflight: CapTableUnpublishedEndpointPairPreflightV1,
    registry_preflight: ProtectedEndpointRegistryPreflightV1,
    plan: ProtectedEndpointPlanV1,
    extent_owner: ProtectedEndpointExtentOwnerV1<AllocationOwner>,
    mapping_specs: [ProtectedEndpointMappingLeaseSpecV1; TARGET_COUNT],
}

impl<AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1>
    ProtectedEndpointArchitecturePreparationV1<'_, AllocationOwner>
{
    pub(crate) const fn mapping_specs(
        &self,
    ) -> [ProtectedEndpointMappingLeaseSpecV1; TARGET_COUNT] {
        self.mapping_specs
    }

    pub(crate) fn extent_authority_resident_exact(&self) -> bool {
        self.extent_owner.resident_exact(&self.plan.extents)
    }
}

/// Prepare the common compact authority prefix from two exact borrowed
/// CapTable-generation origins after an architecture adapter has proven that
/// both unpublished-root mutation journals can be acquired.
///
/// The bindings are move-only values whose constructors cannot be reached from
/// a raw PID or copied identity alone and reject identities reordered across
/// claim owners. This function therefore accepts no scalar identity fallback.
pub(crate) fn prepare_protected_endpoint_architecture_input_from_bindings_exact<
    'generation,
    AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1,
>(
    producer_binding: CapTableUnpublishedGenerationBindingV1<'generation>,
    consumer_binding: CapTableUnpublishedGenerationBindingV1<'generation>,
    plan: ProtectedEndpointPlanV1,
    allocation_owners: [AllocationOwner; REGION_COUNT],
) -> Result<
    ProtectedEndpointArchitecturePreparationV1<'generation, AllocationOwner>,
    ProtectedEndpointPrepareErrorV1,
> {
    let cap_preflight =
        preflight_unpublished_protected_endpoint_pair_exact(&producer_binding, &consumer_binding)
            .map_err(|_| ProtectedEndpointPrepareErrorV1::CapTablePreflight)?;
    let registry_preflight = preflight_registry(plan)?;
    let (plan, extent_owner) = prepare_extent_owner(
        plan,
        producer_binding.identity().full_pid(),
        registry_preflight.endpoint_generation,
        allocation_owners,
    )?;
    let producer_spec = mapping_spec(
        producer_binding.identity(),
        registry_preflight.endpoint_generation,
        plan.extents,
        plan.producer_ranges,
    )
    .ok_or(ProtectedEndpointPrepareErrorV1::InvalidPlan)?;
    let consumer_spec = mapping_spec(
        consumer_binding.identity(),
        registry_preflight.endpoint_generation,
        plan.extents,
        plan.consumer_ranges,
    )
    .ok_or(ProtectedEndpointPrepareErrorV1::InvalidPlan)?;
    Ok(ProtectedEndpointArchitecturePreparationV1 {
        producer_binding,
        consumer_binding,
        cap_preflight,
        registry_preflight,
        plan,
        extent_owner,
        mapping_specs: [producer_spec, consumer_spec],
    })
}

/// Own every hidden effect created after the registry takes extent custody.
///
/// Rust's default local-variable unwind order would drop `registry` first,
/// returning extent/RES authority before the two target mappings are removed.
/// This owner fixes the dependency order for every ordinary return from the
/// post-registry suffix, including future validation branches.
struct ProtectedEndpointPostRegistryHiddenPrefixV1<Mappings, Events, Registry> {
    mappings: Option<Mappings>,
    events: Option<Events>,
    registry: Option<Registry>,
}

impl<Mappings, Events, Registry>
    ProtectedEndpointPostRegistryHiddenPrefixV1<Mappings, Events, Registry>
{
    fn new(mappings: Mappings, events: Events, registry: Registry) -> Self {
        Self {
            mappings: Some(mappings),
            events: Some(events),
            registry: Some(registry),
        }
    }

    fn into_parts(mut self) -> (Mappings, Events, Registry) {
        let mappings = self
            .mappings
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        let events = self
            .events
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        let registry = self
            .registry
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        (mappings, events, registry)
    }
}

impl<Mappings, Events, Registry> Drop
    for ProtectedEndpointPostRegistryHiddenPrefixV1<Mappings, Events, Registry>
{
    fn drop(&mut self) {
        drop(self.mappings.take());
        drop(self.events.take());
        drop(self.registry.take());
    }
}

/// Complete the hidden endpoint prefix from two architecture-owned exact
/// mapping journals. No single-target publication surface exists.
pub(crate) fn compose_protected_endpoint_hidden<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    AllocationOwner: ProtectedEndpointContiguousAllocationCustodyV1,
>(
    preparation: ProtectedEndpointArchitecturePreparationV1<'_, AllocationOwner>,
    mapping_effects: [ProtectedEndpointMappingEffectOwnerV1<ArchitectureOwner>; TARGET_COUNT],
) -> Result<
    ProtectedEndpointOwnerV1<ArchitectureOwner, ProtectedEndpointExtentOwnerV1<AllocationOwner>>,
    ProtectedEndpointPrepareErrorV1,
> {
    if mapping_effects[0].spec() != preparation.mapping_specs[0]
        || mapping_effects[1].spec() != preparation.mapping_specs[1]
        || !preparation.extent_authority_resident_exact()
    {
        return Err(ProtectedEndpointPrepareErrorV1::MappingLease);
    }
    let ProtectedEndpointArchitecturePreparationV1 {
        producer_binding,
        consumer_binding,
        cap_preflight,
        registry_preflight,
        plan,
        extent_owner,
        mapping_specs: _,
    } = preparation;
    let [producer_effect, consumer_effect] = mapping_effects;
    let producer_mapping = reserve_protected_endpoint_mapping_lease(producer_effect)
        .map_err(|_| ProtectedEndpointPrepareErrorV1::MappingLease)?
        .commit_hidden_infallible();
    let consumer_mapping = reserve_protected_endpoint_mapping_lease(consumer_effect)
        .map_err(|_| ProtectedEndpointPrepareErrorV1::MappingLease)?
        .commit_hidden_infallible();
    let mappings = [producer_mapping, consumer_mapping];

    let request_event = prepare_protected_endpoint_event(
        &producer_binding,
        &consumer_binding,
        plan.event_rate,
        plan.event_burst,
    )
    .map_err(|_| ProtectedEndpointPrepareErrorV1::EventTx)?
    .commit_hidden_infallible();
    let response_event = prepare_protected_endpoint_event(
        &consumer_binding,
        &producer_binding,
        plan.event_rate,
        plan.event_burst,
    )
    .map_err(|_| ProtectedEndpointPrepareErrorV1::EventTx)?
    .commit_hidden_infallible();
    let events = [request_event, response_event];

    let registry = reserve_registry(
        registry_preflight,
        plan,
        producer_binding.identity(),
        consumer_binding.identity(),
        &events,
        &mappings,
    )?
    .commit_hidden_infallible(extent_owner);
    let prefix = ProtectedEndpointPostRegistryHiddenPrefixV1::new(mappings, events, registry);

    let mut producer_projections: [Option<CapTableUnpublishedProjectionV1>; TARGET_CAP_COUNT] =
        [None; TARGET_CAP_COUNT];
    let mut consumer_projections: [Option<CapTableUnpublishedProjectionV1>; TARGET_CAP_COUNT] =
        [None; TARGET_CAP_COUNT];
    for index in 0..REGION_COUNT {
        producer_projections[index] = prefix
            .registry
            .as_ref()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .projection(
                index,
                ProducerIsolatedSpscLocalRoleV1::Producer,
                plan.producer_namespace,
            );
        consumer_projections[index] = prefix
            .registry
            .as_ref()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .projection(
                index,
                ProducerIsolatedSpscLocalRoleV1::Consumer,
                plan.consumer_namespace,
            );
    }
    let events = prefix
        .events
        .as_ref()
        .unwrap_or_else(|| protected_endpoint_fail_stop());
    let event_pairs = [
        (
            events[0].signal_capability(),
            events[0].receive_capability(),
            events[0].authority(),
        ),
        (
            events[1].receive_capability(),
            events[1].signal_capability(),
            events[1].authority(),
        ),
    ];
    for event_index in 0..EVENT_COUNT {
        let slot_index = REGION_COUNT + event_index;
        producer_projections[slot_index] = CapTableUnpublishedProjectionV1::new(
            event_pairs[event_index].0,
            event_pairs[event_index].2,
            plan.producer_namespace,
            CapabilityDomain::PID,
        );
        consumer_projections[slot_index] = CapTableUnpublishedProjectionV1::new(
            event_pairs[event_index].1,
            event_pairs[event_index].2,
            plan.consumer_namespace,
            CapabilityDomain::PID,
        );
    }
    if producer_projections.iter().any(Option::is_none)
        || consumer_projections.iter().any(Option::is_none)
    {
        return Err(ProtectedEndpointPrepareErrorV1::CapProjection);
    }
    let producer_projections = producer_projections
        .map(|projection| projection.unwrap_or_else(|| protected_endpoint_fail_stop()));
    let consumer_projections = consumer_projections
        .map(|projection| projection.unwrap_or_else(|| protected_endpoint_fail_stop()));
    let cap_slots = reserve_unpublished_protected_endpoint_pair_exact(
        cap_preflight,
        &producer_binding,
        &consumer_binding,
        &producer_projections,
        &consumer_projections,
    )
    .map_err(|_| ProtectedEndpointPrepareErrorV1::CapProjection)?
    .commit_hidden_infallible();
    let (mappings, events, registry) = prefix.into_parts();

    let owner = ProtectedEndpointOwnerV1 {
        participants: [producer_binding.identity(), consumer_binding.identity()],
        cap_slots: Some(cap_slots),
        mappings: Some(mappings),
        events: Some(events),
        registry: Some(registry),
        grant_set: None,
        bootinfo_bindings: None,
        active_commit_identity: None,
        phase: ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden,
        terminal: false,
        _not_send_sync: PhantomData,
    };
    if !owner.resident_exact() {
        protected_endpoint_fail_stop();
    }
    Ok(owner)
}

/// Shape of candidate positions supplied to each unpublished BootInfo builder.
///
/// Offsets name entries in that target's `BOOTREC_CAP_ARRAY`; they are not
/// CapTable slot indices. This scalar shape is not a reservation or authority:
/// T1b must reserve and write these exact positions before it can mint a write
/// receipt or enter `BootInfoSealed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointBootInfoGrantLayoutShapeV1 {
    cap_ranges: [[BootCapRangeV1; TARGET_CAP_COUNT]; TARGET_COUNT],
    cap_array_counts: [u32; TARGET_COUNT],
    grant_entry_indices: [u16; TARGET_COUNT],
}

impl ProtectedEndpointBootInfoGrantLayoutShapeV1 {
    pub(crate) fn try_new(
        cap_ranges: [[BootCapRangeV1; TARGET_CAP_COUNT]; TARGET_COUNT],
        cap_array_counts: [u32; TARGET_COUNT],
        grant_entry_indices: [u16; TARGET_COUNT],
    ) -> Option<Self> {
        if grant_entry_indices
            .iter()
            .any(|index| usize::from(*index) >= PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1)
        {
            return None;
        }
        for target_index in 0..TARGET_COUNT {
            let cap_count = cap_array_counts[target_index];
            if cap_count == 0
                || usize::try_from(cap_count).ok()?
                    > crate::cap::table::MAX_RESIDENT_CAPS_PER_PROC_V1
            {
                return None;
            }
            for (index, range) in cap_ranges[target_index].iter().copied().enumerate() {
                if range.count != 1
                    || range.offset >= cap_count
                    || (index != 0 && cap_ranges[target_index][index - 1].offset >= range.offset)
                {
                    return None;
                }
            }
        }
        Some(Self {
            cap_ranges,
            cap_array_counts,
            grant_entry_indices,
        })
    }

    const fn cap_ranges(self) -> [[BootCapRangeV1; TARGET_CAP_COUNT]; TARGET_COUNT] {
        self.cap_ranges
    }

    const fn grant_entry_indices(self) -> [u16; TARGET_COUNT] {
        self.grant_entry_indices
    }
}

/// Canonical dual-grant payload plus the exact local tokens that the two
/// unpublished BootInfo builders must place in their own cap arrays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProtectedEndpointBootGrantSetV1 {
    grants: [ProducerIsolatedSpscBootGrantV1; TARGET_COUNT],
    ordered_tokens: [[Capability; TARGET_CAP_COUNT]; TARGET_COUNT],
    endpoint_digest: [u8; 32],
    local_projection_digests: [[u8; 32]; TARGET_COUNT],
    grant_entry_indices: [u16; TARGET_COUNT],
}

impl ProtectedEndpointBootGrantSetV1 {
    fn write_requests(&self) -> Option<[BootInfoProtectedEndpointWriteRequestV1; TARGET_COUNT]> {
        let mut requests = [None; TARGET_COUNT];
        let mut index = 0;
        while index < TARGET_COUNT {
            requests[index] = BootInfoProtectedEndpointWriteRequestV1::try_new(
                self.grants[index].local_pid,
                self.grant_entry_indices[index],
                self.grants[index],
                self.ordered_tokens[index],
            )
            .ok();
            index += 1;
        }
        Some([requests[0]?, requests[1]?])
    }

    #[cfg(test)]
    const fn grants(&self) -> [ProducerIsolatedSpscBootGrantV1; TARGET_COUNT] {
        self.grants
    }
}

fn protected_endpoint_bootinfo_bindings_are_exact_v1(
    participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    grant_set: ProtectedEndpointBootGrantSetV1,
    bindings: [ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT],
) -> bool {
    let Some(requests) = grant_set.write_requests() else {
        return false;
    };
    for index in 0..TARGET_COUNT {
        let binding = bindings[index];
        let write = binding.write_receipt();
        let seal = binding.seal_binding();
        if !write.matches_request_exact(requests[index])
            || seal.full_pid() != participants[index].full_pid()
            || seal.root() != participants[index].root()
            || seal.root_generation() != participants[index].root_generation()
            || !seal.matches_write_receipt_exact(write)
            || binding.bootinfo_seal_digest() == [0; 32]
            || binding.binding_digest() == [0; 32]
            || write.endpoint_digest().as_bytes() != &grant_set.endpoint_digest
            || write.local_projection_digest().as_bytes()
                != &grant_set.local_projection_digests[index]
        {
            return false;
        }
    }
    bindings[0].binding_digest() != bindings[1].binding_digest()
        && bindings[0].write_receipt().post_content_digest()
            != bindings[1].write_receipt().post_content_digest()
}

fn update_protected_endpoint_digest_frame(hasher: &mut Sha256, tag: u16, payload: &[u8]) -> bool {
    let Ok(payload_len) = u32::try_from(payload.len()) else {
        return false;
    };
    hasher.update(tag.to_le_bytes());
    hasher.update(0u16.to_le_bytes());
    hasher.update(payload_len.to_le_bytes());
    hasher.update(payload);
    true
}

fn protected_endpoint_grant_tokens_are_exact(
    ordered_tokens: &[[Capability; TARGET_CAP_COUNT]; TARGET_COUNT],
) -> bool {
    for target_index in 0..TARGET_COUNT {
        let local_role = if target_index == 0 {
            ProducerIsolatedSpscLocalRoleV1::Producer
        } else {
            ProducerIsolatedSpscLocalRoleV1::Consumer
        };
        for token_index in 0..TARGET_CAP_COUNT {
            let token = ordered_tokens[target_index][token_index];
            let resource = ResId::new(token.res_id);
            if resource.payload() == 0
                || ordered_tokens[target_index][..token_index]
                    .iter()
                    .any(|prior| prior.res_id == token.res_id)
                || ordered_tokens[1 - target_index][token_index].res_id != token.res_id
            {
                return false;
            }
            let exact = if token_index < REGION_COUNT {
                resource.ty() == abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
                    && protected_endpoint_region_rights_are_exact_v1(
                        token.rights,
                        (token_index + 1) as u16,
                        local_role as u16,
                    )
            } else {
                let direction_role = if token_index == REGION_COUNT {
                    ProtectedEndpointRegionRoleV1::RequestData
                } else {
                    ProtectedEndpointRegionRoleV1::ResponseData
                };
                resource.ty() == abi::capability::EVENT_TX_RESOURCE_TYPE_V1
                    && protected_endpoint_eventtx_rights_are_exact_v1(
                        token.rights,
                        direction_role as u16,
                        local_role as u16,
                    )
            };
            if !exact {
                return false;
            }
        }
    }
    true
}

fn compose_protected_endpoint_boot_grant_set_exact(
    participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    endpoint_generation: u64,
    local_window_uvas: [u64; TARGET_COUNT],
    window_bytes: u64,
    layout: ProtectedEndpointBootInfoGrantLayoutShapeV1,
    extents: [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
    mapping_receipt_digests: [[u8; 32]; TARGET_COUNT],
    event_receipt_digests: [[u8; 32]; EVENT_COUNT],
    ordered_tokens: [[Capability; TARGET_CAP_COUNT]; TARGET_COUNT],
) -> Option<ProtectedEndpointBootGrantSetV1> {
    if participants[0] == participants[1]
        || participants.iter().any(|identity| {
            UnpublishedGenerationIdentityV1::try_new(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
            ) != Some(*identity)
        })
        || endpoint_generation == 0
        || endpoint_generation == u64::MAX
        || window_bytes == 0
        || window_bytes % MAPPING_LEASE_PAGE_SIZE_V1 != 0
        || local_window_uvas.iter().any(|window_uva| {
            *window_uva == 0
                || *window_uva % MAPPING_LEASE_PAGE_SIZE_V1 != 0
                || window_uva.checked_add(window_bytes).is_none()
        })
        || !extent_set_geometry_is_exact(&extents)
        || extents
            .iter()
            .any(|extent| extent.extent_generation == 0 || extent.extent_digest.is_zero())
        || mapping_receipt_digests
            .iter()
            .chain(event_receipt_digests.iter())
            .any(|digest| *digest == [0; 32])
        || !protected_endpoint_grant_tokens_are_exact(&ordered_tokens)
    {
        return None;
    }

    let cap_ranges = layout.cap_ranges();
    let mut grants = core::array::from_fn(|target_index| {
        let local_role = if target_index == 0 {
            ProducerIsolatedSpscLocalRoleV1::Producer
        } else {
            ProducerIsolatedSpscLocalRoleV1::Consumer
        };
        let peer_index = 1 - target_index;
        ProducerIsolatedSpscBootGrantV1 {
            version: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
            local_role: local_role as u16,
            flags: 0,
            endpoint_generation,
            local_pid: participants[target_index].full_pid(),
            peer_pid: participants[peer_index].full_pid(),
            local_window_uva: local_window_uvas[target_index],
            window_bytes,
            request_data: cap_ranges[target_index][0],
            request_control: cap_ranges[target_index][1],
            response_data: cap_ranges[target_index][2],
            response_control: cap_ranges[target_index][3],
            request_eventtx: cap_ranges[target_index][4],
            response_eventtx: cap_ranges[target_index][5],
            endpoint_digest: abi::proof::Digest256::zero(),
            local_projection_digest: abi::proof::Digest256::zero(),
            reserved0: [0; 8],
        }
    });

    let mut endpoint_hasher = Sha256::new();
    endpoint_hasher.update(PRODUCER_ISOLATED_SPSC_ENDPOINT_DIGEST_DOMAIN_V1);
    for grant in grants {
        let mut bytes = encode_producer_isolated_spsc_boot_grant_v1(grant);
        bytes[88..152].fill(0);
        endpoint_hasher.update(bytes);
    }
    for (index, extent) in extents.into_iter().enumerate() {
        if !update_protected_endpoint_digest_frame(
            &mut endpoint_hasher,
            (index + 1) as u16,
            &encode_protected_endpoint_contiguous_extent_v1(extent),
        ) {
            return None;
        }
    }
    for (index, digest) in mapping_receipt_digests
        .into_iter()
        .chain(event_receipt_digests)
        .enumerate()
    {
        if !update_protected_endpoint_digest_frame(
            &mut endpoint_hasher,
            (REGION_COUNT + index + 1) as u16,
            &digest,
        ) {
            return None;
        }
    }
    let mut identity_payload = [0u8; 32];
    identity_payload[0..4].copy_from_slice(&participants[0].full_pid().to_le_bytes());
    identity_payload[4..8].copy_from_slice(&participants[1].full_pid().to_le_bytes());
    identity_payload[8..16].copy_from_slice(&local_window_uvas[0].to_le_bytes());
    identity_payload[16..24].copy_from_slice(&local_window_uvas[1].to_le_bytes());
    identity_payload[24..32].copy_from_slice(&endpoint_generation.to_le_bytes());
    if !update_protected_endpoint_digest_frame(&mut endpoint_hasher, 0x0009, &identity_payload) {
        return None;
    }
    let endpoint_digest: [u8; 32] = endpoint_hasher.finalize().into();
    if endpoint_digest == [0; 32] {
        return None;
    }
    for grant in &mut grants {
        grant.endpoint_digest = abi::proof::Digest256::from_bytes(endpoint_digest);
    }
    let local_projection_digests = core::array::from_fn(|target_index| {
        *producer_isolated_spsc_local_projection_digest_v1(
            grants[target_index],
            ordered_tokens[target_index],
        )
        .as_bytes()
    });
    if local_projection_digests
        .iter()
        .any(|digest| *digest == [0; 32])
        || local_projection_digests[0] == local_projection_digests[1]
    {
        return None;
    }
    for target_index in 0..TARGET_COUNT {
        grants[target_index].local_projection_digest =
            abi::proof::Digest256::from_bytes(local_projection_digests[target_index]);
    }
    Some(ProtectedEndpointBootGrantSetV1 {
        grants,
        ordered_tokens,
        endpoint_digest,
        local_projection_digests,
        grant_entry_indices: layout.grant_entry_indices(),
    })
}

/// Non-decomposable retained owner for the complete hidden endpoint prefix.
///
/// Production cannot obtain this owner until the architecture effect adapter
/// and cohort commit-epoch compositor exist. Host Drop performs full reverse
/// rollback; there is no independent target-visible transition.
#[must_use = "protected endpoint custody must move into the cohort or roll back"]
pub(crate) struct ProtectedEndpointOwnerV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> {
    participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    cap_slots: Option<CapTableUnpublishedEndpointPairCustodyV1>,
    mappings: Option<[ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner>; TARGET_COUNT]>,
    events: Option<[ProtectedEndpointEventTxOwnerV1; EVENT_COUNT]>,
    registry: Option<ProtectedEndpointRegistryOwnerV1<ExtentOwner>>,
    grant_set: Option<ProtectedEndpointBootGrantSetV1>,
    bootinfo_bindings: Option<[ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT]>,
    active_commit_identity: Option<ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>>,
    phase: ProtectedEndpointSetOwnerPhaseV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[must_use = "prepared grants must be written and sealed for both unpublished targets or roll back"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "T1a grant custody is intentionally disconnected until the T1b dual BootInfo writer/seal bridge"
    )
)]
pub(crate) struct ProtectedEndpointBootGrantPreparedV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> {
    owner: ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
    grant_set: ProtectedEndpointBootGrantSetV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointLocalProjectionVerificationRequestV1 {
    local_pid: u32,
    grant: ProducerIsolatedSpscBootGrantV1,
    ordered_tokens: [Capability; TARGET_CAP_COUNT],
}

impl ProtectedEndpointLocalProjectionVerificationRequestV1 {
    pub(crate) const fn new(
        local_pid: u32,
        grant: ProducerIsolatedSpscBootGrantV1,
        ordered_tokens: [Capability; TARGET_CAP_COUNT],
    ) -> Self {
        Self {
            local_pid,
            grant,
            ordered_tokens,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtectedEndpointLocalProjectionVerificationErrorV1 {
    EndpointNotActive,
    ProjectionMismatch,
}

/// Policy-free failure boundary for the disconnected ABI verification adapter.
///
/// Neither variant grants retry, fallback, acceptance, or operation authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtectedEndpointLocalProjectionWireVerificationErrorV1 {
    InvalidRequest(ProtectedEndpointLocalProjectionValidationErrorV1),
    RetainedOwner(ProtectedEndpointLocalProjectionVerificationErrorV1),
}

fn protected_endpoint_local_projection_wire_request_exact_v1(
    request: AbiProtectedEndpointLocalProjectionVerificationRequestV1,
) -> Result<
    ProtectedEndpointLocalProjectionVerificationRequestV1,
    ProtectedEndpointLocalProjectionValidationErrorV1,
> {
    validate_protected_endpoint_local_projection_verification_request_v1(&request)?;
    Ok(ProtectedEndpointLocalProjectionVerificationRequestV1::new(
        request.local_pid,
        request.grant,
        request.ordered_tokens,
    ))
}

fn protected_endpoint_retained_local_projection_matches_exact_v1(
    request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
    retained_grant: ProducerIsolatedSpscBootGrantV1,
    retained_ordered_tokens: [Capability; TARGET_CAP_COUNT],
) -> bool {
    request.grant == retained_grant && request.ordered_tokens == retained_ordered_tokens
}

const fn protected_endpoint_local_projection_wire_receipt_exact_v1(
    local_pid: u32,
    endpoint_generation: u64,
    normative_endpoint_digest: [u8; 32],
    local_projection_digest: [u8; 32],
    verification_digest: [u8; 32],
) -> AbiProtectedEndpointLocalProjectionVerificationReceiptV1 {
    AbiProtectedEndpointLocalProjectionVerificationReceiptV1 {
        version: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1,
        size: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: 0,
        local_pid,
        reserved1: 0,
        endpoint_generation,
        normative_endpoint_digest: abi::proof::Digest256::from_bytes(normative_endpoint_digest),
        local_projection_digest: abi::proof::Digest256::from_bytes(local_projection_digest),
        verification_digest: abi::proof::Digest256::from_bytes(verification_digest),
    }
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>
{
    pub(crate) fn resident_exact(&self) -> bool {
        self.resident_exact_with_mapping_check(ProtectedEndpointMappingLeaseOwnerV1::resident_exact)
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn resident_exact_with_mapping_authority<Authority>(&self, authority: &Authority) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        self.resident_exact_with_mapping_check(|mapping| {
            mapping.resident_exact_with_authority(authority)
        })
    }

    fn resident_exact_with_mapping_check(
        &self,
        mut mapping_resident_exact: impl FnMut(
            &ProtectedEndpointMappingLeaseOwnerV1<ArchitectureOwner>,
        ) -> bool,
    ) -> bool {
        let Some(cap_slots) = self.cap_slots.as_ref() else {
            return false;
        };
        let Some(mappings) = self.mappings.as_ref() else {
            return false;
        };
        let Some(events) = self.events.as_ref() else {
            return false;
        };
        let Some(registry) = self.registry.as_ref() else {
            return false;
        };
        let cap_identities = cap_slots.identities();
        let registry_entry = registry.endpoint_entry;
        if cap_identities != self.participants
            || registry_entry.producer != self.participants[0]
            || registry_entry.consumer != self.participants[1]
            || mappings[0].spec().target() != self.participants[0]
            || mappings[1].spec().target() != self.participants[1]
            || mappings[0].spec().endpoint_generation() != registry_entry.endpoint_generation
            || mappings[1].spec().endpoint_generation() != registry_entry.endpoint_generation
            || events[0].source_pid() != self.participants[0].full_pid()
            || events[0].target_pid() != self.participants[1].full_pid()
            || events[1].source_pid() != self.participants[1].full_pid()
            || events[1].target_pid() != self.participants[0].full_pid()
            || !cap_slots.resident_exact()
            || !mappings.iter().all(&mut mapping_resident_exact)
            || !events
                .iter()
                .all(ProtectedEndpointEventTxOwnerV1::resident_exact)
            || !registry.resident_exact()
        {
            return false;
        }
        let caps = [
            cap_slots.producer_capabilities(),
            cap_slots.consumer_capabilities(),
        ];
        for target_index in 0..TARGET_COUNT {
            for region_index in 0..REGION_COUNT {
                if caps[target_index][region_index].res_id
                    != registry_entry.region_resources[region_index].0
                {
                    return false;
                }
            }
            if caps[target_index][REGION_COUNT].res_id != events[0].signal_capability().res_id
                || caps[target_index][REGION_COUNT + 1].res_id
                    != events[1].signal_capability().res_id
            {
                return false;
            }
        }
        match self.phase {
            ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden => {
                self.grant_set.is_none()
                    && self.bootinfo_bindings.is_none()
                    && self.active_commit_identity.is_none()
            }
            ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed => {
                self.grant_set
                    .zip(self.bootinfo_bindings)
                    .is_some_and(|(grant_set, bindings)| {
                        protected_endpoint_bootinfo_bindings_are_exact_v1(
                            self.participants,
                            grant_set,
                            bindings,
                        )
                    })
                    && self.active_commit_identity.is_none()
            }
            ProtectedEndpointSetOwnerPhaseV1::ActiveRetained => {
                self.grant_set
                    .zip(self.bootinfo_bindings)
                    .is_some_and(|(grant_set, bindings)| {
                        protected_endpoint_bootinfo_bindings_are_exact_v1(
                            self.participants,
                            grant_set,
                            bindings,
                        )
                    })
                    && self.active_commit_identity.is_some()
            }
        }
    }

    fn boot_grant_set_exact(
        &self,
        layout: ProtectedEndpointBootInfoGrantLayoutShapeV1,
    ) -> Option<ProtectedEndpointBootGrantSetV1> {
        if self.terminal
            || self.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden
            || !self.resident_exact()
        {
            return None;
        }
        let cap_slots = self.cap_slots.as_ref()?;
        let mappings = self.mappings.as_ref()?;
        let events = self.events.as_ref()?;
        let registry = self.registry.as_ref()?;
        let registry_entry = registry.endpoint_entry;
        let mapping_receipt_digests =
            core::array::from_fn(|index| mappings[index].receipt().receipt_digest());
        if core::array::from_fn::<_, TARGET_COUNT, _>(|index| mappings[index].receipt())
            != registry_entry.mapping_receipts
        {
            return None;
        }
        let event_receipt_digests = [
            events[0].canonical_receipt_digest_exact()?,
            events[1].canonical_receipt_digest_exact()?,
        ];
        let ordered_tokens = [
            cap_slots.producer_capabilities(),
            cap_slots.consumer_capabilities(),
        ];
        compose_protected_endpoint_boot_grant_set_exact(
            self.participants,
            registry_entry.endpoint_generation,
            registry_entry.local_window_uvas,
            registry_entry.window_bytes,
            layout,
            registry.region_entries.map(|entry| entry.extent),
            mapping_receipt_digests,
            event_receipt_digests,
            ordered_tokens,
        )
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1a exposes canonical dual grants while the T1b BootInfo writer/seal compositor remains disconnected"
        )
    )]
    fn prepare_bootinfo_grants_exact(
        self,
        layout: ProtectedEndpointBootInfoGrantLayoutShapeV1,
    ) -> Result<ProtectedEndpointBootGrantPreparedV1<ArchitectureOwner, ExtentOwner>, Self> {
        let Some(grant_set) = self.boot_grant_set_exact(layout) else {
            return Err(self);
        };
        Ok(ProtectedEndpointBootGrantPreparedV1 {
            owner: self,
            grant_set,
        })
    }

    fn endpoint_set_receipt_exact(&self) -> Option<ProtectedEndpointSetReceiptV1> {
        if !self.resident_exact() {
            return None;
        }
        self.endpoint_set_receipt_from_retained_components_exact()
    }

    fn endpoint_set_receipt_from_retained_components_exact(
        &self,
    ) -> Option<ProtectedEndpointSetReceiptV1> {
        self.endpoint_set_receipt_for_components_exact(self.grant_set?, self.bootinfo_bindings?)
    }

    fn endpoint_set_receipt_for_components_exact(
        &self,
        grant_set: ProtectedEndpointBootGrantSetV1,
        bootinfo_bindings: [ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT],
    ) -> Option<ProtectedEndpointSetReceiptV1> {
        let cap_slots = self.cap_slots.as_ref()?;
        let mappings = self.mappings.as_ref()?;
        let events = self.events.as_ref()?;
        let registry = self.registry.as_ref()?;
        if !protected_endpoint_bootinfo_bindings_are_exact_v1(
            self.participants,
            grant_set,
            bootinfo_bindings,
        ) {
            return None;
        }
        let endpoint_generation = registry.endpoint_entry.endpoint_generation;
        if endpoint_generation == 0 {
            return None;
        }
        let target_projection_digests = cap_slots.target_projection_digests();
        if target_projection_digests
            .iter()
            .any(|digest| *digest == [0; 32])
        {
            return None;
        }

        let mut common = Sha256::new();
        common.update(PROTECTED_ENDPOINT_COMMON_BINDING_DIGEST_DOMAIN_V1);
        common.update(endpoint_generation.to_le_bytes());
        for identity in self.participants {
            update_endpoint_identity_digest(&mut common, identity);
        }
        for region in registry.region_entries {
            common.update(region.object_kind.to_le_bytes());
            common.update(region.endpoint_slot.to_le_bytes());
            common.update(region.endpoint_generation.to_le_bytes());
            common.update(region.authority_pid.to_le_bytes());
            common.update(region.producer_pid.to_le_bytes());
            common.update(region.consumer_pid.to_le_bytes());
            common.update(region.region_role.to_le_bytes());
            common.update(region.resource.0.to_le_bytes());
            common.update(region.authority.meta.owner.to_le_bytes());
            common.update(region.authority.meta.generation.to_le_bytes());
            common.update([region.authority.meta.key_id]);
            common.update([0u8]);
            common.update(region.authority.meta.expiry.to_le_bytes());
            common.update(region.authority.incarnation.to_le_bytes());
            update_extent_descriptor_digest(&mut common, region.extent);
        }
        for mapping in mappings {
            let receipt = mapping.receipt();
            common.update(receipt.lease_id().to_le_bytes());
            common.update(receipt.target_pid().to_le_bytes());
            common.update(receipt.endpoint_generation().to_le_bytes());
            common.update(receipt.page_count().to_le_bytes());
            common.update(receipt.receipt_digest());
            let spec = mapping.spec();
            for range in spec.ranges() {
                common.update(range.start_va.to_le_bytes());
                common.update(range.byte_len.to_le_bytes());
                common.update(range.required_perms.to_le_bytes());
                common.update(range.reserved0.to_le_bytes());
            }
            for span in spec.spans() {
                common.update(span.range_index.to_le_bytes());
                common.update(span.first_page_index.to_le_bytes());
                common.update(span.physical_base.to_le_bytes());
                common.update(span.page_count.to_le_bytes());
                common.update(span.actual_perms.to_le_bytes());
            }
        }
        for event in events {
            let authority = event.authority();
            common.update(event.event_id().to_le_bytes());
            common.update(event.generation().to_le_bytes());
            common.update(event.source_pid().to_le_bytes());
            common.update(event.target_pid().to_le_bytes());
            common.update(authority.meta.owner.to_le_bytes());
            common.update(authority.meta.generation.to_le_bytes());
            common.update([authority.meta.key_id]);
            common.update([0u8]);
            common.update(authority.meta.expiry.to_le_bytes());
            common.update(authority.incarnation.to_le_bytes());
        }
        let common_binding_digest: [u8; 32] = common.finalize().into();
        if common_binding_digest == [0; 32] {
            return None;
        }
        let mut set = Sha256::new();
        set.update(PROTECTED_ENDPOINT_SET_BINDING_DIGEST_DOMAIN_V1);
        set.update(endpoint_generation.to_le_bytes());
        for identity in self.participants {
            update_endpoint_identity_digest(&mut set, identity);
        }
        set.update(common_binding_digest);
        set.update(grant_set.endpoint_digest);
        for digest in grant_set.local_projection_digests {
            set.update(digest);
        }
        for binding in bootinfo_bindings {
            set.update(binding.write_receipt().write_digest().as_bytes());
            set.update(binding.bootinfo_seal_digest());
            set.update(binding.binding_digest());
        }
        for digest in target_projection_digests {
            set.update(digest);
        }
        let endpoint_set_digest: [u8; 32] = set.finalize().into();
        (endpoint_set_digest != [0; 32]).then_some(ProtectedEndpointSetReceiptV1 {
            participants: self.participants,
            endpoint_generation,
            common_binding_digest,
            normative_endpoint_digest: grant_set.endpoint_digest,
            local_projection_digests: grant_set.local_projection_digests,
            bootinfo_write_digests: bootinfo_bindings
                .map(|binding| *binding.write_receipt().write_digest().as_bytes()),
            bootinfo_seal_digests: bootinfo_bindings
                .map(ProtectedEndpointBootInfoSealBindingV1::bootinfo_seal_digest),
            bootinfo_binding_digests: bootinfo_bindings
                .map(ProtectedEndpointBootInfoSealBindingV1::binding_digest),
            target_projection_digests,
            endpoint_set_digest,
        })
    }

    /// Consume the complete endpoint owner into cohort auxiliary custody.
    /// No digest-only conversion exists.
    #[cfg(any(target_arch = "x86_64", test))]
    pub(crate) fn bind_for_generation_cohort(
        self,
    ) -> Result<ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>, Self> {
        if self.terminal || self.phase != ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed {
            return Err(self);
        }
        let Some(receipt) = self.endpoint_set_receipt_exact() else {
            return Err(self);
        };
        Ok(ProtectedEndpointSetBindingV1 {
            owner: self,
            receipt,
        })
    }

    fn rollback_hidden_in_place(&mut self) {
        if self.terminal || self.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden {
            return;
        }
        self.cap_slots.take();
        self.mappings.take();
        self.events.take();
        self.registry.take();
        self.terminal = true;
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        receipt: ProtectedEndpointSetReceiptV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) {
        let exact_admissions = self
            .participants
            .iter()
            .enumerate()
            .all(|(index, identity)| {
                published_execution_generation_admission_for_pid_exact(identity.full_pid())
                    .is_some_and(|admission| {
                        admission.identity() == *identity
                            && admission.endpoint_set_digest() == receipt.endpoint_set_digest
                            && admission.bootinfo_seal_digest()
                                == receipt.bootinfo_seal_digests[index]
                    })
            });
        if self.terminal
            || self.phase != ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            || commit_identity.participant_count() != u8::try_from(TARGET_COUNT).unwrap_or(u8::MAX)
            || commit_identity.auxiliary_digest() != receipt.endpoint_set_digest
            || self.endpoint_set_receipt_exact() != Some(receipt)
            || !exact_admissions
        {
            protected_endpoint_fail_stop();
        }
        let cap_binding = self
            .cap_slots
            .as_ref()
            .and_then(|cap_slots| cap_slots.bind_endpoint_set_receipt_exact(receipt))
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        self.cap_slots
            .as_mut()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .mark_visible_retained(cap_binding)
            .unwrap_or_else(|_| protected_endpoint_fail_stop());
        for mapping in self
            .mappings
            .as_mut()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
        {
            mapping
                .mark_visible_retained(receipt.endpoint_set_digest)
                .unwrap_or_else(|_| protected_endpoint_fail_stop());
        }
        for event in self
            .events
            .as_mut()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
        {
            event
                .mark_visible_retained()
                .unwrap_or_else(|_| protected_endpoint_fail_stop());
        }
        self.registry
            .as_mut()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .mark_visible_retained()
            .unwrap_or_else(|_| protected_endpoint_fail_stop());
        self.active_commit_identity = Some(commit_identity);
        self.phase = ProtectedEndpointSetOwnerPhaseV1::ActiveRetained;
        if !self.resident_exact() {
            protected_endpoint_fail_stop();
        }
    }
}

/// Consume one complete hidden endpoint into the narrow dual-BootInfo typestate.
///
/// The returned owner exposes only the two exact write requests and an atomic
/// retained-seal pair bind. It cannot mint cohort custody from a scalar layout
/// or from one completed side.
pub(crate) fn prepare_protected_endpoint_bootinfo_pair_exact<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
>(
    owner: ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
    layout: ProtectedEndpointBootInfoGrantLayoutShapeV1,
) -> Result<
    ProtectedEndpointBootGrantPreparedV1<ArchitectureOwner, ExtentOwner>,
    ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
> {
    owner.prepare_bootinfo_grants_exact(layout)
}

/// Read-only, endpoint-derived preapply evidence for both exact participants.
///
/// This value carries no mutation, reservation, or rollback authority. The
/// architecture-private raw journal core may consume it only while its public
/// crate boundary has already moved the originating
/// [`ProtectedEndpointBootGrantPreparedV1`] by value into the same
/// `JournalReady` owner. A detached projection can never cross the first-byte
/// frontier.
#[derive(Eq, PartialEq)]
pub(crate) struct ProtectedEndpointBootInfoPairPreapplyV1 {
    participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    write_requests: [BootInfoProtectedEndpointWriteRequestV1; TARGET_COUNT],
}

impl ProtectedEndpointBootInfoPairPreapplyV1 {
    pub(crate) const fn participant_writes_exact(
        self,
    ) -> [(
        UnpublishedGenerationIdentityV1,
        BootInfoProtectedEndpointWriteRequestV1,
    ); TARGET_COUNT] {
        [
            (self.participants[0], self.write_requests[0]),
            (self.participants[1], self.write_requests[1]),
        ]
    }
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ProtectedEndpointBootGrantPreparedV1<ArchitectureOwner, ExtentOwner>
{
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1b exposes endpoint-derived dual preapply evidence only to the pending Phase 6 pair compositor"
        )
    )]
    pub(crate) fn preapply_pair_exact(&self) -> Option<ProtectedEndpointBootInfoPairPreapplyV1> {
        if self.owner.terminal
            || self.owner.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden
            || !self.owner.resident_exact()
        {
            return None;
        }
        let participants = self.owner.participants;
        let write_requests = self.grant_set.write_requests()?;
        let first = participants[0];
        let second = participants[1];
        let first_slot = first.full_pid() & abi::proc::PID_SLOT_MASK_V1;
        let second_slot = second.full_pid() & abi::proc::PID_SLOT_MASK_V1;
        if UnpublishedGenerationIdentityV1::try_new(
            first.full_pid(),
            first.root(),
            first.root_generation(),
            first.cap_table_owner_generation(),
        ) != Some(first)
            || UnpublishedGenerationIdentityV1::try_new(
                second.full_pid(),
                second.root(),
                second.root_generation(),
                second.cap_table_owner_generation(),
            ) != Some(second)
            || write_requests[0].full_pid() != first.full_pid()
            || write_requests[1].full_pid() != second.full_pid()
            || write_requests[0].grant().local_pid != first.full_pid()
            || write_requests[0].grant().peer_pid != second.full_pid()
            || write_requests[1].grant().local_pid != second.full_pid()
            || write_requests[1].grant().peer_pid != first.full_pid()
            || first.full_pid() == second.full_pid()
            || first_slot == second_slot
            || first.root() == second.root()
        {
            return None;
        }
        Some(ProtectedEndpointBootInfoPairPreapplyV1 {
            participants,
            write_requests,
        })
    }

    /// Consume the prepared endpoint before any participant-generation
    /// reclaim. This is the only ordinary pre-seal terminal exposed to the
    /// architecture pair compositors; it never returns partial endpoint
    /// custody or a retry handle.
    pub(crate) fn rollback_endpoint_first_infallible(mut self) {
        if self.owner.terminal
            || self.owner.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden
            || !self.owner.resident_exact()
        {
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        self.owner.rollback_hidden_in_place();
        if !self.owner.terminal {
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
    }

    /// Atomically bind both exact write receipts to the retained architecture
    /// seal owners. Both sources are borrowed, so any rejection returns this
    /// complete endpoint typestate while the caller still owns both generation
    /// rollback paths.
    #[cfg(any(target_arch = "x86_64", test))]
    pub(crate) fn bind_retained_bootinfo_seal_pair_exact<Source: BootInfoSealBindingSourceV1>(
        self,
        sources: [&Source; TARGET_COUNT],
        write_receipts: [BootInfoProtectedEndpointWriteReceiptV1; TARGET_COUNT],
    ) -> Result<ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>, Self> {
        let Some(bindings) = bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
            sources,
            self.owner.participants,
            write_receipts,
        ) else {
            return Err(self);
        };
        self.bind_bootinfo_seals_exact(bindings)
    }

    /// Atomically bind both retained AArch64 seals and derive the exact cohort
    /// auxiliary custody while the architecture batch authority is still
    /// retained.
    ///
    /// Every source, endpoint, mapping, and receipt check completes before the
    /// first `ProtectedEndpointSetOwnerPhaseV1` mutation. A rejection therefore
    /// returns the unchanged prepared owner, allowing the architecture adapter
    /// to roll back descriptors and bytes, release the batch authority, and
    /// then roll back the hidden endpoint. Success has no fallible suffix:
    /// `BootInfoSealed` and `ProtectedEndpointSetBindingV1` are materialized as
    /// one local transition.
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(crate) fn bind_retained_bootinfo_seal_pair_for_generation_cohort_with_mapping_authority_exact<
        Source: BootInfoSealBindingSourceV1,
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    >(
        mut self,
        authority: &Authority,
        sources: [&Source; TARGET_COUNT],
        write_receipts: [BootInfoProtectedEndpointWriteReceiptV1; TARGET_COUNT],
    ) -> Result<ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>, Self>{
        let Some(bindings) = bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
            sources,
            self.owner.participants,
            write_receipts,
        ) else {
            return Err(self);
        };
        if self.owner.terminal
            || self.owner.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden
            || !self.owner.resident_exact_with_mapping_authority(authority)
            || !protected_endpoint_bootinfo_bindings_are_exact_v1(
                self.owner.participants,
                self.grant_set,
                bindings,
            )
        {
            return Err(self);
        }
        let Some(receipt) = self
            .owner
            .endpoint_set_receipt_for_components_exact(self.grant_set, bindings)
        else {
            return Err(self);
        };

        self.owner.grant_set = Some(self.grant_set);
        self.owner.bootinfo_bindings = Some(bindings);
        self.owner.phase = ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed;
        Ok(ProtectedEndpointSetBindingV1 {
            owner: self.owner,
            receipt,
        })
    }

    #[cfg(any(target_arch = "x86_64", test))]
    fn bind_bootinfo_seals_exact(
        self,
        bindings: [ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT],
    ) -> Result<ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>, Self> {
        self.bind_bootinfo_seals_with_residency_exact(bindings, Self::owner_resident_exact)
    }

    #[cfg(any(target_arch = "x86_64", test))]
    fn owner_resident_exact(
        owner: &ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
    ) -> bool {
        owner.resident_exact()
    }

    #[cfg(any(target_arch = "x86_64", test))]
    fn bind_bootinfo_seals_with_residency_exact(
        mut self,
        bindings: [ProtectedEndpointBootInfoSealBindingV1; TARGET_COUNT],
        mut resident_exact: impl FnMut(
            &ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
        ) -> bool,
    ) -> Result<ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>, Self> {
        if self.owner.terminal
            || self.owner.phase != ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden
            || !resident_exact(&self.owner)
            || !protected_endpoint_bootinfo_bindings_are_exact_v1(
                self.owner.participants,
                self.grant_set,
                bindings,
            )
        {
            return Err(self);
        }
        self.owner.grant_set = Some(self.grant_set);
        self.owner.bootinfo_bindings = Some(bindings);
        self.owner.phase = ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed;
        if !resident_exact(&self.owner) {
            protected_endpoint_fail_stop();
        }
        Ok(self.owner)
    }
}

fn update_endpoint_identity_digest(hasher: &mut Sha256, identity: UnpublishedGenerationIdentityV1) {
    hasher.update(identity.full_pid().to_le_bytes());
    hasher.update(identity.root().to_le_bytes());
    hasher.update(identity.root_generation().to_le_bytes());
    hasher.update(identity.cap_table_owner_generation().to_le_bytes());
}

fn update_extent_descriptor_digest(
    hasher: &mut Sha256,
    extent: ProtectedEndpointContiguousExtentV1,
) {
    hasher.update(extent.version.to_le_bytes());
    hasher.update(extent.size.to_le_bytes());
    hasher.update(extent.region_role.to_le_bytes());
    hasher.update(extent.flags.to_le_bytes());
    hasher.update(extent.base_pfn.to_le_bytes());
    hasher.update(extent.page_count.to_le_bytes());
    hasher.update(extent.extent_generation.to_le_bytes());
    hasher.update(extent.extent_digest.as_bytes());
    hasher.update(extent.reserved0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProtectedEndpointSetReceiptV1 {
    participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    endpoint_generation: u64,
    common_binding_digest: [u8; 32],
    normative_endpoint_digest: [u8; 32],
    local_projection_digests: [[u8; 32]; TARGET_COUNT],
    bootinfo_write_digests: [[u8; 32]; TARGET_COUNT],
    bootinfo_seal_digests: [[u8; 32]; TARGET_COUNT],
    bootinfo_binding_digests: [[u8; 32]; TARGET_COUNT],
    target_projection_digests: [[u8; 32]; TARGET_COUNT],
    endpoint_set_digest: [u8; 32],
}

impl ProtectedEndpointSetReceiptV1 {
    pub(crate) const fn participants(self) -> [UnpublishedGenerationIdentityV1; TARGET_COUNT] {
        self.participants
    }

    pub(crate) const fn target_projection_digests(self) -> [[u8; 32]; TARGET_COUNT] {
        self.target_projection_digests
    }

    pub(crate) const fn endpoint_set_digest(self) -> [u8; 32] {
        self.endpoint_set_digest
    }
}

/// Cohort auxiliary custody retains the endpoint owner and its derived typed
/// receipt as one non-decomposable value.
#[must_use = "endpoint-set binding must move into the generation cohort"]
pub(crate) struct ProtectedEndpointSetBindingV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> {
    owner: ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>,
    receipt: ProtectedEndpointSetReceiptV1,
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>
{
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains the typed receipt projection for the pending BootInfo binding"
        )
    )]
    pub(crate) const fn receipt(&self) -> ProtectedEndpointSetReceiptV1 {
        self.receipt
    }

    pub(crate) fn resident_exact(&self) -> bool {
        self.owner.endpoint_set_receipt_exact() == Some(self.receipt)
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn resident_exact_with_mapping_authority<Authority>(&self, authority: &Authority) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        self.owner.resident_exact_with_mapping_authority(authority)
            && self
                .owner
                .endpoint_set_receipt_from_retained_components_exact()
                == Some(self.receipt)
    }

    fn bootinfo_sealed_exact(&self) -> bool {
        self.owner.phase == ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            && self.owner.active_commit_identity.is_none()
            && self.receipt.endpoint_set_digest != [0; 32]
            && self.resident_exact()
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn bootinfo_sealed_exact_with_mapping_authority<Authority>(
        &self,
        authority: &Authority,
    ) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        self.owner.phase == ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            && self.owner.active_commit_identity.is_none()
            && self.receipt.endpoint_set_digest != [0; 32]
            && self.resident_exact_with_mapping_authority(authority)
    }

    fn active_retained_exact(&self) -> bool {
        self.owner.phase == ProtectedEndpointSetOwnerPhaseV1::ActiveRetained
            && self.owner.active_commit_identity.is_some()
            && self.resident_exact()
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact auxiliary rollback for the pending Phase 6 N=2 compositor"
        )
    )]
    pub(crate) fn rollback_before_selector_infallible(mut self) {
        if !self.resident_exact()
            || self.owner.phase != ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            || self.owner.active_commit_identity.is_some()
        {
            protected_endpoint_fail_stop();
        }
        self.owner.grant_set.take();
        self.owner.bootinfo_bindings.take();
        self.owner.phase = ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden;
        self.owner.rollback_hidden_in_place();
        if !self.owner.terminal {
            protected_endpoint_fail_stop();
        }
    }
}

/// The byte-range calculation is subordinate to actual operation admission.
/// It never authenticates a copied token or produces a runtime receipt.
#[cfg(any(target_arch = "aarch64", test))]
fn protected_endpoint_region_cache_range_exact_v1(
    region: RegionRegistryEntryV1,
    local_role: u16,
    token: Capability,
    offset: u64,
    len: u64,
    operation: u64,
) -> Option<(u64, usize, abi::cache::CacheMaintOp)> {
    use abi::cache::CacheMaintOp;
    let operation = CacheMaintOp::from_raw(u32::try_from(operation).ok()?)?;
    let rights = protected_endpoint_region_rights_v1(region.region_role, local_role)?;
    let writable = rights & abi::capability::Rights::W.bits() != 0;
    if region.object_kind != PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1
        || region.resource.ty() != abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        || token.res_id != region.resource.0
        || token.rights != rights
        || region.endpoint_generation == 0
        || region.extent.extent_generation == 0
        || region.extent.extent_digest.is_zero()
        || len == 0
        || !matches!(
            (operation, writable),
            (CacheMaintOp::Flush, true) | (CacheMaintOp::Invalidate, false)
        )
    {
        return None;
    }
    let bytes = u64::from(region.extent.page_count).checked_mul(MAPPING_LEASE_PAGE_SIZE_V1)?;
    let end = offset.checked_add(len)?;
    if bytes == 0 || end > bytes {
        return None;
    }
    // Every region is page-aligned and page-sized. Cache-line rounding by
    // the existing architecture helper stays inside this same region.
    let base = u64::from(region.extent.base_pfn).checked_mul(MAPPING_LEASE_PAGE_SIZE_V1)?;
    let physical = base.checked_add(offset)?;
    physical.checked_add(len)?;
    Some((physical, usize::try_from(len).ok()?, operation))
}

/// Execute a cache operation only while both actual PID generations retain
/// their endpoint. Config operation guards prevent the pair terminal from
/// reaching CapSlot, mapping, registry, or extent teardown. This is an action
/// admission, separate from syscall 631's copy-only correlation receipt.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn with_activated_region_cache_range_exact_v1<T>(
    caller_pid: u32,
    token: Capability,
    offset: u64,
    len: u64,
    operation: u64,
    execute: impl FnOnce(u64, usize, abi::cache::CacheMaintOp) -> T,
) -> Option<T> {
    let record = {
        let registry = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        let mut matches = registry
            .activations
            .iter()
            .flatten()
            .copied()
            .filter(|record| {
                record
                    .receipt
                    .participants
                    .iter()
                    .any(|identity| identity.full_pid() == caller_pid)
                    && record
                        .region_entries
                        .iter()
                        .any(|region| region.resource.0 == token.res_id)
            });
        let record = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        record
    };
    let _producer_operation = crate::sched::config::begin_runtime_generation_operation(
        record.receipt.participants[0].full_pid(),
    )?;
    let _consumer_operation = crate::sched::config::begin_runtime_generation_operation(
        record.receipt.participants[1].full_pid(),
    )?;
    // Re-read actual CapSlots, publication epochs, PID domains, RES
    // incarnations/MACs, mapping leases and the published common selector
    // after acquiring both guards. Protected region mutations have no generic
    // claim/transfer/revoke/map path; pair teardown must drain these guards.
    protected_endpoint_pair_activation_live_witnesses_exact_v1(record)?;
    let local_index = record
        .receipt
        .participants
        .iter()
        .position(|identity| identity.full_pid() == caller_pid)?;
    let region_index = record
        .region_entries
        .iter()
        .position(|region| region.resource.0 == token.res_id)?;
    if record.grant_set.ordered_tokens[local_index][region_index] != token {
        return None;
    }
    let (physical, len, operation) = protected_endpoint_region_cache_range_exact_v1(
        record.region_entries[region_index],
        record.grant_set.grants[local_index].local_role,
        token,
        offset,
        len,
        operation,
    )?;
    Some(execute(physical, len, operation))
}

fn protected_endpoint_pair_activation_structural_witnesses_exact_v1(
    record: ProtectedEndpointPairActivationRecordV1,
    registration: ProtectedEndpointPairActivationRegistrationExpectationV1,
) -> Option<[crate::cap::table::CapTableProtectedEndpointLocalProjectionWitnessV1; TARGET_COUNT]> {
    protected_endpoint_pair_activation_with_authority_exact_v1(
        record,
        registration,
        |resource, authority| RES_TABLE.authority_snapshot_of(resource) == Some(authority),
        |index| {
            record
                .cap_table
                .revalidate_local_projection_exact(index, &record.grant_set.ordered_tokens[index])
        },
    )
}

fn protected_endpoint_pair_activation_with_authority_exact_v1(
    record: ProtectedEndpointPairActivationRecordV1,
    registration: ProtectedEndpointPairActivationRegistrationExpectationV1,
    mut resource_matches: impl FnMut(ResId, ResAuthoritySnapshotV1) -> bool,
    mut projection: impl FnMut(
        usize,
    ) -> Option<
        crate::cap::table::CapTableProtectedEndpointLocalProjectionWitnessV1,
    >,
) -> Option<[crate::cap::table::CapTableProtectedEndpointLocalProjectionWitnessV1; TARGET_COUNT]> {
    if record.endpoint_index >= PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1
        || record.endpoint_entry.endpoint_generation == 0
        || record.endpoint_entry.phase != ENDPOINT_PHASE_PROJECTED_HIDDEN_V1
        || record.endpoint_entry.producer != record.receipt.participants[0]
        || record.endpoint_entry.consumer != record.receipt.participants[1]
        || record.endpoint_entry.endpoint_generation != record.receipt.endpoint_generation
        || record.cap_table.identities() != record.receipt.participants
        || record.grant_set.endpoint_digest != record.receipt.normative_endpoint_digest
        || record.grant_set.local_projection_digests != record.receipt.local_projection_digests
        || record.receipt.endpoint_set_digest == [0; 32]
        || record.common_auxiliary_binding_digest == [0; 32]
        || record.commit_identity.participant_count() != u8::try_from(TARGET_COUNT).ok()?
        || record.commit_identity.auxiliary_digest() != record.receipt.endpoint_set_digest
        || protected_endpoint_common_pair_auxiliary_digest_exact_v1(
            record.receipt,
            record.cap_table.identities(),
        ) != Some(record.common_auxiliary_binding_digest)
        || !protected_endpoint_bootinfo_bindings_are_exact_v1(
            record.receipt.participants,
            record.grant_set,
            record.bootinfo_bindings,
        )
    {
        return None;
    }
    {
        let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        if guard.endpoints.get(record.endpoint_index) != Some(&Some(record.endpoint_entry))
            || record
                .region_entries
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    guard
                        .regions
                        .get(record.endpoint_entry.region_indices[index] as usize)
                        != Some(&Some(*entry))
                        || entry.endpoint_slot != record.endpoint_index as u16
                        || entry.endpoint_generation != record.endpoint_entry.endpoint_generation
                        || entry.resource != record.endpoint_entry.region_resources[index]
                })
            || match registration {
                ProtectedEndpointPairActivationRegistrationExpectationV1::Absent => {
                    guard.activations.get(record.endpoint_index) != Some(&None)
                }
                ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact => {
                    guard.activations.get(record.endpoint_index) != Some(&Some(record))
                }
            }
        {
            return None;
        }
    }
    if record.region_entries.iter().any(|entry| {
        entry.object_kind != PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1
            || entry.authority_pid != record.receipt.participants[0].full_pid()
            || !resource_matches(entry.resource, entry.authority)
            || entry.extent.extent_generation == 0
            || entry.extent.extent_digest.is_zero()
    }) || !protected_endpoint_mapping_pair_receipts_resident_exact_v1(
        record.endpoint_entry.mapping_receipts,
        record.receipt.participants,
        record.receipt.endpoint_generation,
    ) {
        return None;
    }
    let witnesses = [projection(0)?, projection(1)?];
    Some(witnesses)
}

fn protected_endpoint_pair_activation_live_witnesses_exact_v1(
    record: ProtectedEndpointPairActivationRecordV1,
) -> Option<[crate::cap::table::CapTableProtectedEndpointLocalProjectionWitnessV1; TARGET_COUNT]> {
    let witnesses = protected_endpoint_pair_activation_structural_witnesses_exact_v1(
        record,
        ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact,
    )?;
    for (index, witness) in witnesses.iter().enumerate() {
        let admission = published_execution_generation_admission_for_pid_exact(
            record.receipt.participants[index].full_pid(),
        )?;
        if witness.identity() != record.receipt.participants[index]
            || witness.target_index() != u8::try_from(index).ok()?
            || witness.residency_digest() == [0; 32]
            || admission.identity() != record.receipt.participants[index]
            || admission.endpoint_set_digest() != record.receipt.endpoint_set_digest
            || admission.bootinfo_seal_digest() != record.receipt.bootinfo_seal_digests[index]
        {
            return None;
        }
    }
    Some(witnesses)
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>
{
    #[cfg(any(not(target_arch = "aarch64"), test))]
    fn staged_activation_record_exact(
        &self,
        common_auxiliary_binding_digest: [u8; 32],
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) -> Option<ProtectedEndpointPairActivationRecordV1> {
        self.staged_activation_record_after_bootinfo_residency_exact(
            self.bootinfo_sealed_exact(),
            common_auxiliary_binding_digest,
            commit_identity,
        )
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn staged_activation_record_with_mapping_authority_exact<Authority>(
        &self,
        authority: &Authority,
        common_auxiliary_binding_digest: [u8; 32],
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) -> Option<ProtectedEndpointPairActivationRecordV1>
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        self.staged_activation_record_after_bootinfo_residency_exact(
            self.bootinfo_sealed_exact_with_mapping_authority(authority),
            common_auxiliary_binding_digest,
            commit_identity,
        )
    }

    fn staged_activation_record_after_bootinfo_residency_exact(
        &self,
        bootinfo_sealed_exact: bool,
        common_auxiliary_binding_digest: [u8; 32],
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) -> Option<ProtectedEndpointPairActivationRecordV1> {
        if !bootinfo_sealed_exact
            || common_auxiliary_binding_digest == [0; 32]
            || commit_identity.participant_count() != u8::try_from(TARGET_COUNT).ok()?
            || commit_identity.auxiliary_digest() != self.receipt.endpoint_set_digest
            || self.receipt.participants.iter().any(|identity| {
                published_execution_generation_admission_for_pid_exact(identity.full_pid())
                    .is_some()
            })
        {
            return None;
        }
        let registry = self.owner.registry.as_ref()?;
        let cap_table = self
            .owner
            .cap_slots
            .as_ref()?
            .staged_activation_snapshot_exact(self.receipt)?;
        let record = ProtectedEndpointPairActivationRecordV1 {
            endpoint_index: registry.endpoint_index,
            endpoint_entry: registry.endpoint_entry,
            region_entries: registry.region_entries,
            receipt: self.receipt,
            grant_set: self.owner.grant_set?,
            bootinfo_bindings: self.owner.bootinfo_bindings?,
            commit_identity,
            cap_table,
            common_auxiliary_binding_digest,
        };
        protected_endpoint_pair_activation_structural_witnesses_exact_v1(
            record,
            ProtectedEndpointPairActivationRegistrationExpectationV1::Absent,
        )?;
        Some(record)
    }
}

/// Verify one activated local BootInfo projection from immutable registry
/// correlation plus fresh live CapTable/RES/MappingLease observations.
///
/// This operation returns proof-false correlation only. It does not expose or
/// transfer the retained pair owner and cannot authorize an endpoint action.
pub(crate) fn verify_activated_local_projection_wire_exact_v1(
    caller_pid: u32,
    request: AbiProtectedEndpointLocalProjectionVerificationRequestV1,
) -> Result<
    AbiProtectedEndpointLocalProjectionVerificationReceiptV1,
    ProtectedEndpointLocalProjectionWireVerificationErrorV1,
> {
    let internal = protected_endpoint_local_projection_wire_request_exact_v1(request)
        .map_err(ProtectedEndpointLocalProjectionWireVerificationErrorV1::InvalidRequest)?;
    if caller_pid == 0 || internal.local_pid != caller_pid {
        return Err(
            ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
            ),
        );
    }
    let record = {
        let guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        let mut matches = guard
            .activations
            .iter()
            .flatten()
            .copied()
            .filter(|record| {
                record
                    .receipt
                    .participants
                    .iter()
                    .any(|identity| identity.full_pid() == caller_pid)
            });
        let record = matches.next().ok_or(
            ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                ProtectedEndpointLocalProjectionVerificationErrorV1::EndpointNotActive,
            ),
        )?;
        if matches.next().is_some() {
            return Err(
                ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                    ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
                ),
            );
        }
        record
    };
    let witnesses = protected_endpoint_pair_activation_live_witnesses_exact_v1(record).ok_or(
        ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
        ),
    )?;
    let local_index = record
        .receipt
        .participants
        .iter()
        .position(|identity| identity.full_pid() == caller_pid)
        .ok_or(
            ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
            ),
        )?;
    if !protected_endpoint_retained_local_projection_matches_exact_v1(
        &internal,
        record.grant_set.grants[local_index],
        record.grant_set.ordered_tokens[local_index],
    ) {
        return Err(
            ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
            ),
        );
    }
    let admission = published_execution_generation_admission_for_pid_exact(caller_pid).ok_or(
        ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
            ProtectedEndpointLocalProjectionVerificationErrorV1::EndpointNotActive,
        ),
    )?;
    let cap_table_residency_digest = witnesses[local_index].residency_digest();
    let identity = record.receipt.participants[local_index];
    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_LOCAL_VERIFICATION_DIGEST_DOMAIN_V1);
    update_endpoint_identity_digest(&mut hasher, identity);
    hasher.update(record.receipt.endpoint_generation.to_le_bytes());
    hasher.update(record.receipt.endpoint_set_digest);
    hasher.update(record.receipt.normative_endpoint_digest);
    hasher.update(record.receipt.local_projection_digests[local_index]);
    hasher.update(record.receipt.bootinfo_write_digests[local_index]);
    hasher.update(record.receipt.bootinfo_seal_digests[local_index]);
    hasher.update(record.receipt.bootinfo_binding_digests[local_index]);
    hasher.update(record.receipt.target_projection_digests[local_index]);
    hasher.update(cap_table_residency_digest);
    hasher.update(record.commit_identity.commit_epoch().to_le_bytes());
    hasher.update([record.commit_identity.participant_count()]);
    hasher.update(record.commit_identity.participant_digest());
    hasher.update(record.commit_identity.auxiliary_digest());
    hasher.update(admission.runnable_epoch().to_le_bytes());
    hasher.update(admission.admission_digest());
    hasher.update(encode_producer_isolated_spsc_boot_grant_v1(internal.grant));
    for token in internal.ordered_tokens {
        hasher.update(token.res_id.to_le_bytes());
        hasher.update(token.rights.to_le_bytes());
        hasher.update(token.mac.to_le_bytes());
    }
    let verification_digest: [u8; 32] = hasher.finalize().into();
    if verification_digest == [0; 32] {
        return Err(
            ProtectedEndpointLocalProjectionWireVerificationErrorV1::RetainedOwner(
                ProtectedEndpointLocalProjectionVerificationErrorV1::ProjectionMismatch,
            ),
        );
    }
    Ok(protected_endpoint_local_projection_wire_receipt_exact_v1(
        caller_pid,
        record.receipt.endpoint_generation,
        record.receipt.normative_endpoint_digest,
        record.receipt.local_projection_digests[local_index],
        verification_digest,
    ))
}

fn protected_endpoint_common_pair_auxiliary_digest_exact_v1(
    receipt: ProtectedEndpointSetReceiptV1,
    cap_table_participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
) -> Option<[u8; 32]> {
    if receipt.participants != cap_table_participants
        || receipt.endpoint_set_digest == [0; 32]
        || receipt
            .bootinfo_seal_digests
            .iter()
            .any(|digest| *digest == [0; 32])
        || receipt
            .participants
            .iter()
            .enumerate()
            .any(|(index, identity)| {
                UnpublishedGenerationIdentityV1::try_new(
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                    identity.cap_table_owner_generation(),
                ) != Some(*identity)
                    || receipt.participants[..index].contains(identity)
            })
    {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_COMMON_PAIR_AUXILIARY_DIGEST_DOMAIN_V1);
    hasher.update([u8::try_from(TARGET_COUNT).ok()?]);
    hasher.update(receipt.endpoint_set_digest);
    for identity in receipt.participants {
        update_endpoint_identity_digest(&mut hasher, identity);
    }
    for identity in cap_table_participants {
        update_endpoint_identity_digest(&mut hasher, identity);
    }
    for digest in receipt.bootinfo_seal_digests {
        hasher.update(digest);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    (digest != [0; 32]).then_some(digest)
}

fn protected_endpoint_common_pair_constructor_digest_exact_v1(
    endpoint_bootinfo_sealed_exact: bool,
    cap_table_hidden_resident_exact: bool,
    receipt: ProtectedEndpointSetReceiptV1,
    cap_table_participants: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
) -> Option<[u8; 32]> {
    if !endpoint_bootinfo_sealed_exact || !cap_table_hidden_resident_exact {
        return None;
    }
    protected_endpoint_common_pair_auxiliary_digest_exact_v1(receipt, cap_table_participants)
}

/// Private implementation seal for architecture-owned rollback completion.
mod protected_endpoint_pair_architecture_rollback_witness_seal {
    pub(super) trait Sealed {}

    /// Move-only call authority minted only by the parent common rollback
    /// terminal. The public type lets architecture implementations satisfy the
    /// trait signature without exposing a crate-wide constructor.
    #[must_use = "the common rollback consumer permit must be consumed immediately"]
    pub(crate) struct ProtectedEndpointCommonRollbackConsumerPermitV1 {
        _private: (),
    }

    impl ProtectedEndpointCommonRollbackConsumerPermitV1 {
        pub(super) const fn issue_for_common_terminal_exact() -> Self {
            Self { _private: () }
        }
    }

    #[cfg(all(target_arch = "x86_64", feature = "kernel-build"))]
    impl Sealed
        for crate::arch::x86_64::paging::
            X86ProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1
    {
    }

    #[cfg(all(target_arch = "aarch64", feature = "kernel-build"))]
    impl Sealed
        for crate::arch::aarch64::paging::
            AarchProtectedEndpointBootInfoPairArchitectureRollbackCompleteV1
    {
    }
}

pub(crate) use protected_endpoint_pair_architecture_rollback_witness_seal::ProtectedEndpointCommonRollbackConsumerPermitV1;

/// Sealed, move-only evidence that every architecture-owned pre-CAS effect
/// has been reversed for the exact common endpoint/CapTable pair.
///
/// The witness exposes no receipt or digest getter. Its only terminal borrows
/// the retained common auxiliary long enough to bind the exact concrete owners
/// before this module performs endpoint then CapTable rollback.
#[allow(private_bounds)]
pub(crate) trait ProtectedEndpointArchitecturePairRollbackCompleteV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
>: protected_endpoint_pair_architecture_rollback_witness_seal::Sealed
{
    fn consume_for_hidden_common_exact(
        self,
        auxiliary: &ProtectedEndpointCommonPairAuxiliaryCustodyV1<ArchitectureOwner, ExtentOwner>,
        permit: ProtectedEndpointCommonRollbackConsumerPermitV1,
    ) -> Result<(), Self>
    where
        Self: Sized;
}

/// Sole Phase 5 auxiliary owner for one protected endpoint and its exact
/// CapTable generation pair. Neither actual owner can be extracted or replaced
/// by a digest-only surrogate.
#[must_use = "the common endpoint/CapTable pair owner must cross the selector frontier intact"]
pub(crate) struct ProtectedEndpointCommonPairAuxiliaryCustodyV1<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> {
    endpoint: Option<ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>>,
    cap_table_pair: Option<CapTableCohortGenerationPairCustodyV1>,
    preparation_observation: Option<ProtectedEndpointCohortPreparationObservationV1>,
    activation: Option<ProtectedEndpointPairActivationRecordV1>,
    binding_digest: [u8; 32],
    phase: ProtectedEndpointCommonPairAuxiliaryPhaseV1,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Borrowed structural custody for every protected extent, without claiming
/// PTE coverage for roots outside the exact scan pair.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ProtectedEndpointExtentReadWitnessV1<'a> {
    mapping: &'a ProtectedEndpointMappingLeaseOwnerV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
    >,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ProtectedEndpointExtentReadWitnessV1<'_> {
    pub(crate) fn overlaps_physical(&self, physical: u64, len: u64) -> bool {
        self.mapping.spec().overlaps_physical(physical, len)
    }
}

/// A real retained projection borrowed only while its resident owner is locked.
/// Numeric counts/regions are data; this witness grants no mutation or DMA.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ProtectedEndpointMemoryReadWitnessV1<'a> {
    mapping: &'a ProtectedEndpointMappingLeaseOwnerV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
    >,
    pinned: &'a crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
    pair: &'a crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ProtectedEndpointMemoryReadWitnessV1<'_> {
    pub(crate) fn leaf_count(&self) -> Option<usize> {
        self.mapping
            .resident_in_pinned_pair_exact(self.pinned, self.pair)
            .then(|| self.mapping.spec().page_count() as usize)
    }
    pub(crate) fn overlaps(&self, va: u64, physical: u64, len: u64) -> bool {
        self.mapping.spec().overlaps(va, physical, len)
    }
    pub(crate) fn overlaps_physical(&self, physical: u64, len: u64) -> bool {
        self.mapping.spec().overlaps_physical(physical, len)
    }
    pub(crate) fn overlaps_export(
        &self,
        export: &crate::protected_endpoint::initial_export::InitialImageExportMemoryReadWitnessV1<
            '_,
        >,
    ) -> bool {
        let spec = self.mapping.spec();
        spec.ranges()
            .iter()
            .zip(spec.spans())
            .any(|(r, span)| export.overlaps(r.start_va, span.physical_base, r.byte_len))
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl<ExtentOwner: ProtectedEndpointExtentCustodyV1>
    ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >
{
    fn memory_bindings_exact(
        &self,
    ) -> Result<
        &[ProtectedEndpointMappingLeaseOwnerV1<
            crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        >; TARGET_COUNT],
        (),
    > {
        let endpoint = self.endpoint.as_ref().ok_or(())?;
        let cap_table = self.cap_table_pair.as_ref().ok_or(())?;
        let receipt = endpoint.receipt;
        // Preserve complete cohort/actual extent/RES/EventTx/CapTable/lease
        // structure without claiming PTE coverage for an unscanned peer.
        if self.phase != ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
            || self.preparation_observation.is_some()
            || endpoint.owner.phase != ProtectedEndpointSetOwnerPhaseV1::ActiveRetained
            || endpoint.owner.active_commit_identity.is_none()
            || !endpoint.owner.resident_exact_with_mapping_check(
                ProtectedEndpointMappingLeaseOwnerV1::retained_binding_exact,
            )
            || endpoint
                .owner
                .endpoint_set_receipt_from_retained_components_exact()
                != Some(receipt)
            || !cap_table.visible_retained_exact()
            || cap_table.identity_pair() != receipt.participants
            || protected_endpoint_common_pair_auxiliary_digest_exact_v1(
                receipt,
                cap_table.identity_pair(),
            ) != Some(self.binding_digest)
            || !self.activation.is_some_and(|record| {
                record.receipt == receipt
                    && protected_endpoint_pair_activation_live_witnesses_exact_v1(record).is_some()
            })
        {
            return Err(());
        }
        endpoint.owner.mappings.as_ref().ok_or(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn with_memory_cohort_set_read<R>(
    auxiliaries: &[&ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        crate::protected_endpoint::ProtectedEndpointExtentOwnerV1<
            crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1,
        >,
    >],
    contexts: &[crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1; 2],
    pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    callback: impl for<'a> FnOnce(
        [Option<ProtectedEndpointMemoryReadWitnessV1<'a>>; 2],
        &[ProtectedEndpointExtentReadWitnessV1<'a>],
    ) -> Result<R, ()>,
) -> Result<R, ()> {
    let mut extents: heapless::Vec<
        ProtectedEndpointExtentReadWitnessV1<'_>,
        { crate::arch::aarch64::cpu::MAX_CORE },
    > = heapless::Vec::new();
    let mut projections = [None, None];
    for auxiliary in auxiliaries {
        let mappings = auxiliary.memory_bindings_exact()?;
        // Both projection specs bind the same real retained endpoint extents.
        if mappings[0]
            .spec()
            .spans()
            .map(|s| (s.physical_base, s.page_count))
            != mappings[1]
                .spec()
                .spans()
                .map(|s| (s.physical_base, s.page_count))
        {
            return Err(());
        }
        extents
            .push(ProtectedEndpointExtentReadWitnessV1 {
                mapping: &mappings[0],
            })
            .map_err(|_| ())?;
        for (index, context) in contexts.iter().enumerate() {
            for mapping in mappings {
                if mapping.spec().target().full_pid() == context.pid() {
                    if projections[index].is_some()
                        || !mapping.resident_in_pinned_pair_exact(context, pair)
                    {
                        return Err(());
                    }
                    projections[index] = Some(ProtectedEndpointMemoryReadWitnessV1 {
                        mapping,
                        pinned: context,
                        pair,
                    });
                }
            }
        }
    }
    callback(projections, &extents)
}

/// Owned, authority-free snapshot taken while the AArch64 prepared
/// MappingLease pair and its original lifecycle guard are retained together.
/// The common cohort may compare this receipt while that guard is held without
/// re-entering the ordinary MappingLease mutation path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProtectedEndpointCohortPreparationObservationV1 {
    receipt: ProtectedEndpointSetReceiptV1,
    binding_digest: [u8; 32],
}

pub(crate) fn bind_protected_endpoint_common_pair_auxiliary_exact<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
>(
    endpoint: ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
    cap_table_pair: CapTableCohortGenerationPairCustodyV1,
) -> Result<
    ProtectedEndpointCommonPairAuxiliaryCustodyV1<ArchitectureOwner, ExtentOwner>,
    (
        ProtectedEndpointSetBindingV1<ArchitectureOwner, ExtentOwner>,
        CapTableCohortGenerationPairCustodyV1,
    ),
> {
    let receipt = endpoint.receipt;
    let pair_participants = cap_table_pair.identity_pair();
    let Some(binding_digest) = protected_endpoint_common_pair_constructor_digest_exact_v1(
        endpoint.bootinfo_sealed_exact(),
        cap_table_pair.hidden_resident_exact(),
        receipt,
        pair_participants,
    ) else {
        return Err((endpoint, cap_table_pair));
    };
    Ok(ProtectedEndpointCommonPairAuxiliaryCustodyV1 {
        endpoint: Some(endpoint),
        cap_table_pair: Some(cap_table_pair),
        preparation_observation: None,
        activation: None,
        binding_digest,
        phase: ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident,
        _not_send_sync: PhantomData,
    })
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ProtectedEndpointCommonPairAuxiliaryCustodyV1<ArchitectureOwner, ExtentOwner>
{
    fn resident_exact(&self) -> bool {
        let Some(endpoint) = self.endpoint.as_ref() else {
            return false;
        };
        let Some(cap_table_pair) = self.cap_table_pair.as_ref() else {
            return false;
        };
        protected_endpoint_common_pair_auxiliary_digest_exact_v1(
            endpoint.receipt,
            cap_table_pair.identity_pair(),
        ) == Some(self.binding_digest)
            && match self.phase {
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident => {
                    self.activation.is_none()
                        && endpoint.bootinfo_sealed_exact()
                        && cap_table_pair.hidden_resident_exact()
                }
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident => {
                    self.preparation_observation.is_none()
                        && endpoint.bootinfo_sealed_exact()
                        && cap_table_pair.hidden_resident_exact()
                        && self.activation.is_some_and(|record| {
                            protected_endpoint_pair_activation_structural_witnesses_exact_v1(
                            record,
                            ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact,
                        )
                        .is_some()
                        })
                }
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained => {
                    self.preparation_observation.is_none()
                        && endpoint.active_retained_exact()
                        && cap_table_pair.visible_retained_exact()
                        && self.activation.is_some_and(|record| {
                            protected_endpoint_pair_activation_structural_witnesses_exact_v1(
                            record,
                            ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact,
                        )
                        .is_some()
                        })
                }
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => false,
            }
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn preparation_observation_receipt_exact(&self) -> Option<ProtectedEndpointSetReceiptV1> {
        let observation = self.preparation_observation?;
        let endpoint = self.endpoint.as_ref()?;
        let cap_table_pair = self.cap_table_pair.as_ref()?;
        (self.phase == ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            && self.activation.is_none()
            && observation.binding_digest == self.binding_digest
            && observation.receipt == endpoint.receipt
            && endpoint.owner.phase == ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            && endpoint.owner.active_commit_identity.is_none()
            && endpoint
                .owner
                .endpoint_set_receipt_from_retained_components_exact()
                == Some(observation.receipt)
            && cap_table_pair.identity_pair() == observation.receipt.participants
            && cap_table_pair.hidden_resident_exact()
            && protected_endpoint_common_pair_auxiliary_digest_exact_v1(
                observation.receipt,
                cap_table_pair.identity_pair(),
            ) == Some(observation.binding_digest))
        .then_some(observation.receipt)
    }

    /// Capture all three common-preparation getters under the same retained
    /// prepared-pair lifecycle exclusion. No mutation authority escapes this
    /// call; only an owned receipt correlation remains in the auxiliary.
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(crate) fn stage_prepared_pair_observation_with_mapping_witness_exact<'owners>(
        &mut self,
        witness: crate::memory::mapping_lease::PreparedUnpublishedPidAttachPairReadWitnessV1<
            'owners,
        >,
    ) -> bool
    where
        crate::memory::mapping_lease::PreparedUnpublishedPidAttachPairReadWitnessV1<'owners>:
            crate::arch::aarch64::paging::
                AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        if self.phase != ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            || self.preparation_observation.is_some()
            || self.activation.is_some()
            || !self.hidden_or_staged_resident_exact_with_mapping_authority(&witness)
        {
            return false;
        }
        let Some(receipt) = self.endpoint.as_ref().map(|endpoint| endpoint.receipt) else {
            return false;
        };
        self.preparation_observation = Some(ProtectedEndpointCohortPreparationObservationV1 {
            receipt,
            binding_digest: self.binding_digest,
        });
        if !self.hidden_or_staged_resident_exact_with_mapping_authority(&witness)
            || self.preparation_observation_receipt_exact() != Some(receipt)
        {
            self.preparation_observation = None;
            return false;
        }
        true
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn hidden_or_staged_resident_exact_with_mapping_authority<Authority>(
        &self,
        authority: &Authority,
    ) -> bool
    where
        Authority: crate::arch::aarch64::paging::
            AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        let Some(endpoint) = self.endpoint.as_ref() else {
            return false;
        };
        let Some(cap_table_pair) = self.cap_table_pair.as_ref() else {
            return false;
        };
        protected_endpoint_common_pair_auxiliary_digest_exact_v1(
            endpoint.receipt,
            cap_table_pair.identity_pair(),
        ) == Some(self.binding_digest)
            && endpoint.bootinfo_sealed_exact_with_mapping_authority(authority)
            && cap_table_pair.hidden_resident_exact()
            && match self.phase {
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident => {
                    self.activation.is_none()
                }
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident => {
                    self.activation.is_some_and(|record| {
                        protected_endpoint_pair_activation_structural_witnesses_exact_v1(
                            record,
                            ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact,
                        )
                        .is_some()
                    })
                }
                ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
                | ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => false,
            }
    }

    fn install_hidden_activation_record_infallible(
        &mut self,
        record: ProtectedEndpointPairActivationRecordV1,
    ) {
        {
            let mut guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
            if guard.endpoints.get(record.endpoint_index) != Some(&Some(record.endpoint_entry))
                || guard.activations.get(record.endpoint_index) != Some(&None)
                || record
                    .region_entries
                    .iter()
                    .enumerate()
                    .any(|(index, entry)| {
                        guard
                            .regions
                            .get(record.endpoint_entry.region_indices[index] as usize)
                            != Some(&Some(*entry))
                    })
            {
                protected_endpoint_fail_stop();
            }
            guard.activations[record.endpoint_index] = Some(record);
        }
        self.activation = Some(record);
        self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident;
    }

    fn staged_hidden_activation_confirmation_exact(
        &self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) -> bool {
        let Some(endpoint) = self.endpoint.as_ref() else {
            return false;
        };
        let Some(cap_table_pair) = self.cap_table_pair.as_ref() else {
            return false;
        };
        let Some(record) = self.activation else {
            return false;
        };
        self.phase == ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident
            && commit_identity.commit_epoch() != 0
            && commit_identity.participant_count() == u8::try_from(TARGET_COUNT).unwrap_or(u8::MAX)
            && commit_identity.participant_digest() != [0; 32]
            && record.commit_identity == commit_identity
            && record.receipt == endpoint.receipt
            && endpoint.owner.phase == ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed
            && endpoint.owner.active_commit_identity.is_none()
            && cap_table_pair.hidden_resident_exact()
            && protected_endpoint_common_pair_auxiliary_digest_exact_v1(
                endpoint.receipt,
                cap_table_pair.identity_pair(),
            ) == Some(self.binding_digest)
            && protected_endpoint_pair_activation_structural_witnesses_exact_v1(
                record,
                ProtectedEndpointPairActivationRegistrationExpectationV1::PresentExact,
            )
            .is_some()
            && protected_endpoint_pair_activation_live_witnesses_exact_v1(record).is_none()
            && record.receipt.participants.iter().all(|identity| {
                published_execution_generation_admission_for_pid_exact(identity.full_pid())
                    .is_none()
            })
    }

    /// Revalidate the staged common pair after the selector CAS and after all
    /// participant resources have entered their visible-retained ownership.
    /// The preparation observation was consumed before CAS; this confirmation
    /// derives only from the retained owners, the registered activation, and
    /// the currently published exact admissions.
    fn staged_selector_published_confirmation_exact(
        &self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) -> bool {
        let Some(endpoint) = self.endpoint.as_ref() else {
            return false;
        };
        let Some(cap_table_pair) = self.cap_table_pair.as_ref() else {
            return false;
        };
        let Some(record) = self.activation else {
            return false;
        };
        self.phase == ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident
            && self.preparation_observation.is_none()
            && record.commit_identity == commit_identity
            && record.receipt == endpoint.receipt
            && protected_endpoint_common_pair_auxiliary_digest_exact_v1(
                endpoint.receipt,
                cap_table_pair.identity_pair(),
            ) == Some(self.binding_digest)
            && endpoint.bootinfo_sealed_exact()
            && cap_table_pair.selector_published_hidden_resident_exact()
            && protected_endpoint_pair_activation_live_witnesses_exact_v1(record).is_some()
    }

    /// Stage one immutable correlation while the selector still hides both
    /// participants. The registered copy remains unusable until the same
    /// selector CAS makes both exact admissions observable.
    #[cfg(any(not(target_arch = "aarch64"), test))]
    fn stage_hidden_activation_before_selector_cas_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) {
        if self.phase != ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            || self.activation.is_some()
            || !self.resident_exact()
            || commit_identity.commit_epoch() == 0
            || commit_identity.participant_count() != u8::try_from(TARGET_COUNT).unwrap_or(u8::MAX)
            || commit_identity.participant_digest() == [0; 32]
            || commit_identity.auxiliary_digest()
                != self
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.receipt.endpoint_set_digest)
                    .unwrap_or([0; 32])
        {
            protected_endpoint_fail_stop();
        }
        let record = self
            .endpoint
            .as_ref()
            .and_then(|endpoint| {
                endpoint.staged_activation_record_exact(self.binding_digest, commit_identity)
            })
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        self.install_hidden_activation_record_infallible(record);
        if !self.resident_exact()
            || !self.staged_hidden_activation_confirmation_exact(commit_identity)
        {
            protected_endpoint_fail_stop();
        }
    }

    /// AArch64-only selector-hidden stage. The move-only witness is borrowed
    /// from both exact MappingLease owners and can authorize read-only page
    /// table inventory only; it cannot escape this transition or reach CAS.
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(crate) fn stage_hidden_activation_with_mapping_witness_before_selector_cas_infallible<
        'owners,
    >(
        &mut self,
        witness: crate::memory::mapping_lease::
            HiddenUnpublishedPidAttachPairReadWitnessV1<'owners>,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) where
        crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'owners>:
            crate::arch::aarch64::paging::
                AarchProtectedEndpointArchitectureMappingRevalidationAuthorityV1<ArchitectureOwner>,
    {
        let observation = self
            .preparation_observation_receipt_exact()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        if self.phase != ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            || self.activation.is_some()
            || !self.hidden_or_staged_resident_exact_with_mapping_authority(&witness)
            || commit_identity.commit_epoch() == 0
            || commit_identity.participant_count() != u8::try_from(TARGET_COUNT).unwrap_or(u8::MAX)
            || commit_identity.participant_digest() == [0; 32]
            || commit_identity.auxiliary_digest()
                != self
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.receipt.endpoint_set_digest)
                    .unwrap_or([0; 32])
            || observation.endpoint_set_digest != commit_identity.auxiliary_digest()
        {
            protected_endpoint_fail_stop();
        }
        let record = self
            .endpoint
            .as_ref()
            .and_then(|endpoint| {
                endpoint.staged_activation_record_with_mapping_authority_exact(
                    &witness,
                    self.binding_digest,
                    commit_identity,
                )
            })
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        self.install_hidden_activation_record_infallible(record);
        self.preparation_observation = None;
        if !self.hidden_or_staged_resident_exact_with_mapping_authority(&witness)
            || !self.staged_hidden_activation_confirmation_exact(commit_identity)
        {
            protected_endpoint_fail_stop();
        }
    }

    pub(crate) fn visible_retained_pair_exact(
        &self,
        identities: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    ) -> bool {
        self.phase == ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
            && self.resident_exact()
            && self
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.receipt.participants == identities)
            && self
                .cap_table_pair
                .as_ref()
                .is_some_and(|cap_table_pair| cap_table_pair.identity_pair() == identities)
    }

    /// Non-extracting correlation check for an architecture rollback witness.
    ///
    /// The caller must retain the concrete common auxiliary. A copied receipt
    /// or digest alone cannot satisfy this check without the exact hidden
    /// endpoint and CapTable owners remaining resident in this value.
    pub(crate) fn matches_hidden_endpoint_receipt_and_identities_exact(
        &self,
        receipt: ProtectedEndpointSetReceiptV1,
        identities: [UnpublishedGenerationIdentityV1; TARGET_COUNT],
    ) -> bool {
        let hidden_phase_exact = match self.phase {
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident => {
                self.activation.is_none()
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident => {
                self.activation.is_some()
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => false,
        };
        receipt.participants == identities
            && hidden_phase_exact
            && self.resident_exact()
            && self
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.receipt == receipt)
            && self
                .cap_table_pair
                .as_ref()
                .is_some_and(|cap_table_pair| cap_table_pair.identity_pair() == identities)
    }

    /// Roll back an exact pre-visibility common pair. Preparation failures
    /// arrive in `HiddenResident`; a known selector-CAS loss arrives in
    /// `StagedHiddenResident` and must first remove its exact activation.
    pub(crate) fn rollback_after_known_selector_cas_loss_infallible<
        Witness: ProtectedEndpointArchitecturePairRollbackCompleteV1<ArchitectureOwner, ExtentOwner>,
    >(
        mut self,
        witness: Witness,
    ) {
        let staged_activation = match self.phase {
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
                if self.activation.is_none() =>
            {
                false
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident
                if self.activation.is_some() =>
            {
                true
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => {
                core::mem::forget(witness);
                core::mem::forget(self);
                protected_endpoint_fail_stop();
            }
        };
        if !self.resident_exact() {
            core::mem::forget(witness);
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        let permit =
            ProtectedEndpointCommonRollbackConsumerPermitV1::issue_for_common_terminal_exact();
        if let Err(witness) = witness.consume_for_hidden_common_exact(&self, permit) {
            core::mem::forget(witness);
            core::mem::forget(self);
            protected_endpoint_fail_stop();
        }
        self.preparation_observation = None;
        if staged_activation {
            let record = self
                .activation
                .take()
                .unwrap_or_else(|| protected_endpoint_fail_stop());
            {
                let mut guard = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
                if guard.activations.get(record.endpoint_index) != Some(&Some(record)) {
                    core::mem::forget(self);
                    protected_endpoint_fail_stop();
                }
                guard.activations[record.endpoint_index] = None;
            }
            self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident;
            if !self.resident_exact() {
                core::mem::forget(self);
                protected_endpoint_fail_stop();
            }
        }
        self.endpoint
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .rollback_before_selector_infallible();
        self.cap_table_pair
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .rollback_before_selector_cas_infallible();
        self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal;
    }
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> ExecutionGenerationCohortAuxiliaryCustodyV1<TARGET_COUNT>
    for ProtectedEndpointCommonPairAuxiliaryCustodyV1<ArchitectureOwner, ExtentOwner>
{
    fn participant_identities_exact(
        &self,
    ) -> Option<[UnpublishedGenerationIdentityV1; TARGET_COUNT]> {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            return self
                .preparation_observation_receipt_exact()
                .map(ProtectedEndpointSetReceiptV1::participants);
        }
        #[cfg(any(not(target_arch = "aarch64"), test))]
        {
            self.resident_exact()
                .then(|| {
                    self.endpoint
                        .as_ref()
                        .map(|endpoint| endpoint.receipt.participants)
                })
                .flatten()
        }
    }

    fn endpoint_set_digest_exact(&self) -> Option<[u8; 32]> {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            return self
                .preparation_observation_receipt_exact()
                .map(ProtectedEndpointSetReceiptV1::endpoint_set_digest);
        }
        #[cfg(any(not(target_arch = "aarch64"), test))]
        {
            self.resident_exact()
                .then(|| {
                    self.endpoint
                        .as_ref()
                        .map(|endpoint| endpoint.receipt.endpoint_set_digest)
                })
                .flatten()
        }
    }

    fn participant_bootinfo_seal_digests_match_exact(
        &self,
        actual: [[u8; 32]; TARGET_COUNT],
    ) -> bool {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            return self
                .preparation_observation_receipt_exact()
                .is_some_and(|receipt| actual == receipt.bootinfo_seal_digests);
        }
        #[cfg(any(not(target_arch = "aarch64"), test))]
        {
            self.resident_exact()
                && self
                    .endpoint
                    .as_ref()
                    .is_some_and(|endpoint| actual == endpoint.receipt.bootinfo_seal_digests)
        }
    }

    fn materialize_hidden_before_selector_cas_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) {
        match self.phase {
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident => {
                if !self.staged_hidden_activation_confirmation_exact(commit_identity) {
                    protected_endpoint_fail_stop();
                }
            }
            // x86_64 currently reaches the common hook with its generic
            // MappingLease residency still valid. AArch64 must already have
            // consumed its typed hidden-pair witness in the architecture
            // callback and therefore takes only the confirmation arm above.
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident => {
                #[cfg(all(target_arch = "aarch64", not(test)))]
                protected_endpoint_fail_stop();
                #[cfg(any(not(target_arch = "aarch64"), test))]
                self.stage_hidden_activation_before_selector_cas_infallible(commit_identity);
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => {
                protected_endpoint_fail_stop();
            }
        }
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<TARGET_COUNT>,
    ) {
        if self.phase != ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident
            || self.activation.is_none()
            || !self.staged_selector_published_confirmation_exact(commit_identity)
            || commit_identity.participant_count() != u8::try_from(TARGET_COUNT).unwrap_or(u8::MAX)
            || commit_identity.auxiliary_digest()
                != self
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.receipt.endpoint_set_digest)
                    .unwrap_or([0; 32])
        {
            protected_endpoint_fail_stop();
        }
        let receipt = self
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.receipt)
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        let endpoint = self
            .endpoint
            .as_mut()
            .unwrap_or_else(|| protected_endpoint_fail_stop());
        endpoint
            .owner
            .enter_visible_retained_ownership_infallible(receipt, commit_identity);
        let cap_table_pair = self
            .cap_table_pair
            .take()
            .unwrap_or_else(|| protected_endpoint_fail_stop())
            .enter_visible_retained_ownership_infallible();
        self.cap_table_pair = Some(cap_table_pair);
        self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained;
        if !self.resident_exact()
            || !self.activation.is_some_and(|record| {
                protected_endpoint_pair_activation_live_witnesses_exact_v1(record).is_some()
            })
        {
            protected_endpoint_fail_stop();
        }
    }
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> Drop for ProtectedEndpointCommonPairAuxiliaryCustodyV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        match self.phase {
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::HiddenResident
            | ProtectedEndpointCommonPairAuxiliaryPhaseV1::StagedHiddenResident => {
                if let Some(endpoint) = self.endpoint.take() {
                    core::mem::forget(endpoint);
                }
                if let Some(cap_table_pair) = self.cap_table_pair.take() {
                    core::mem::forget(cap_table_pair);
                }
                self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal;
                protected_endpoint_fail_stop();
            }
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal => {}
            ProtectedEndpointCommonPairAuxiliaryPhaseV1::VisibleRetained => {
                if let Some(endpoint) = self.endpoint.take() {
                    core::mem::forget(endpoint);
                }
                if let Some(cap_table_pair) = self.cap_table_pair.take() {
                    core::mem::forget(cap_table_pair);
                }
                self.phase = ProtectedEndpointCommonPairAuxiliaryPhaseV1::Terminal;
                protected_endpoint_fail_stop();
            }
        }
    }
}

impl<
    ArchitectureOwner: ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: ProtectedEndpointExtentCustodyV1,
> Drop for ProtectedEndpointOwnerV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        match self.phase {
            ProtectedEndpointSetOwnerPhaseV1::ProjectedHidden => self.rollback_hidden_in_place(),
            ProtectedEndpointSetOwnerPhaseV1::BootInfoSealed => {
                self.terminal = true;
                protected_endpoint_fail_stop();
            }
            ProtectedEndpointSetOwnerPhaseV1::ActiveRetained => {
                self.terminal = true;
                protected_endpoint_fail_stop();
            }
        }
    }
}

#[cold]
#[track_caller]
fn protected_endpoint_fail_stop() -> ! {
    #[cfg(test)]
    panic!("protected endpoint retained-owner invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProtectedEndpointStopReason::Registry,
        &[],
    );
}

#[cfg(test)]
pub(crate) static EXECUTION_LIFECYCLE_BINDING_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::res_table::ResTable;
    #[repr(align(4096))]
    struct LifecycleAdmissionTestRegionV1(
        [u8; LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1 as usize],
    );

    fn cache_region_test_input(role: u16) -> RegionRegistryEntryV1 {
        let (_, extents, _, _, _) = producer_isolated_spsc_t1_test_inputs();
        RegionRegistryEntryV1 {
            object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1,
            endpoint_slot: 0,
            endpoint_generation: 1,
            authority_pid: 4101,
            producer_pid: 4101,
            consumer_pid: 4102,
            region_role: role,
            resource: ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 1),
            authority: ResAuthoritySnapshotV1 {
                meta: crate::cap::res_table::ResMeta {
                    owner: 4101,
                    generation: 1,
                    key_id: 0,
                    expiry: 0,
                },
                incarnation: 1,
            },
            extent: extents[1],
        }
    }

    #[test]
    fn protected_cache_range_accepts_writer_clean_reader_invalidate_and_odd_bytes() {
        use abi::cache::CacheMaintOp;
        for role in 1..=4 {
            for local_role in 1..=2 {
                let region = cache_region_test_input(role);
                let rights = protected_endpoint_region_rights_v1(role, local_role).unwrap();
                let token = Capability {
                    res_id: region.resource.0,
                    rights,
                    mac: 0,
                };
                let op = if rights & abi::capability::Rights::W.bits() != 0 {
                    CacheMaintOp::Flush
                } else {
                    CacheMaintOp::Invalidate
                };
                for (offset, len) in [(0, 64), (0, 129), (128, 17), (4095, 1), (0, 4096)] {
                    let actual = protected_endpoint_region_cache_range_exact_v1(
                        region, local_role, token, offset, len, op as u64,
                    )
                    .unwrap();
                    assert_eq!(
                        actual,
                        (
                            u64::from(region.extent.base_pfn) * 4096 + offset,
                            len as usize,
                            op
                        )
                    );
                }
                let wrong_op = if op == CacheMaintOp::Flush {
                    CacheMaintOp::Invalidate
                } else {
                    CacheMaintOp::Flush
                };
                assert!(
                    protected_endpoint_region_cache_range_exact_v1(
                        region,
                        local_role,
                        token,
                        0,
                        64,
                        wrong_op as u64
                    )
                    .is_none()
                );
            }
        }
    }

    #[test]
    fn protected_cache_range_rejects_wrong_object_rights_overflow_empty_and_op_truncation() {
        let region = cache_region_test_input(1);
        let token = Capability {
            res_id: region.resource.0,
            rights: protected_endpoint_region_rights_v1(1, 1).unwrap(),
            mac: 0,
        };
        for (offset, len, op) in [
            (0, 0, 1),
            (4096, 1, 1),
            (4095, 2, 1),
            (u64::MAX, 2, 1),
            (0, u64::MAX, 1),
            (0, 64, 0),
            (0, 64, 3),
            (0, 64, 0x1_0000_0001),
        ] {
            assert!(
                protected_endpoint_region_cache_range_exact_v1(region, 1, token, offset, len, op)
                    .is_none()
            );
        }
        for bad in [
            Capability { res_id: 1, ..token },
            Capability {
                rights: token.rights | abi::capability::Rights::D.bits(),
                ..token
            },
        ] {
            assert!(
                protected_endpoint_region_cache_range_exact_v1(region, 1, bad, 0, 64, 1).is_none()
            );
        }
        for bad in [
            RegionRegistryEntryV1 {
                object_kind: 0,
                ..region
            },
            RegionRegistryEntryV1 {
                endpoint_generation: 0,
                ..region
            },
            RegionRegistryEntryV1 {
                region_role: 0,
                ..region
            },
        ] {
            assert!(
                protected_endpoint_region_cache_range_exact_v1(bad, 1, token, 0, 64, 1).is_none()
            );
        }
    }

    #[test]
    fn protected_cache_action_cannot_execute_from_a_copied_unregistered_token() {
        let region = cache_region_test_input(1);
        let mut effects = 0;
        let token = Capability {
            res_id: region.resource.0,
            rights: protected_endpoint_region_rights_v1(1, 1).unwrap(),
            mac: 0,
        };
        assert!(
            with_activated_region_cache_range_exact_v1(0, token, 0, 64, 1, |_, _, _| {
                effects += 1;
            })
            .is_none()
        );
        assert_eq!(effects, 0);
    }

    #[test]
    fn lifecycle_admission_region_is_cleared_and_refuses_bad_roles_and_generations() {
        const GENERATION: u64 = 0x71;
        const BYTES: usize = LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1 as usize;
        let initialize = |region: &mut LifecycleAdmissionTestRegionV1, role, generation| unsafe {
            initialize_lifecycle_service_admission_region_exact_v1(
                region.0.as_mut_ptr(),
                BYTES,
                role,
                generation,
            )
        };
        let request_data = ProtectedEndpointRegionRoleV1::RequestData as u16;
        for (role, magic, header_bytes) in [
            (request_data, b"PISD", 128),
            (
                ProtectedEndpointRegionRoleV1::RequestControl as u16,
                b"PISC",
                64,
            ),
            (
                ProtectedEndpointRegionRoleV1::ResponseData as u16,
                b"PISD",
                128,
            ),
            (
                ProtectedEndpointRegionRoleV1::ResponseControl as u16,
                b"PISC",
                64,
            ),
        ] {
            let mut region = LifecycleAdmissionTestRegionV1([0xA5; BYTES]);
            assert!(initialize(&mut region, role, GENERATION));
            assert!(region.0.starts_with(magic));
            assert_eq!(&region.0[16..24], &GENERATION.to_le_bytes());
            assert!(region.0[header_bytes..].iter().all(|byte| *byte == 0));
        }
        for (role, generation) in [
            (ProtectedEndpointRegionRoleV1::Invalid as u16, GENERATION),
            (5, GENERATION),
            (request_data, 0),
            (request_data, u64::MAX),
        ] {
            let mut region = LifecycleAdmissionTestRegionV1([0x5A; BYTES]);
            assert!(!initialize(&mut region, role, generation));
            assert!(region.0.iter().all(|byte| *byte == 0x5A));
        }
    }

    fn activate_execution_lifecycle_binding_test_pid(pid: u32) {
        if crate::sched::config::claim_generation(pid) {
            assert!(crate::sched::config::publish_generation(pid));
        }
        if crate::cap::table::claim_generation(pid) {
            assert!(crate::cap::table::publish_generation(pid));
        }
    }

    #[test]
    fn lifecycle_binding_refuses_invalid_identities_and_a_second_owner() {
        let _serial = EXECUTION_LIFECYCLE_BINDING_TEST_LOCK.lock();
        let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
        let pid = (0x4b12 << abi::proc::PID_INDEX_BITS_V1) | 0x0ec2;
        let identity = ExecutionLifecycleEndpointIdentityV1 {
            endpoint_pid: pid,
            root: 0x4b12_0000,
            address_revision: 7,
            address_space_incarnation: 11,
        };
        let with_pid = |endpoint_pid| ExecutionLifecycleEndpointIdentityV1 {
            endpoint_pid,
            ..identity
        };
        let misaligned = ExecutionLifecycleEndpointIdentityV1 {
            root: identity.root + 1,
            ..identity
        };
        let role = Digest256::from_bytes([0x42; 32]);
        let namespace = NamespaceId::new(0x4b12);
        crate::cap::init_secret(&[0x6e; 32]);
        activate_execution_lifecycle_binding_test_pid(pid);
        for (identity, role, namespace) in [
            (with_pid(0), role, namespace),
            (misaligned, role, namespace),
            (identity, Digest256::zero(), namespace),
            (identity, role, NamespaceId::unbound()),
        ] {
            assert!(matches!(
                prepare_execution_lifecycle_binding_with_identity_v1(identity, role, namespace),
                Err(ExecutionLifecycleBindingPrepareErrorV1::InvalidIdentity)
            ));
        }

        let prepared =
            prepare_execution_lifecycle_binding_with_identity_v1(identity, role, namespace)
                .expect("prepare the only binding");
        let result = prepared.bind_result();
        let owner = prepared
            .prepare_output()
            .complete(
                ExecutionLifecycleBindingOutputCompletionV1::from_exact_copy_completion_for_test(
                    result,
                ),
            )
            .expect("publish the binding");
        let request = abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1 {
            version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_role_digest: role,
        };
        let retry = |identity, namespace| {
            prepare_or_retry_execution_lifecycle_binding_with_identity_v1(
                identity, request, namespace,
            )
        };
        assert!(matches!(
            retry(identity, namespace),
            Ok(ExecutionLifecycleBindingPrepareOutcomeV1::Retained(retained)) if retained == result
        ));
        assert!(matches!(
            retry(identity, NamespaceId::new(0x4b13)),
            Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest)
        ));
        assert!(matches!(
            retry(with_pid(pid + 1), namespace),
            Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)
        ));
        owner.retire_exact_infallible();
        assert!(!crate::cap::table::contains_exact(pid, result.token));
        crate::cap::table::clear_pid(pid);
        let _ = crate::sched::config::release_generation(pid);
    }

    #[test]
    fn production_execution_lifecycle_binding_copyout_replay_and_retirement_are_exact() {
        fn assert_send<T: Send>() {}
        assert_send::<ExecutionLifecycleBindingOwnerV1>();

        let _serial = EXECUTION_LIFECYCLE_BINDING_TEST_LOCK.lock();
        // Keep registry -> CAP/RES fixture order used by the CAP export tests.
        let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
        assert!(
            PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1
                .lock()
                .is_none()
        );
        let pid = (0x4b13 << abi::proc::PID_INDEX_BITS_V1) | 0x0ec3;
        let identity = ExecutionLifecycleEndpointIdentityV1 {
            endpoint_pid: pid,
            root: 0x4b13_0000,
            address_revision: 13,
            address_space_incarnation: 17,
        };
        let role_digest = Digest256::from_bytes([0x43; 32]);
        let namespace = NamespaceId::new(0x4b13);
        let request = abi::execution_lifecycle::ExecutionLifecycleEndpointBindRequestV1 {
            version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_role_digest: role_digest,
        };
        crate::cap::init_secret(&[0x6e; 32]);
        activate_execution_lifecycle_binding_test_pid(pid);

        let endpoint_observations = core::cell::Cell::new(0usize);
        assert_eq!(
            with_production_execution_lifecycle_binding_for_endpoint_exact_v1(pid, |_| {
                endpoint_observations.set(endpoint_observations.get() + 1);
            }),
            Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)
        );
        assert_eq!(endpoint_observations.get(), 0);
        let failed_projection = core::cell::Cell::new(None);
        assert_eq!(
            bind_production_execution_lifecycle_endpoint_with_identity_v1(
                identity,
                request,
                namespace,
                |result| {
                    failed_projection.set(Some(*result));
                    Err(0x51u8)
                },
            ),
            Err(ExecutionLifecycleBindingPublishErrorV1::Copy(0x51))
        );
        let failed_result = failed_projection
            .get()
            .expect("prepared result reached exact failing copyout");
        assert!(
            PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1
                .lock()
                .is_none()
        );
        assert!(PROTECTED_ENDPOINT_REGISTRY_V1.lock().lifecycle[0].is_none());
        assert!(!crate::cap::table::contains_exact(pid, failed_result.token));
        assert!(
            crate::RES_TABLE
                .authority_snapshot_of(ResId::new(failed_result.token.res_id))
                .is_none()
        );

        let copied = core::cell::Cell::new(None);
        let result = bind_production_execution_lifecycle_endpoint_with_identity_v1(
            identity,
            request,
            namespace,
            |prepared| {
                copied.set(Some(*prepared));
                Ok::<(), u8>(())
            },
        )
        .expect("successful exact copyout publishes and retains BIND");
        assert_eq!(copied.get(), Some(result));
        let projection = with_production_execution_lifecycle_binding_exact_v1(
            pid,
            result.binding_generation,
            role_digest,
            result.binding_digest,
            |projection| projection,
        )
        .expect("exact resident production projection");
        assert_eq!(projection.endpoint_pid, pid);
        assert_eq!(projection.binding_generation, result.binding_generation);
        assert_eq!(projection.binding_digest, result.binding_digest);
        assert_eq!(projection.endpoint_root, identity.root);
        assert_eq!(
            projection.endpoint_address_revision,
            identity.address_revision
        );
        assert_eq!(
            projection.endpoint_address_space_incarnation,
            identity.address_space_incarnation
        );
        assert_ne!(projection.resource_id, 0);
        assert_ne!(projection.resource_authority_generation, 0);
        assert_ne!(projection.resource_incarnation, 0);
        // No lifecycle offer or wire slot has been created. The retained BIND
        // owner alone permits this endpoint to observe an empty mailbox.
        assert_eq!(
            with_production_execution_lifecycle_binding_for_endpoint_exact_v1(pid, |resident| {
                assert!(
                    PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1
                        .try_lock()
                        .is_none()
                );
                endpoint_observations.set(endpoint_observations.get() + 1);
                resident
            }),
            Ok(projection)
        );
        assert_eq!(endpoint_observations.get(), 1);
        for wrong_pid in [0, pid ^ 1, pid ^ (1 << abi::proc::PID_INDEX_BITS_V1)] {
            assert_eq!(
                with_production_execution_lifecycle_binding_for_endpoint_exact_v1(
                    wrong_pid,
                    |_| {
                        endpoint_observations.set(endpoint_observations.get() + 1);
                    }
                ),
                Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest)
            );
        }
        assert_eq!(endpoint_observations.get(), 1);
        assert_eq!(
            with_production_execution_lifecycle_binding_for_endpoint_exact_v1(pid, |_| {
                Err::<(), u8>(0x53)
            }),
            Ok(Err(0x53)),
            "a failed operation retains the exact BIND owner for subsequent polling"
        );
        assert_eq!(
            with_production_execution_lifecycle_binding_for_endpoint_exact_v1(pid, |p| p),
            Ok(projection)
        );
        assert_eq!(
            with_production_execution_lifecycle_binding_for_offer_exact_v1(
                pid,
                result.binding_generation,
                role_digest,
                |retained| retained,
            ),
            Ok(projection)
        );
        let mut wrong_role_digest = role_digest;
        wrong_role_digest.0[0] ^= 1;
        assert_eq!(
            with_production_execution_lifecycle_binding_for_offer_exact_v1(
                pid,
                result.binding_generation,
                wrong_role_digest,
                |_| (),
            ),
            Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest)
        );

        let replay_copies = core::cell::Cell::new(0usize);
        let replay = bind_production_execution_lifecycle_endpoint_with_identity_v1(
            identity,
            request,
            namespace,
            |prepared| {
                assert_eq!(*prepared, result);
                replay_copies.set(replay_copies.get() + 1);
                Ok::<(), u8>(())
            },
        )
        .expect("retained exact replay re-copies the canonical result");
        assert_eq!(replay, result);
        assert_eq!(replay_copies.get(), 1);

        let retained_before_failed_replay = {
            let registry = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
            (
                registry.next_lifecycle_binding_generation,
                registry.next_object_payload,
                registry.lifecycle[0],
            )
        };
        assert_eq!(
            bind_production_execution_lifecycle_endpoint_with_identity_v1(
                identity,
                request,
                namespace,
                |prepared| {
                    assert_eq!(*prepared, result);
                    Err(0x52u8)
                },
            ),
            Err(ExecutionLifecycleBindingPublishErrorV1::Copy(0x52))
        );
        assert_eq!(
            {
                let registry = PROTECTED_ENDPOINT_REGISTRY_V1.lock();
                (
                    registry.next_lifecycle_binding_generation,
                    registry.next_object_payload,
                    registry.lifecycle[0],
                )
            },
            retained_before_failed_replay
        );
        assert_eq!(
            with_production_execution_lifecycle_binding_exact_v1(
                pid,
                result.binding_generation,
                role_digest,
                result.binding_digest,
                |projection| projection,
            ),
            Ok(projection)
        );
        assert!(crate::cap::table::contains_exact(pid, result.token));
        assert!(
            crate::RES_TABLE
                .authority_snapshot_of(ResId::new(result.token.res_id))
                .is_some()
        );

        let mut altered = request;
        altered.endpoint_role_digest.0[0] ^= 1;
        let forbidden_copy = core::cell::Cell::new(false);
        assert_eq!(
            bind_production_execution_lifecycle_endpoint_with_identity_v1(
                identity,
                altered,
                namespace,
                |_| {
                    forbidden_copy.set(true);
                    Ok::<(), u8>(())
                },
            ),
            Err(ExecutionLifecycleBindingPublishErrorV1::Prepare(
                ExecutionLifecycleBindingPrepareErrorV1::WrongDigest
            ))
        );
        assert!(!forbidden_copy.get());

        let mut wrong_binding_digest = result.binding_digest;
        wrong_binding_digest.0[0] ^= 1;
        assert_eq!(
            retire_production_execution_lifecycle_binding_exact_v1(
                pid,
                result.binding_generation,
                role_digest,
                wrong_binding_digest,
            ),
            Err(ExecutionLifecycleBindingPrepareErrorV1::WrongDigest)
        );
        assert!(
            with_production_execution_lifecycle_binding_exact_v1(
                pid,
                result.binding_generation,
                role_digest,
                result.binding_digest,
                |_| (),
            )
            .is_ok()
        );
        retire_production_execution_lifecycle_binding_exact_v1(
            pid,
            result.binding_generation,
            role_digest,
            result.binding_digest,
        )
        .expect("exact production owner retirement");
        assert_eq!(
            with_production_execution_lifecycle_binding_for_endpoint_exact_v1(pid, |_| {
                endpoint_observations.set(endpoint_observations.get() + 1);
            }),
            Err(ExecutionLifecycleBindingPrepareErrorV1::RegistryBusy)
        );
        assert_eq!(endpoint_observations.get(), 1);
        assert!(
            PRODUCTION_EXECUTION_LIFECYCLE_BINDING_OWNER_V1
                .lock()
                .is_none()
        );
        assert!(PROTECTED_ENDPOINT_REGISTRY_V1.lock().lifecycle[0].is_none());
        assert!(!crate::cap::table::contains_exact(pid, result.token));
        assert!(
            crate::RES_TABLE
                .authority_snapshot_of(ResId::new(result.token.res_id))
                .is_none()
        );
        crate::cap::table::clear_pid(pid);
        let _ = crate::sched::config::release_generation(pid);
    }

    #[test]
    fn execution_lifecycle_binding_sequences_never_wrap_or_reuse_zero() {
        assert_eq!(
            next_execution_lifecycle_binding_identities_v1(1, 1),
            Ok((2, 2))
        );
        for rejected in [
            next_execution_lifecycle_binding_identities_v1(0, 1),
            next_execution_lifecycle_binding_identities_v1(u64::MAX, 1),
            next_execution_lifecycle_binding_identities_v1(1, 0),
            next_execution_lifecycle_binding_identities_v1(1, (1 << 28) - 1),
        ] {
            assert_eq!(
                rejected,
                Err(ExecutionLifecycleBindingPrepareErrorV1::SequenceExhausted)
            );
        }
    }

    struct OrderedHiddenDropProbe {
        label: &'static str,
        log: std::rc::Rc<std::cell::RefCell<std::vec::Vec<&'static str>>>,
    }

    impl Drop for OrderedHiddenDropProbe {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.label);
        }
    }

    #[test]
    fn producer_isolated_spsc_t1b_post_registry_failure_rolls_back_dependency_order() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(std::vec::Vec::new()));
        let probe = |label| OrderedHiddenDropProbe {
            label,
            log: std::rc::Rc::clone(&log),
        };
        let prefix = ProtectedEndpointPostRegistryHiddenPrefixV1::new(
            probe("mapping"),
            probe("event"),
            probe("registry_extent"),
        );
        drop(prefix);
        assert_eq!(
            log.borrow().as_slice(),
            ["mapping", "event", "registry_extent"],
            "mapping removal must precede EventTx teardown and extent/RES release"
        );
    }

    #[test]
    fn producer_isolated_spsc_wire_adapter_preserves_order_and_proof_boundary() {
        let participants = protected_endpoint_t1_test_identities();
        let (layout, extents, mappings, events, tokens) = producer_isolated_spsc_t1_test_inputs();
        let grant_set = compose_protected_endpoint_boot_grant_set_exact(
            participants,
            17,
            [0x3000_0000, 0x4000_0000],
            0x0400_0000,
            layout,
            extents,
            mappings,
            events,
            tokens,
        )
        .expect("canonical retained local projection");
        let retained_grant = grant_set.grants()[0];
        let retained_tokens = grant_set.ordered_tokens[0];
        let request = AbiProtectedEndpointLocalProjectionVerificationRequestV1 {
            version: abi::protected_endpoint::
                PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1,
            size: abi::protected_endpoint::
                PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1,
            local_pid: retained_grant.local_pid,
            grant: retained_grant,
            ordered_tokens: retained_tokens,
        };
        let internal = protected_endpoint_local_projection_wire_request_exact_v1(request)
            .expect("canonical ABI request");
        assert!(
            protected_endpoint_retained_local_projection_matches_exact_v1(
                &internal,
                retained_grant,
                retained_tokens,
            )
        );

        let mut reordered = request;
        let first_rights = reordered.ordered_tokens[0].rights;
        let fourth_rights = reordered.ordered_tokens[3].rights;
        assert_eq!(
            first_rights, fourth_rights,
            "negative corpus must reorder two tokens with the same rights"
        );
        reordered.ordered_tokens.swap(0, 3);
        reordered.grant.local_projection_digest = producer_isolated_spsc_local_projection_digest_v1(
            reordered.grant,
            reordered.ordered_tokens,
        );
        validate_protected_endpoint_local_projection_verification_request_v1(&reordered)
            .expect("same-rights reorder is structurally valid after digest recomputation");
        let reordered_internal =
            protected_endpoint_local_projection_wire_request_exact_v1(reordered)
                .expect("ABI structural validation does not own retained token order");
        assert!(
            !protected_endpoint_retained_local_projection_matches_exact_v1(
                &reordered_internal,
                retained_grant,
                retained_tokens,
            ),
            "the retained owner comparison must reject a structurally valid same-rights reorder"
        );

        let wire_receipt = protected_endpoint_local_projection_wire_receipt_exact_v1(
            request.local_pid,
            request.grant.endpoint_generation,
            *request.grant.endpoint_digest.as_bytes(),
            *request.grant.local_projection_digest.as_bytes(),
            [0xA5; 32],
        );
        assert_eq!(wire_receipt.acceptance_eligible, 0);
        assert_eq!(wire_receipt.release_proof, 0);
        assert_eq!(wire_receipt.reserved0, 0);
        assert_eq!(wire_receipt.reserved1, 0);
        assert_eq!(
            abi::protected_endpoint::
                validate_protected_endpoint_local_projection_verification_correlation_v1(
                    &request,
                    &wire_receipt,
                ),
            Ok(())
        );

        let mut invalid = request;
        invalid.size = 0;
        assert_eq!(
            protected_endpoint_local_projection_wire_request_exact_v1(invalid),
            Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidRecordSize)
        );
    }

    fn protected_endpoint_test_extents(
        page_counts: [u32; REGION_COUNT],
    ) -> [ProtectedEndpointContiguousExtentV1; REGION_COUNT] {
        core::array::from_fn(|index| ProtectedEndpointContiguousExtentV1 {
            version: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1,
            size: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1,
            region_role: (index + 1) as u16,
            flags: 0,
            base_pfn: 0x100 + (index as u32 * 0x1000),
            page_count: page_counts[index],
            extent_generation: 0,
            extent_digest: abi::proof::Digest256::zero(),
            reserved0: [0; 8],
        })
    }

    fn protected_endpoint_test_ranges(
        extents: &[ProtectedEndpointContiguousExtentV1; REGION_COUNT],
        local_role: ProducerIsolatedSpscLocalRoleV1,
    ) -> [MappingLeaseRangeV1; REGION_COUNT] {
        core::array::from_fn(|index| {
            let rights = protected_endpoint_region_rights_v1((index + 1) as u16, local_role as u16)
                .expect("canonical test region rights");
            MappingLeaseRangeV1 {
                start_va: 0x1000_0000 + (index as u64 * 0x0100_0000),
                byte_len: u64::from(extents[index].page_count) * MAPPING_LEASE_PAGE_SIZE_V1,
                required_perms: MAPPING_LEASE_PERM_READ
                    | if rights & abi::capability::Rights::W.bits() != 0 {
                        MAPPING_LEASE_PERM_WRITE
                    } else {
                        0
                    },
                reserved0: 0,
            }
        })
    }

    fn protected_endpoint_t1_test_identities() -> [UnpublishedGenerationIdentityV1; TARGET_COUNT] {
        let producer_pid = (0x71u32 << abi::proc::PID_INDEX_BITS_V1)
            | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
        let consumer_pid = producer_pid + 1;
        [
            UnpublishedGenerationIdentityV1::try_new(
                producer_pid,
                0x0710_0000,
                11,
                u64::from(producer_pid),
            )
            .expect("producer identity"),
            UnpublishedGenerationIdentityV1::try_new(
                consumer_pid,
                0x0720_0000,
                13,
                u64::from(consumer_pid),
            )
            .expect("consumer identity"),
        ]
    }

    fn producer_isolated_spsc_t1_test_inputs() -> (
        ProtectedEndpointBootInfoGrantLayoutShapeV1,
        [ProtectedEndpointContiguousExtentV1; REGION_COUNT],
        [[u8; 32]; TARGET_COUNT],
        [[u8; 32]; EVENT_COUNT],
        [[Capability; TARGET_CAP_COUNT]; TARGET_COUNT],
    ) {
        let layout = ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new(
            [
                core::array::from_fn(|index| BootCapRangeV1 {
                    offset: 10 + index as u32 * 2,
                    count: 1,
                }),
                core::array::from_fn(|index| BootCapRangeV1 {
                    offset: 40 + index as u32 * 3,
                    count: 1,
                }),
            ],
            [128, 128],
            [1, 1],
        )
        .expect("exact dual BootInfo layout");
        let mut extents = protected_endpoint_test_extents([2, 1, 1, 1]);
        for (index, extent) in extents.iter_mut().enumerate() {
            extent.extent_generation = 20 + index as u64;
            extent.extent_digest = abi::proof::Digest256::from_bytes([0x20 + index as u8; 32]);
        }
        let resources = [
            ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 1),
            ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 2),
            ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 3),
            ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 4),
            ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 5),
            ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 6),
        ];
        let ordered_tokens = core::array::from_fn(|target_index| {
            let local_role = if target_index == 0 {
                ProducerIsolatedSpscLocalRoleV1::Producer
            } else {
                ProducerIsolatedSpscLocalRoleV1::Consumer
            };
            core::array::from_fn(|token_index| {
                let rights = if token_index < REGION_COUNT {
                    protected_endpoint_region_rights_v1((token_index + 1) as u16, local_role as u16)
                        .expect("region rights")
                } else {
                    let direction = if token_index == REGION_COUNT {
                        ProtectedEndpointRegionRoleV1::RequestData
                    } else {
                        ProtectedEndpointRegionRoleV1::ResponseData
                    };
                    abi::protected_endpoint::protected_endpoint_eventtx_rights_v1(
                        direction as u16,
                        local_role as u16,
                    )
                    .expect("EventTx rights")
                };
                Capability {
                    res_id: resources[token_index].0,
                    rights,
                    mac: 0xA000_0000_0000_0000 | ((target_index as u64) << 32) | token_index as u64,
                }
            })
        });
        (
            layout,
            extents,
            [[0x51; 32], [0x52; 32]],
            [[0x61; 32], [0x62; 32]],
            ordered_tokens,
        )
    }

    #[test]
    fn ram_capacity_bootinfo_layout_accepts_ram_prefix_and_enforces_total_bound() {
        // These offsets are BootInfo positions, never control-slot indices.
        let ranges = core::array::from_fn(|index| BootCapRangeV1 {
            offset: 1942 + index as u32,
            count: 1,
        });
        assert!(
            ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new(
                [ranges; TARGET_COUNT],
                [1948; TARGET_COUNT],
                [0; TARGET_COUNT]
            )
            .is_some()
        );
        let limit = crate::cap::table::MAX_RESIDENT_CAPS_PER_PROC_V1 as u32;
        assert!(
            ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new(
                [ranges; TARGET_COUNT],
                [limit; TARGET_COUNT],
                [0; TARGET_COUNT]
            )
            .is_some()
        );
        for counts in [
            [limit + 1, limit],
            [limit, limit + 1],
            [0, limit],
            [1947, limit],
        ] {
            assert!(
                ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new(
                    [ranges; TARGET_COUNT],
                    counts,
                    [0; TARGET_COUNT]
                )
                .is_none()
            );
        }
    }

    #[test]
    fn endpoint_grants_reject_repeated_reordered_or_wide_cap_ranges_and_swapped_tokens() {
        let ordered: [_; TARGET_CAP_COUNT] = core::array::from_fn(|index| BootCapRangeV1 {
            offset: 10 + index as u32,
            count: 1,
        });
        let layout = |ranges| {
            ProtectedEndpointBootInfoGrantLayoutShapeV1::try_new([ranges; 2], [128; 2], [0; 2])
        };
        assert!(layout(ordered).is_some());
        let (mut repeated, mut reordered, mut outside, mut wide) =
            (ordered, ordered, ordered, ordered);
        repeated[1] = repeated[0];
        reordered.swap(1, 2);
        outside[5].offset = 128;
        wide[3].count = 2;
        for ranges in [repeated, reordered, outside, wide] {
            assert!(layout(ranges).is_none());
        }
        let (layout, extents, mappings, events, tokens) = producer_isolated_spsc_t1_test_inputs();
        let grants = |tokens| {
            compose_protected_endpoint_boot_grant_set_exact(
                protected_endpoint_t1_test_identities(),
                17,
                [0x3000_0000, 0x4000_0000],
                0x0400_0000,
                layout,
                extents,
                mappings,
                events,
                tokens,
            )
        };
        assert!(grants(tokens).is_some());
        let mut swapped = tokens;
        swapped[0].swap(0, 1);
        assert!(grants(swapped).is_none());
    }

    #[test]
    fn common_pair_digest_needs_both_sealed_owners_the_exact_order_and_nonzero_digests() {
        let identities = protected_endpoint_t1_test_identities();
        let receipt = ProtectedEndpointSetReceiptV1 {
            participants: identities,
            endpoint_generation: 7,
            common_binding_digest: [1; 32],
            normative_endpoint_digest: [2; 32],
            local_projection_digests: [[3; 32], [4; 32]],
            bootinfo_write_digests: [[5; 32], [6; 32]],
            bootinfo_seal_digests: [[7; 32], [8; 32]],
            bootinfo_binding_digests: [[9; 32], [10; 32]],
            target_projection_digests: [[11; 32], [12; 32]],
            endpoint_set_digest: [13; 32],
        };
        let digest = protected_endpoint_common_pair_constructor_digest_exact_v1;
        assert!(digest(true, true, receipt, identities).is_some());
        assert!(digest(false, true, receipt, identities).is_none());
        assert!(digest(true, false, receipt, identities).is_none());
        assert!(digest(true, true, receipt, [identities[1], identities[0]]).is_none());
        let (mut no_set, mut no_seal) = (receipt, receipt);
        no_set.endpoint_set_digest = [0; 32];
        no_seal.bootinfo_seal_digests[1] = [0; 32];
        for receipt in [no_set, no_seal] {
            assert!(digest(true, true, receipt, identities).is_none());
        }
    }

    #[test]
    fn endpoint_plan_rejects_page_overflow_wrong_rights_and_writable_peer() {
        let extents = protected_endpoint_test_extents([2048, 1, 1, 1]);
        let producer_ranges =
            protected_endpoint_test_ranges(&extents, ProducerIsolatedSpscLocalRoleV1::Producer);
        let consumer_ranges =
            protected_endpoint_test_ranges(&extents, ProducerIsolatedSpscLocalRoleV1::Consumer);
        assert!(
            ProtectedEndpointPlanV1::try_new(
                extents,
                producer_ranges,
                consumer_ranges,
                0x1000_0000,
                0x1000_0000,
                0x0400_0000,
                NamespaceId::new(0x7101),
                NamespaceId::new(0x7102),
                1,
                1,
            )
            .is_some()
        );

        let over_budget_extents = protected_endpoint_test_extents([2048, 2, 1, 1]);
        assert!(
            ProtectedEndpointPlanV1::try_new(
                over_budget_extents,
                protected_endpoint_test_ranges(
                    &over_budget_extents,
                    ProducerIsolatedSpscLocalRoleV1::Producer,
                ),
                protected_endpoint_test_ranges(
                    &over_budget_extents,
                    ProducerIsolatedSpscLocalRoleV1::Consumer,
                ),
                0x1000_0000,
                0x1000_0000,
                0x0400_0000,
                NamespaceId::new(0x7111),
                NamespaceId::new(0x7112),
                1,
                1,
            )
            .is_none()
        );

        let mut wrong_rights = producer_ranges;
        wrong_rights[0].required_perms &= !MAPPING_LEASE_PERM_WRITE;
        assert!(!target_ranges_are_exact(
            &extents,
            ProducerIsolatedSpscLocalRoleV1::Producer,
            &wrong_rights,
        ));

        let mut writable_peer = consumer_ranges;
        writable_peer[0].required_perms |= MAPPING_LEASE_PERM_WRITE;
        assert!(!target_ranges_are_exact(
            &extents,
            ProducerIsolatedSpscLocalRoleV1::Consumer,
            &writable_peer,
        ));

        assert!(protected_endpoint_total_page_budget_allows(
            PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1 - 1,
            1,
        ));
        assert!(!protected_endpoint_total_page_budget_allows(
            PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1,
            1,
        ));
        assert!(!protected_endpoint_total_page_budget_allows(usize::MAX, 1,));
    }

    #[test]
    fn contiguous_extent_digest_is_normative_and_ignores_caller_digest() {
        static TABLE: ResTable<16> = ResTable::new();
        const OWNER: u32 = 0xD101;
        let base = ResId::make(0, 0x801);
        let group = TABLE
            .claim_fresh_contiguous_group_dependency_authority(base, 2, OWNER)
            .expect("fresh exact extent authority");
        let geometry = ProtectedEndpointContiguousExtentV1 {
            version: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1,
            size: PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1,
            region_role: ProtectedEndpointRegionRoleV1::RequestData as u16,
            flags: 0,
            base_pfn: base.payload(),
            page_count: 2,
            extent_generation: 0,
            extent_digest: abi::proof::Digest256::zero(),
            reserved0: [0; 8],
        };
        let canonical =
            canonical_extent_from_group(geometry, &group).expect("canonical descriptor");
        assert_eq!(canonical.extent_generation, group.group_authority_epoch());
        assert!(!canonical.extent_digest.is_zero());

        let mut expected = Sha256::new();
        expected.update(b"kagiroi.protected_endpoint.contiguous_extent.v1\0");
        expected.update(canonical.version.to_le_bytes());
        expected.update(canonical.size.to_le_bytes());
        expected.update(canonical.region_role.to_le_bytes());
        expected.update(canonical.flags.to_le_bytes());
        expected.update(canonical.base_pfn.to_le_bytes());
        expected.update(canonical.page_count.to_le_bytes());
        expected.update(canonical.extent_generation.to_le_bytes());
        expected.update([0u8; 32]);
        expected.update([0u8; 8]);
        assert!(group.for_each_authority_tuple_exact(|tuple| {
            assert_eq!(tuple[11], 0);
            expected.update(tuple);
        }));
        assert_eq!(
            canonical.extent_digest,
            abi::proof::Digest256::from_bytes(expected.finalize().into())
        );

        let mut caller_forged = geometry;
        caller_forged.extent_generation = u64::MAX;
        caller_forged.extent_digest = abi::proof::Digest256::from_bytes([0xA5; 32]);
        assert_eq!(
            canonical_extent_from_group(caller_forged, &group),
            Some(canonical),
            "descriptor authority is always re-derived from the retained group"
        );
        let mut dependencies = alloc::vec::Vec::new();
        assert!(group.append_release_dependencies_exact(&mut dependencies));
        let reservation = match TABLE
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[OWNER],
                &[OWNER],
                &[],
                &dependencies,
            )
            .unwrap()
        {
            crate::cap::res_table::ResGroupExitReservationBegin::Owner(owner) => owner,
            _ => panic!("fresh extent reservation"),
        };
        assert!(canonical_extent_from_group(geometry, &group).is_none());
        assert_eq!(
            canonical_extent_from_group_scan(geometry, &group, |visit| group
                .for_each_reserved_authority_tuple_exact(&reservation, visit)),
            Some(canonical)
        );
        drop(reservation);
        drop(group);
    }
}

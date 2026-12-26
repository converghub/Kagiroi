//! ABI-minor `0x0011` protected-endpoint contract freeze.
//!
//! This module freezes identifiers, geometry, rights, budgets, and copyable
//! wire records only. The feature remains unadvertised and no constructor or
//! runtime activation path is exposed in this ABI minor.

use crate::bootinfo::BootCapRangeV1;
use crate::capability::{CapToken, Rights};
use crate::proof::Digest256;
use sha2::{Digest, Sha256};

pub const PROTECTED_ENDPOINT_ABI_VERSION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1: u16 = 2;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectedEndpointObjectKindV1 {
    SpscRegionProjection = PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1,
    ExecutionLifecycleBinding = PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProtectedEndpointRegionRoleV1 {
    #[default]
    Invalid = 0,
    RequestData = 1,
    RequestControl = 2,
    ResponseData = 3,
    ResponseControl = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscLocalRoleV1 {
    #[default]
    Invalid = 0,
    Producer = 1,
    Consumer = 2,
}

const PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_DATA_V1: u16 =
    ProtectedEndpointRegionRoleV1::RequestData as u16;
const PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_CONTROL_V1: u16 =
    ProtectedEndpointRegionRoleV1::RequestControl as u16;
const PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_DATA_V1: u16 =
    ProtectedEndpointRegionRoleV1::ResponseData as u16;
const PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_CONTROL_V1: u16 =
    ProtectedEndpointRegionRoleV1::ResponseControl as u16;
const PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_PRODUCER_V1: u16 =
    ProducerIsolatedSpscLocalRoleV1::Producer as u16;
const PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_CONSUMER_V1: u16 =
    ProducerIsolatedSpscLocalRoleV1::Consumer as u16;

pub const PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_VERSION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1: u16 = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtectedEndpointContiguousExtentV1 {
    pub version: u16,
    pub size: u16,
    pub region_role: u16,
    pub flags: u16,
    pub base_pfn: u32,
    pub page_count: u32,
    pub extent_generation: u64,
    pub extent_digest: Digest256,
    pub reserved0: [u8; 8],
}

pub const PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1: u16 = 1;
pub const PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1: u16 = 160;
pub const PRODUCER_ISOLATED_SPSC_LOCAL_PROJECTION_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.producer_isolated_spsc.local_projection.v1\0";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProducerIsolatedSpscBootGrantV1 {
    pub version: u16,
    pub size: u16,
    pub local_role: u16,
    pub flags: u16,
    pub endpoint_generation: u64,
    pub local_pid: u32,
    pub peer_pid: u32,
    pub local_window_uva: u64,
    pub window_bytes: u64,
    pub request_data: BootCapRangeV1,
    pub request_control: BootCapRangeV1,
    pub response_data: BootCapRangeV1,
    pub response_control: BootCapRangeV1,
    pub request_eventtx: BootCapRangeV1,
    pub response_eventtx: BootCapRangeV1,
    pub endpoint_digest: Digest256,
    pub local_projection_digest: Digest256,
    pub reserved0: [u8; 8],
}

pub const PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1: u16 = 264;
pub const PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1: u16 = 1;
pub const PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1: u16 = 120;

/// Policy-free input for correlating one copied local BootInfo projection with
/// the Kernel's retained endpoint owner.
///
/// This record contains copyable observations only. It conveys no authority,
/// acceptance eligibility, or release proof.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtectedEndpointLocalProjectionVerificationRequestV1 {
    pub version: u16,
    pub size: u16,
    pub local_pid: u32,
    pub grant: ProducerIsolatedSpscBootGrantV1,
    pub ordered_tokens: [CapToken; PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1],
}

/// Correlation-only result for one exact retained local projection.
///
/// `verification_digest` binds private Kernel evidence and therefore cannot be
/// recomputed from this public record. Shared validation checks only its
/// nonzero shape and its exact correlation with the submitted request.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtectedEndpointLocalProjectionVerificationReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: u16,
    pub local_pid: u32,
    pub reserved1: u32,
    pub endpoint_generation: u64,
    pub normative_endpoint_digest: Digest256,
    pub local_projection_digest: Digest256,
    pub verification_digest: Digest256,
}

pub const PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1: u16 = 1;
pub const PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1: u16 = 128;
pub const PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1: u16 = 64;
pub const PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1: u32 = u32::from_le_bytes(*b"PISD");
pub const PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1: u32 = u32::from_le_bytes(*b"PISC");
pub const PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_VERSION_V1: u16 = 1;
pub const PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_SIZE_V1: u16 = 256;
pub const PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.producer_isolated_spsc.runtime_event.v1\0";
pub const PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1: u16 = 1;
pub const PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1: u16 = 32;
pub const PRODUCER_ISOLATED_SPSC_PUBLICATION_STATE_MASK_V1: u64 = 0xff;
pub const PRODUCER_ISOLATED_SPSC_PUBLICATION_DIRECTION_MASK_V1: u64 = 0xff00;
pub const PRODUCER_ISOLATED_SPSC_PUBLICATION_RESERVED_MASK_V1: u64 =
    !(PRODUCER_ISOLATED_SPSC_PUBLICATION_STATE_MASK_V1
        | PRODUCER_ISOLATED_SPSC_PUBLICATION_DIRECTION_MASK_V1);

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscDirectionV1 {
    #[default]
    Invalid = 0,
    Request = 1,
    Response = 2,
}

impl ProducerIsolatedSpscDirectionV1 {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Request),
            2 => Some(Self::Response),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscSlotStateV1 {
    #[default]
    Invalid = 0,
    Empty = 1,
    Reserved = 2,
    Ready = 3,
    Consuming = 4,
    Invalidating = 5,
    Invalidated = 6,
}

impl ProducerIsolatedSpscSlotStateV1 {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Empty),
            2 => Some(Self::Reserved),
            3 => Some(Self::Ready),
            4 => Some(Self::Consuming),
            5 => Some(Self::Invalidating),
            6 => Some(Self::Invalidated),
            _ => None,
        }
    }
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscRuntimeReasonV1 {
    #[default]
    None = 0,
    /// Pre-candidate typed blocker only; never a runtime event.
    SubstrateUnavailable = 1,
    /// Pre-candidate typed blocker only; never a runtime event.
    ProjectionInvalid = 2,
    /// Pre-verification typed blocker only; never a runtime event.
    RetainedOwnerRejected = 3,
    Full = 4,
    Incomplete = 5,
    SequenceGap = 6,
    SequenceExhausted = 7,
    EndpointGenerationMismatch = 8,
    OperationGenerationMismatch = 9,
    CacheMaintenanceFailed = 10,
    EventTxSignalFailed = 11,
    EventTxWaitFailed = 12,
    ResourceLost = 13,
    ProcessLost = 14,
    MappingLost = 15,
    EventTxLost = 16,
    EndpointOwnerLost = 17,
    CompletionViolation = 18,
}

impl ProducerIsolatedSpscRuntimeReasonV1 {
    pub const fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            0 => Some(Self::None),
            1 => Some(Self::SubstrateUnavailable),
            2 => Some(Self::ProjectionInvalid),
            3 => Some(Self::RetainedOwnerRejected),
            4 => Some(Self::Full),
            5 => Some(Self::Incomplete),
            6 => Some(Self::SequenceGap),
            7 => Some(Self::SequenceExhausted),
            8 => Some(Self::EndpointGenerationMismatch),
            9 => Some(Self::OperationGenerationMismatch),
            10 => Some(Self::CacheMaintenanceFailed),
            11 => Some(Self::EventTxSignalFailed),
            12 => Some(Self::EventTxWaitFailed),
            13 => Some(Self::ResourceLost),
            14 => Some(Self::ProcessLost),
            15 => Some(Self::MappingLost),
            16 => Some(Self::EventTxLost),
            17 => Some(Self::EndpointOwnerLost),
            18 => Some(Self::CompletionViolation),
            _ => None,
        }
    }
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscRuntimeEventKindV1 {
    #[default]
    ProjectionPrepared = 1,
    LocalParserReady = 2,
    SlotReserved = 3,
    SlotReady = 4,
    SlotConsuming = 5,
    SlotConsumed = 6,
    Invalidated = 7,
    Complete = 8,
}

impl ProducerIsolatedSpscRuntimeEventKindV1 {
    pub const fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::ProjectionPrepared),
            2 => Some(Self::LocalParserReady),
            3 => Some(Self::SlotReserved),
            4 => Some(Self::SlotReady),
            5 => Some(Self::SlotConsuming),
            6 => Some(Self::SlotConsumed),
            7 => Some(Self::Invalidated),
            8 => Some(Self::Complete),
            _ => None,
        }
    }
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProducerIsolatedSpscCacheOperationV1 {
    #[default]
    Invalid = 0,
    CleanForPeer = 1,
    InvalidateForLocal = 2,
}

impl ProducerIsolatedSpscCacheOperationV1 {
    pub const fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::CleanForPeer),
            2 => Some(Self::InvalidateForLocal),
            _ => None,
        }
    }
}

/// Writer-owned header at byte zero of each request/response data region.
///
/// The wire is little-endian. `publication` is the only atomically accessed
/// word and is naturally aligned for an `AtomicU64` raw-pointer overlay. Live
/// code must not form `&Self` over writer-mutable shared memory: it performs a
/// Release/Acquire publication operation through that overlay and validates a
/// detached immutable snapshot.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProducerIsolatedSpscDataPageHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub size: u16,
    pub publication: u64,
    pub endpoint_generation: u64,
    pub tail_sequence: u64,
    pub direction_generation: u64,
    pub payload_len: u32,
    pub reserved0: u32,
    pub payload_digest: Digest256,
    pub reserved1: [u8; 48],
}

/// Reader-owned header at byte zero of each request/response control region.
///
/// The reader publishes `Consuming`, then terminal `Empty` plus the exact ACK.
/// Invalidation is latched here before any slot or capability can be reused.
/// The same little-endian atomic-overlay and detached-snapshot rules as the
/// data header apply.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProducerIsolatedSpscControlPageHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub size: u16,
    pub publication: u64,
    pub endpoint_generation: u64,
    pub head_sequence: u64,
    pub ack_sequence: u64,
    pub ack_direction_generation: u64,
    pub event_sequence: u64,
    pub runtime_reason: u16,
    pub reserved0: u16,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProducerIsolatedSpscCacheRangeV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub region_role: u16,
    pub flags: u32,
    pub reserved0: u32,
    pub offset: u64,
    pub len: u64,
}

/// Diagnostic structured event emitted by the disconnected Phase-5 runtime.
///
/// A local parser event is not Kernel authority. Phase 6 must bind both
/// `LocalParserReady` events to retained-owner verification in one endpoint
/// episode before payload admission.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProducerIsolatedSpscRuntimeEventV1 {
    pub version: u16,
    pub size: u16,
    pub kind: u16,
    pub direction: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub runtime_reason: u16,
    pub local_role: u16,
    pub state_before: u8,
    pub state_after: u8,
    pub local_pid: u32,
    pub peer_pid: u32,
    pub endpoint_generation: u64,
    pub direction_generation: u64,
    pub slot_sequence: u64,
    pub event_sequence: u64,
    pub payload_len: u32,
    pub reserved0: u32,
    pub endpoint_digest: Digest256,
    pub local_projection_digest: Digest256,
    pub payload_digest: Digest256,
    pub verification_digest: Digest256,
    pub event_digest: Digest256,
    pub reserved1: [u8; 32],
}

pub const fn producer_isolated_spsc_publication_word_v1(
    direction: ProducerIsolatedSpscDirectionV1,
    state: ProducerIsolatedSpscSlotStateV1,
) -> Option<u64> {
    if matches!(direction, ProducerIsolatedSpscDirectionV1::Invalid)
        || matches!(state, ProducerIsolatedSpscSlotStateV1::Invalid)
    {
        return None;
    }
    Some((state as u64) | ((direction as u64) << 8))
}

pub const fn decode_producer_isolated_spsc_publication_word_v1(
    publication: u64,
) -> Option<(
    ProducerIsolatedSpscDirectionV1,
    ProducerIsolatedSpscSlotStateV1,
)> {
    if publication & PRODUCER_ISOLATED_SPSC_PUBLICATION_RESERVED_MASK_V1 != 0 {
        return None;
    }
    let state = ProducerIsolatedSpscSlotStateV1::from_raw(
        (publication & PRODUCER_ISOLATED_SPSC_PUBLICATION_STATE_MASK_V1) as u8,
    );
    let direction = ProducerIsolatedSpscDirectionV1::from_raw(
        ((publication & PRODUCER_ISOLATED_SPSC_PUBLICATION_DIRECTION_MASK_V1) >> 8) as u8,
    );
    match (direction, state) {
        (Some(direction), Some(state)) => Some((direction, state)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProducerIsolatedSpscRuntimeWireErrorV1 {
    InvalidMagic,
    UnsupportedVersion,
    InvalidSize,
    InvalidPublication,
    InvalidEndpointGeneration,
    InvalidDirectionGeneration,
    InvalidSequence,
    InvalidPayloadLength,
    InvalidPayloadDigest,
    InvalidRuntimeReason,
    InvalidEventKind,
    InvalidLocalRole,
    InvalidPid,
    InvalidProofBoundary,
    InvalidCacheRange,
    NonZeroReserved,
    EventDigestMismatch,
}

/// Validate a detached immutable snapshot captured only after an atomic
/// publication-word observation. This function must never receive a reference
/// formed over a live writer-mutable shared page.
pub fn validate_producer_isolated_spsc_data_header_snapshot_v1(
    header: &ProducerIsolatedSpscDataPageHeaderV1,
    region_bytes: u64,
) -> Result<(), ProducerIsolatedSpscRuntimeWireErrorV1> {
    if header.magic != PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidMagic);
    }
    if header.version != PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::UnsupportedVersion);
    }
    if header.size != PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSize);
    }
    let Some((_, state)) = decode_producer_isolated_spsc_publication_word_v1(header.publication)
    else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    };
    if matches!(state, ProducerIsolatedSpscSlotStateV1::Consuming) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    }
    if header.endpoint_generation == 0 || header.endpoint_generation == u64::MAX {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidEndpointGeneration);
    }
    if header.direction_generation == 0 || header.direction_generation == u64::MAX {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidDirectionGeneration);
    }
    if header.tail_sequence == 0 || header.tail_sequence == u64::MAX {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSequence);
    }
    if u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1) > region_bytes {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadLength);
    }
    // Reserved publishes only the slot identity. Its writer may currently be
    // copying payload_len/digest before the Release store of Ready; those raw
    // fields neither authenticate bytes nor authorize a payload read yet.
    if state != ProducerIsolatedSpscSlotStateV1::Reserved {
        let total_bytes = u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1)
            .checked_add(u64::from(header.payload_len))
            .ok_or(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadLength)?;
        if total_bytes > region_bytes {
            return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadLength);
        }
        if matches!(state, ProducerIsolatedSpscSlotStateV1::Ready)
            && (header.payload_len == 0 || header.payload_digest.is_zero())
        {
            return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadDigest);
        }
        if matches!(state, ProducerIsolatedSpscSlotStateV1::Empty)
            && (header.payload_len != 0 || !header.payload_digest.is_zero())
        {
            return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadDigest);
        }
        if (header.payload_len == 0) != header.payload_digest.is_zero() {
            return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadDigest);
        }
    }
    if header.reserved0 != 0 || header.reserved1 != [0; 48] {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::NonZeroReserved);
    }
    Ok(())
}

/// Validate a detached immutable snapshot captured only after an atomic
/// publication-word observation. This function must never receive a reference
/// formed over a live writer-mutable shared page.
pub fn validate_producer_isolated_spsc_control_header_snapshot_v1(
    header: &ProducerIsolatedSpscControlPageHeaderV1,
) -> Result<(), ProducerIsolatedSpscRuntimeWireErrorV1> {
    if header.magic != PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidMagic);
    }
    if header.version != PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::UnsupportedVersion);
    }
    if header.size != PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSize);
    }
    let Some((_, state)) = decode_producer_isolated_spsc_publication_word_v1(header.publication)
    else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    };
    if matches!(
        state,
        ProducerIsolatedSpscSlotStateV1::Reserved | ProducerIsolatedSpscSlotStateV1::Ready
    ) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    }
    if header.endpoint_generation == 0 || header.endpoint_generation == u64::MAX {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidEndpointGeneration);
    }
    if header.head_sequence == u64::MAX
        || header.ack_sequence == u64::MAX
        || header.ack_sequence > header.head_sequence
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSequence);
    }
    if header.ack_direction_generation == u64::MAX || header.event_sequence == u64::MAX {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidDirectionGeneration);
    }
    let Some(reason) = ProducerIsolatedSpscRuntimeReasonV1::from_raw(header.runtime_reason) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason);
    };
    let invalid = matches!(
        state,
        ProducerIsolatedSpscSlotStateV1::Invalidating
            | ProducerIsolatedSpscSlotStateV1::Invalidated
    );
    if invalid == matches!(reason, ProducerIsolatedSpscRuntimeReasonV1::None) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason);
    }
    if header.reserved0 != 0 || header.reserved1 != 0 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::NonZeroReserved);
    }
    Ok(())
}

pub fn validate_producer_isolated_spsc_cache_range_shape_v1(
    range: &ProducerIsolatedSpscCacheRangeV1,
    region_bytes: u64,
) -> Result<(), ProducerIsolatedSpscRuntimeWireErrorV1> {
    if range.version != PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::UnsupportedVersion);
    }
    if range.size != PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSize);
    }
    if ProducerIsolatedSpscCacheOperationV1::from_raw(range.operation).is_none()
        || !matches!(
            range.region_role,
            x if x == ProtectedEndpointRegionRoleV1::RequestData as u16
                || x == ProtectedEndpointRegionRoleV1::RequestControl as u16
                || x == ProtectedEndpointRegionRoleV1::ResponseData as u16
                || x == ProtectedEndpointRegionRoleV1::ResponseControl as u16
        )
        || range.flags != 0
        || range.reserved0 != 0
        || range.len == 0
        || range
            .offset
            .checked_add(range.len)
            .is_none_or(|end| end > region_bytes)
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidCacheRange);
    }
    Ok(())
}

pub fn validate_producer_isolated_spsc_cache_range_exact_v1(
    range: &ProducerIsolatedSpscCacheRangeV1,
    expected_operation: ProducerIsolatedSpscCacheOperationV1,
    expected_region_role: ProtectedEndpointRegionRoleV1,
    expected_offset: u64,
    expected_len: u64,
    region_bytes: u64,
) -> Result<(), ProducerIsolatedSpscRuntimeWireErrorV1> {
    validate_producer_isolated_spsc_cache_range_shape_v1(range, region_bytes)?;
    if range.operation != expected_operation as u16
        || range.region_role != expected_region_role as u16
        || range.offset != expected_offset
        || range.len != expected_len
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidCacheRange);
    }
    Ok(())
}

pub fn producer_isolated_spsc_runtime_event_digest_v1(
    event: &ProducerIsolatedSpscRuntimeEventV1,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_DIGEST_DOMAIN_V1);
    hasher.update(event.version.to_le_bytes());
    hasher.update(event.size.to_le_bytes());
    hasher.update(event.kind.to_le_bytes());
    hasher.update(event.direction.to_le_bytes());
    hasher.update([event.acceptance_eligible, event.release_proof]);
    hasher.update(event.runtime_reason.to_le_bytes());
    hasher.update(event.local_role.to_le_bytes());
    hasher.update([event.state_before, event.state_after]);
    hasher.update(event.local_pid.to_le_bytes());
    hasher.update(event.peer_pid.to_le_bytes());
    hasher.update(event.endpoint_generation.to_le_bytes());
    hasher.update(event.direction_generation.to_le_bytes());
    hasher.update(event.slot_sequence.to_le_bytes());
    hasher.update(event.event_sequence.to_le_bytes());
    hasher.update(event.payload_len.to_le_bytes());
    hasher.update(event.reserved0.to_le_bytes());
    hasher.update(event.endpoint_digest.as_bytes());
    hasher.update(event.local_projection_digest.as_bytes());
    hasher.update(event.payload_digest.as_bytes());
    hasher.update(event.verification_digest.as_bytes());
    Digest256::from_bytes(hasher.finalize().into())
}

pub const fn producer_isolated_spsc_runtime_transition_is_exact_v1(
    kind: ProducerIsolatedSpscRuntimeEventKindV1,
    direction: ProducerIsolatedSpscDirectionV1,
    local_role: u16,
    state_before: ProducerIsolatedSpscSlotStateV1,
    state_after: ProducerIsolatedSpscSlotStateV1,
) -> bool {
    let writer_role = match direction {
        ProducerIsolatedSpscDirectionV1::Request => {
            ProducerIsolatedSpscLocalRoleV1::Producer as u16
        }
        ProducerIsolatedSpscDirectionV1::Response => {
            ProducerIsolatedSpscLocalRoleV1::Consumer as u16
        }
        ProducerIsolatedSpscDirectionV1::Invalid => return false,
    };
    let reader_role = match direction {
        ProducerIsolatedSpscDirectionV1::Request => {
            ProducerIsolatedSpscLocalRoleV1::Consumer as u16
        }
        ProducerIsolatedSpscDirectionV1::Response => {
            ProducerIsolatedSpscLocalRoleV1::Producer as u16
        }
        ProducerIsolatedSpscDirectionV1::Invalid => return false,
    };
    match kind {
        ProducerIsolatedSpscRuntimeEventKindV1::ProjectionPrepared
        | ProducerIsolatedSpscRuntimeEventKindV1::LocalParserReady => {
            local_role == writer_role
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Empty)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Empty)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::SlotReserved => {
            local_role == writer_role
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Empty)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Reserved)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::SlotReady => {
            local_role == writer_role
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Reserved)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Ready)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::SlotConsuming => {
            local_role == reader_role
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Ready)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Consuming)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::SlotConsumed => {
            local_role == reader_role
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Consuming)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Empty)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::Invalidated => {
            !matches!(
                state_before,
                ProducerIsolatedSpscSlotStateV1::Invalid
                    | ProducerIsolatedSpscSlotStateV1::Invalidated
            ) && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Invalidated)
        }
        ProducerIsolatedSpscRuntimeEventKindV1::Complete => {
            matches!(direction, ProducerIsolatedSpscDirectionV1::Response)
                && local_role == ProducerIsolatedSpscLocalRoleV1::Producer as u16
                && matches!(state_before, ProducerIsolatedSpscSlotStateV1::Empty)
                && matches!(state_after, ProducerIsolatedSpscSlotStateV1::Empty)
        }
    }
}

pub fn validate_producer_isolated_spsc_runtime_event_v1(
    event: &ProducerIsolatedSpscRuntimeEventV1,
) -> Result<(), ProducerIsolatedSpscRuntimeWireErrorV1> {
    if event.version != PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_VERSION_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::UnsupportedVersion);
    }
    if event.size != PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_SIZE_V1 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSize);
    }
    let Some(kind) = ProducerIsolatedSpscRuntimeEventKindV1::from_raw(event.kind) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidEventKind);
    };
    if event.direction > u16::from(u8::MAX) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    }
    let Some(direction) = ProducerIsolatedSpscDirectionV1::from_raw(event.direction as u8) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    };
    let Some(state_before) = ProducerIsolatedSpscSlotStateV1::from_raw(event.state_before) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    };
    let Some(state_after) = ProducerIsolatedSpscSlotStateV1::from_raw(event.state_after) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    };
    if event.local_role != ProducerIsolatedSpscLocalRoleV1::Producer as u16
        && event.local_role != ProducerIsolatedSpscLocalRoleV1::Consumer as u16
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidLocalRole);
    }
    if !producer_isolated_spsc_runtime_transition_is_exact_v1(
        kind,
        direction,
        event.local_role,
        state_before,
        state_after,
    ) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(event.local_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(event.peer_pid)
        || event.local_pid == event.peer_pid
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPid);
    }
    if event.acceptance_eligible != 0 || event.release_proof != 0 {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidProofBoundary);
    }
    if event.endpoint_generation == 0
        || event.endpoint_generation == u64::MAX
        || event.direction_generation == 0
        || event.direction_generation == u64::MAX
        || event.slot_sequence == 0
        || event.slot_sequence == u64::MAX
        || event.event_sequence == 0
        || event.event_sequence == u64::MAX
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidSequence);
    }
    let Some(reason) = ProducerIsolatedSpscRuntimeReasonV1::from_raw(event.runtime_reason) else {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason);
    };
    if matches!(
        reason,
        ProducerIsolatedSpscRuntimeReasonV1::SubstrateUnavailable
            | ProducerIsolatedSpscRuntimeReasonV1::ProjectionInvalid
            | ProducerIsolatedSpscRuntimeReasonV1::RetainedOwnerRejected
    ) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason);
    }
    if matches!(kind, ProducerIsolatedSpscRuntimeEventKindV1::Invalidated)
        == matches!(reason, ProducerIsolatedSpscRuntimeReasonV1::None)
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason);
    }
    if event.endpoint_digest.is_zero()
        || event.local_projection_digest.is_zero()
        || (!matches!(
            kind,
            ProducerIsolatedSpscRuntimeEventKindV1::ProjectionPrepared
        ) && event.verification_digest.is_zero())
        || (event.payload_len == 0) != event.payload_digest.is_zero()
    {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadDigest);
    }
    if event.reserved0 != 0 || event.reserved1 != [0; 32] {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::NonZeroReserved);
    }
    if event.event_digest != producer_isolated_spsc_runtime_event_digest_v1(event) {
        return Err(ProducerIsolatedSpscRuntimeWireErrorV1::EventDigestMismatch);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectedEndpointLocalProjectionValidationErrorV1 {
    InvalidWireSize,
    UnsupportedVersion,
    InvalidRecordSize,
    InvalidLocalPid,
    InvalidPeerPid,
    LocalPidMismatch,
    DuplicateParticipant,
    InvalidLocalRole,
    NonZeroFlags,
    InvalidEndpointGeneration,
    InvalidWindow,
    InvalidCapRanges,
    CapRangeOutOfBounds,
    InvalidTokenType,
    InvalidTokenRights,
    InvalidTokenIdentity,
    DuplicateToken,
    ZeroEndpointDigest,
    ZeroLocalProjectionDigest,
    LocalProjectionDigestMismatch,
    NonZeroReserved,
    InvalidProofBoundary,
    CorrelationMismatch,
    ZeroVerificationDigest,
}

/// Encode one exact protected-endpoint extent without relying on Rust padding
/// or target endianness.
pub fn encode_protected_endpoint_contiguous_extent_v1(
    extent: ProtectedEndpointContiguousExtentV1,
) -> [u8; PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1 as usize] {
    let mut bytes = [0u8; PROTECTED_ENDPOINT_CONTIGUOUS_EXTENT_SIZE_V1 as usize];
    bytes[0..2].copy_from_slice(&extent.version.to_le_bytes());
    bytes[2..4].copy_from_slice(&extent.size.to_le_bytes());
    bytes[4..6].copy_from_slice(&extent.region_role.to_le_bytes());
    bytes[6..8].copy_from_slice(&extent.flags.to_le_bytes());
    bytes[8..12].copy_from_slice(&extent.base_pfn.to_le_bytes());
    bytes[12..16].copy_from_slice(&extent.page_count.to_le_bytes());
    bytes[16..24].copy_from_slice(&extent.extent_generation.to_le_bytes());
    bytes[24..56].copy_from_slice(extent.extent_digest.as_bytes());
    bytes[56..64].copy_from_slice(&extent.reserved0);
    bytes
}

/// Encode one exact 16-byte capability token in BootInfo wire order.
pub fn encode_protected_endpoint_cap_token_v1(token: CapToken) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0..4].copy_from_slice(&token.res_id.to_le_bytes());
    bytes[4..8].copy_from_slice(&token.rights.to_le_bytes());
    bytes[8..16].copy_from_slice(&token.mac.to_le_bytes());
    bytes
}

/// Encode one exact 160-byte grant without relying on Rust padding or target
/// endianness.
pub fn encode_producer_isolated_spsc_boot_grant_v1(
    grant: ProducerIsolatedSpscBootGrantV1,
) -> [u8; PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as usize] {
    let mut bytes = [0u8; PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as usize];
    bytes[0..2].copy_from_slice(&grant.version.to_le_bytes());
    bytes[2..4].copy_from_slice(&grant.size.to_le_bytes());
    bytes[4..6].copy_from_slice(&grant.local_role.to_le_bytes());
    bytes[6..8].copy_from_slice(&grant.flags.to_le_bytes());
    bytes[8..16].copy_from_slice(&grant.endpoint_generation.to_le_bytes());
    bytes[16..20].copy_from_slice(&grant.local_pid.to_le_bytes());
    bytes[20..24].copy_from_slice(&grant.peer_pid.to_le_bytes());
    bytes[24..32].copy_from_slice(&grant.local_window_uva.to_le_bytes());
    bytes[32..40].copy_from_slice(&grant.window_bytes.to_le_bytes());
    for (index, range) in [
        grant.request_data,
        grant.request_control,
        grant.response_data,
        grant.response_control,
        grant.request_eventtx,
        grant.response_eventtx,
    ]
    .into_iter()
    .enumerate()
    {
        let offset = 40 + index * 8;
        bytes[offset..offset + 4].copy_from_slice(&range.offset.to_le_bytes());
        bytes[offset + 4..offset + 8].copy_from_slice(&range.count.to_le_bytes());
    }
    bytes[88..120].copy_from_slice(grant.endpoint_digest.as_bytes());
    bytes[120..152].copy_from_slice(grant.local_projection_digest.as_bytes());
    bytes[152..160].copy_from_slice(&grant.reserved0);
    bytes
}

fn decode_u16_le(bytes: &[u8], offset: usize) -> u16 {
    let mut value = [0u8; 2];
    value.copy_from_slice(&bytes[offset..offset + 2]);
    u16::from_le_bytes(value)
}

fn decode_u32_le(bytes: &[u8], offset: usize) -> u32 {
    let mut value = [0u8; 4];
    value.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(value)
}

fn decode_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(value)
}

fn decode_digest256(bytes: &[u8], offset: usize) -> Digest256 {
    let mut value = [0u8; 32];
    value.copy_from_slice(&bytes[offset..offset + 32]);
    Digest256::from_bytes(value)
}

fn decode_boot_cap_range_v1(bytes: &[u8], offset: usize) -> BootCapRangeV1 {
    BootCapRangeV1 {
        offset: decode_u32_le(bytes, offset),
        count: decode_u32_le(bytes, offset + 4),
    }
}

fn decode_protected_endpoint_cap_token_v1(bytes: &[u8], offset: usize) -> CapToken {
    CapToken {
        res_id: decode_u32_le(bytes, offset),
        rights: decode_u32_le(bytes, offset + 4),
        mac: decode_u64_le(bytes, offset + 8),
    }
}

fn decode_producer_isolated_spsc_boot_grant_exact_v1(
    bytes: &[u8],
) -> ProducerIsolatedSpscBootGrantV1 {
    let mut reserved0 = [0u8; 8];
    reserved0.copy_from_slice(&bytes[152..160]);
    ProducerIsolatedSpscBootGrantV1 {
        version: decode_u16_le(bytes, 0),
        size: decode_u16_le(bytes, 2),
        local_role: decode_u16_le(bytes, 4),
        flags: decode_u16_le(bytes, 6),
        endpoint_generation: decode_u64_le(bytes, 8),
        local_pid: decode_u32_le(bytes, 16),
        peer_pid: decode_u32_le(bytes, 20),
        local_window_uva: decode_u64_le(bytes, 24),
        window_bytes: decode_u64_le(bytes, 32),
        request_data: decode_boot_cap_range_v1(bytes, 40),
        request_control: decode_boot_cap_range_v1(bytes, 48),
        response_data: decode_boot_cap_range_v1(bytes, 56),
        response_control: decode_boot_cap_range_v1(bytes, 64),
        request_eventtx: decode_boot_cap_range_v1(bytes, 72),
        response_eventtx: decode_boot_cap_range_v1(bytes, 80),
        endpoint_digest: decode_digest256(bytes, 88),
        local_projection_digest: decode_digest256(bytes, 120),
        reserved0,
    }
}

/// Decode one exact 160-byte BootInfo grant without relying on Rust alignment
/// or target endianness. This validates only the policy-free grant shape; the
/// six ordered local tokens and retained Kernel owner remain separate checks.
pub fn decode_producer_isolated_spsc_boot_grant_v1(
    bytes: &[u8],
) -> Result<ProducerIsolatedSpscBootGrantV1, ProtectedEndpointLocalProjectionValidationErrorV1> {
    if bytes.len() != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as usize {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidWireSize);
    }
    let grant = decode_producer_isolated_spsc_boot_grant_exact_v1(bytes);
    protected_endpoint_local_projection_grant_shape_is_exact_v1(&grant)?;
    Ok(grant)
}

pub fn encode_protected_endpoint_local_projection_verification_request_v1(
    request: ProtectedEndpointLocalProjectionVerificationRequestV1,
) -> [u8; PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1 as usize] {
    let mut bytes =
        [0u8; PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1 as usize];
    bytes[0..2].copy_from_slice(&request.version.to_le_bytes());
    bytes[2..4].copy_from_slice(&request.size.to_le_bytes());
    bytes[4..8].copy_from_slice(&request.local_pid.to_le_bytes());
    bytes[8..168].copy_from_slice(&encode_producer_isolated_spsc_boot_grant_v1(request.grant));
    for (index, token) in request.ordered_tokens.into_iter().enumerate() {
        let offset = 168 + index * 16;
        bytes[offset..offset + 16].copy_from_slice(&encode_protected_endpoint_cap_token_v1(token));
    }
    bytes
}

pub fn decode_protected_endpoint_local_projection_verification_request_v1(
    bytes: &[u8],
) -> Result<
    ProtectedEndpointLocalProjectionVerificationRequestV1,
    ProtectedEndpointLocalProjectionValidationErrorV1,
> {
    if bytes.len() != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1 as usize {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidWireSize);
    }
    let request = ProtectedEndpointLocalProjectionVerificationRequestV1 {
        version: decode_u16_le(bytes, 0),
        size: decode_u16_le(bytes, 2),
        local_pid: decode_u32_le(bytes, 4),
        grant: decode_producer_isolated_spsc_boot_grant_exact_v1(&bytes[8..168]),
        ordered_tokens: core::array::from_fn(|index| {
            decode_protected_endpoint_cap_token_v1(bytes, 168 + index * 16)
        }),
    };
    validate_protected_endpoint_local_projection_verification_request_v1(&request)?;
    Ok(request)
}

pub fn encode_protected_endpoint_local_projection_verification_receipt_v1(
    receipt: ProtectedEndpointLocalProjectionVerificationReceiptV1,
) -> [u8; PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1 as usize] {
    let mut bytes =
        [0u8; PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1 as usize];
    bytes[0..2].copy_from_slice(&receipt.version.to_le_bytes());
    bytes[2..4].copy_from_slice(&receipt.size.to_le_bytes());
    bytes[4] = receipt.acceptance_eligible;
    bytes[5] = receipt.release_proof;
    bytes[6..8].copy_from_slice(&receipt.reserved0.to_le_bytes());
    bytes[8..12].copy_from_slice(&receipt.local_pid.to_le_bytes());
    bytes[12..16].copy_from_slice(&receipt.reserved1.to_le_bytes());
    bytes[16..24].copy_from_slice(&receipt.endpoint_generation.to_le_bytes());
    bytes[24..56].copy_from_slice(receipt.normative_endpoint_digest.as_bytes());
    bytes[56..88].copy_from_slice(receipt.local_projection_digest.as_bytes());
    bytes[88..120].copy_from_slice(receipt.verification_digest.as_bytes());
    bytes
}

pub fn decode_protected_endpoint_local_projection_verification_receipt_v1(
    bytes: &[u8],
) -> Result<
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    ProtectedEndpointLocalProjectionValidationErrorV1,
> {
    if bytes.len() != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1 as usize {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidWireSize);
    }
    let receipt = ProtectedEndpointLocalProjectionVerificationReceiptV1 {
        version: decode_u16_le(bytes, 0),
        size: decode_u16_le(bytes, 2),
        acceptance_eligible: bytes[4],
        release_proof: bytes[5],
        reserved0: decode_u16_le(bytes, 6),
        local_pid: decode_u32_le(bytes, 8),
        reserved1: decode_u32_le(bytes, 12),
        endpoint_generation: decode_u64_le(bytes, 16),
        normative_endpoint_digest: decode_digest256(bytes, 24),
        local_projection_digest: decode_digest256(bytes, 56),
        verification_digest: decode_digest256(bytes, 88),
    };
    validate_protected_endpoint_local_projection_verification_receipt_shape_v1(&receipt)?;
    Ok(receipt)
}

/// Recompute the target-local digest from one exact grant and its six ordered
/// capability tokens. Only the local digest field is zeroed; the common
/// endpoint digest remains part of the binding.
pub fn producer_isolated_spsc_local_projection_digest_v1(
    grant: ProducerIsolatedSpscBootGrantV1,
    ordered_tokens: [CapToken; PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1],
) -> Digest256 {
    let mut grant_bytes = encode_producer_isolated_spsc_boot_grant_v1(grant);
    grant_bytes[120..152].fill(0);
    let mut hasher = Sha256::new();
    hasher.update(PRODUCER_ISOLATED_SPSC_LOCAL_PROJECTION_DIGEST_DOMAIN_V1);
    hasher.update(grant_bytes);
    for token in ordered_tokens {
        hasher.update(encode_protected_endpoint_cap_token_v1(token));
    }
    Digest256::from_bytes(hasher.finalize().into())
}

pub const PROTECTED_ENDPOINT_REGION_RIGHTS_ALLOWED_MASK_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_REQUEST_DATA_PRODUCER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_REQUEST_DATA_CONSUMER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_REQUEST_CONTROL_PRODUCER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_REQUEST_CONTROL_CONSUMER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_RESPONSE_DATA_PRODUCER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_RESPONSE_DATA_CONSUMER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_RESPONSE_CONTROL_PRODUCER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_RESPONSE_CONTROL_CONSUMER_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::M.bits();
pub const PROTECTED_ENDPOINT_EVENTTX_SIGNAL_RIGHTS_V1: u32 = Rights::W.bits();
pub const PROTECTED_ENDPOINT_EVENTTX_RECEIVE_RIGHTS_V1: u32 = Rights::R.bits() | Rights::S.bits();
pub const PROTECTED_ENDPOINT_EXECUTION_LIFECYCLE_BINDING_RIGHTS_V1: u32 = Rights::S.bits();

pub const fn protected_endpoint_region_rights_v1(region_role: u16, local_role: u16) -> Option<u32> {
    match (region_role, local_role) {
        (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_PRODUCER_V1,
        )
        | (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_CONTROL_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_DATA_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_CONSUMER_V1,
        ) => Some(PROTECTED_ENDPOINT_REQUEST_DATA_PRODUCER_RIGHTS_V1),
        (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_CONSUMER_V1,
        )
        | (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_CONTROL_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_DATA_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_PRODUCER_V1,
        ) => Some(PROTECTED_ENDPOINT_REQUEST_DATA_CONSUMER_RIGHTS_V1),
        _ => None,
    }
}

/// A protected region projection never accepts a caller-supplied expected
/// rights value. The exact matrix is derived from the frozen region/local
/// roles, preventing a matching but noncanonical pair from authorizing itself.
pub const fn protected_endpoint_region_rights_are_exact_v1(
    actual: u32,
    region_role: u16,
    local_role: u16,
) -> bool {
    match protected_endpoint_region_rights_v1(region_role, local_role) {
        Some(expected) => {
            actual == expected && actual & !PROTECTED_ENDPOINT_REGION_RIGHTS_ALLOWED_MASK_V1 == 0
        }
        None => false,
    }
}

pub const fn protected_endpoint_eventtx_rights_v1(
    region_role: u16,
    local_role: u16,
) -> Option<u32> {
    match (region_role, local_role) {
        (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_PRODUCER_V1,
        )
        | (
            PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_CONSUMER_V1,
        ) => Some(PROTECTED_ENDPOINT_EVENTTX_SIGNAL_RIGHTS_V1),
        (
            PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_REQUEST_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_CONSUMER_V1,
        )
        | (
            PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_DATA_V1
            | PROTECTED_ENDPOINT_REGION_ROLE_RESPONSE_CONTROL_V1,
            PRODUCER_ISOLATED_SPSC_LOCAL_ROLE_PRODUCER_V1,
        ) => Some(PROTECTED_ENDPOINT_EVENTTX_RECEIVE_RIGHTS_V1),
        _ => None,
    }
}

/// EventTx projections derive signal/receive authority from the frozen
/// direction and local role; a copied expected mask is never authoritative.
pub const fn protected_endpoint_eventtx_rights_are_exact_v1(
    actual: u32,
    region_role: u16,
    local_role: u16,
) -> bool {
    match protected_endpoint_eventtx_rights_v1(region_role, local_role) {
        Some(expected) => actual == expected,
        None => false,
    }
}

pub const fn protected_endpoint_lifecycle_binding_rights_are_exact_v1(
    actual: u32,
    object_kind: u16,
) -> bool {
    object_kind == PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1
        && actual == PROTECTED_ENDPOINT_EXECUTION_LIFECYCLE_BINDING_RIGHTS_V1
}

fn protected_endpoint_local_projection_grant_shape_is_exact_v1(
    grant: &ProducerIsolatedSpscBootGrantV1,
) -> Result<(), ProtectedEndpointLocalProjectionValidationErrorV1> {
    if grant.version != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::UnsupportedVersion);
    }
    if grant.size != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidRecordSize);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(grant.local_pid) {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidLocalPid);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(grant.peer_pid) {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidPeerPid);
    }
    if grant.local_pid == grant.peer_pid {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::DuplicateParticipant);
    }
    if grant.local_role != ProducerIsolatedSpscLocalRoleV1::Producer as u16
        && grant.local_role != ProducerIsolatedSpscLocalRoleV1::Consumer as u16
    {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidLocalRole);
    }
    if grant.flags != 0 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::NonZeroFlags);
    }
    if grant.endpoint_generation == 0 || grant.endpoint_generation == u64::MAX {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidEndpointGeneration);
    }
    let page_size = crate::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1;
    if grant.local_window_uva == 0
        || grant.local_window_uva % page_size != 0
        || grant.window_bytes == 0
        || grant.window_bytes % page_size != 0
        || grant
            .local_window_uva
            .checked_add(grant.window_bytes)
            .is_none()
    {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidWindow);
    }
    let ranges = [
        grant.request_data,
        grant.request_control,
        grant.response_data,
        grant.response_control,
        grant.request_eventtx,
        grant.response_eventtx,
    ];
    for (index, range) in ranges.into_iter().enumerate() {
        if range.count != 1 || (index != 0 && ranges[index - 1].offset >= range.offset) {
            return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidCapRanges);
        }
    }
    if grant.endpoint_digest.is_zero() {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::ZeroEndpointDigest);
    }
    if grant.local_projection_digest.is_zero() {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::ZeroLocalProjectionDigest);
    }
    if grant.reserved0 != [0; 8] {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::NonZeroReserved);
    }
    Ok(())
}

/// Validate one exact local grant plus the six tokens copied from its single
/// BootInfo capability array.
///
/// This is deliberately policy-free: it checks frozen identities,
/// position-specific type/rights shape, duplicate identity, and digest
/// correlation only. A same-rights token permutation paired with a recomputed
/// digest is structurally valid here; only the Kernel's retained-owner exact
/// six-token comparison can reject that semantic reorder. This function
/// neither authenticates a MAC nor decides whether the caller may use the
/// endpoint.
pub fn validate_producer_isolated_spsc_local_projection_v1(
    grant: &ProducerIsolatedSpscBootGrantV1,
    ordered_tokens: &[CapToken; PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1],
) -> Result<(), ProtectedEndpointLocalProjectionValidationErrorV1> {
    protected_endpoint_local_projection_grant_shape_is_exact_v1(grant)?;
    for (index, token) in ordered_tokens.iter().copied().enumerate() {
        let resource = crate::capability::ResId::new(token.res_id);
        if resource.payload() == 0 || token.mac == 0 {
            return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidTokenIdentity);
        }
        let exact = if index < PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
            resource.ty() == crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
                && protected_endpoint_region_rights_are_exact_v1(
                    token.rights,
                    (index + 1) as u16,
                    grant.local_role,
                )
        } else {
            let direction = if index == PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                ProtectedEndpointRegionRoleV1::RequestData
            } else {
                ProtectedEndpointRegionRoleV1::ResponseData
            };
            resource.ty() == crate::capability::EVENT_TX_RESOURCE_TYPE_V1
                && protected_endpoint_eventtx_rights_are_exact_v1(
                    token.rights,
                    direction as u16,
                    grant.local_role,
                )
        };
        if !exact {
            let expected_type = if index < PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
            } else {
                crate::capability::EVENT_TX_RESOURCE_TYPE_V1
            };
            return Err(if resource.ty() != expected_type {
                ProtectedEndpointLocalProjectionValidationErrorV1::InvalidTokenType
            } else {
                ProtectedEndpointLocalProjectionValidationErrorV1::InvalidTokenRights
            });
        }
        if ordered_tokens[..index]
            .iter()
            .any(|previous| previous.res_id == token.res_id)
        {
            return Err(ProtectedEndpointLocalProjectionValidationErrorV1::DuplicateToken);
        }
    }
    if producer_isolated_spsc_local_projection_digest_v1(*grant, *ordered_tokens)
        != grant.local_projection_digest
    {
        return Err(
            ProtectedEndpointLocalProjectionValidationErrorV1::LocalProjectionDigestMismatch,
        );
    }
    Ok(())
}

/// Extract the six referenced tokens from one exact BootInfo capability array.
///
/// The returned order is the grant field order, never ambient array order or a
/// sorted token order. Extra unrelated capability-array entries are ignored.
pub fn extract_producer_isolated_spsc_local_projection_tokens_v1(
    grant: &ProducerIsolatedSpscBootGrantV1,
    cap_array: &[CapToken],
) -> Result<
    [CapToken; PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1],
    ProtectedEndpointLocalProjectionValidationErrorV1,
> {
    protected_endpoint_local_projection_grant_shape_is_exact_v1(grant)?;
    let ranges = [
        grant.request_data,
        grant.request_control,
        grant.response_data,
        grant.response_control,
        grant.request_eventtx,
        grant.response_eventtx,
    ];
    let mut tokens = [CapToken::empty(); PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1];
    for (index, range) in ranges.into_iter().enumerate() {
        let offset = usize::try_from(range.offset)
            .map_err(|_| ProtectedEndpointLocalProjectionValidationErrorV1::CapRangeOutOfBounds)?;
        tokens[index] = cap_array
            .get(offset)
            .copied()
            .ok_or(ProtectedEndpointLocalProjectionValidationErrorV1::CapRangeOutOfBounds)?;
    }
    validate_producer_isolated_spsc_local_projection_v1(grant, &tokens)?;
    Ok(tokens)
}

pub fn validate_protected_endpoint_local_projection_verification_request_v1(
    request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
) -> Result<(), ProtectedEndpointLocalProjectionValidationErrorV1> {
    if request.version != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::UnsupportedVersion);
    }
    if request.size != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidRecordSize);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(request.local_pid) {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidLocalPid);
    }
    if request.local_pid != request.grant.local_pid {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::LocalPidMismatch);
    }
    validate_producer_isolated_spsc_local_projection_v1(&request.grant, &request.ordered_tokens)
}

fn validate_protected_endpoint_local_projection_verification_receipt_shape_v1(
    receipt: &ProtectedEndpointLocalProjectionVerificationReceiptV1,
) -> Result<(), ProtectedEndpointLocalProjectionValidationErrorV1> {
    if receipt.version != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::UnsupportedVersion);
    }
    if receipt.size != PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidRecordSize);
    }
    if receipt.acceptance_eligible != 0 || receipt.release_proof != 0 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidProofBoundary);
    }
    if receipt.reserved0 != 0 || receipt.reserved1 != 0 {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::NonZeroReserved);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(receipt.local_pid) {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidLocalPid);
    }
    if receipt.endpoint_generation == 0 || receipt.endpoint_generation == u64::MAX {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::InvalidEndpointGeneration);
    }
    if receipt.normative_endpoint_digest.is_zero() {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::ZeroEndpointDigest);
    }
    if receipt.local_projection_digest.is_zero() {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::ZeroLocalProjectionDigest);
    }
    if receipt.verification_digest.is_zero() {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::ZeroVerificationDigest);
    }
    Ok(())
}

/// Validate that a correlation-only Kernel receipt names exactly the local
/// request that was submitted. This does not promote the receipt to authority,
/// acceptance evidence, or release proof.
pub fn validate_protected_endpoint_local_projection_verification_correlation_v1(
    request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
    receipt: &ProtectedEndpointLocalProjectionVerificationReceiptV1,
) -> Result<(), ProtectedEndpointLocalProjectionValidationErrorV1> {
    validate_protected_endpoint_local_projection_verification_request_v1(request)?;
    validate_protected_endpoint_local_projection_verification_receipt_shape_v1(receipt)?;
    if receipt.local_pid != request.local_pid
        || receipt.endpoint_generation != request.grant.endpoint_generation
        || receipt.normative_endpoint_digest != request.grant.endpoint_digest
        || receipt.local_projection_digest != request.grant.local_projection_digest
    {
        return Err(ProtectedEndpointLocalProjectionValidationErrorV1::CorrelationMismatch);
    }
    Ok(())
}

pub const PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1: usize = 64;
pub const PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1: usize = 16;
pub const PRODUCER_ISOLATED_SPSC_SLOT_COUNT_V1: usize = 1;
pub const PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1: usize = 6;
pub const PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1: usize = 256;
pub const PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1: usize = 1;
pub const PROTECTED_ENDPOINT_INITIAL_EXPORT_CAPACITY_V1: usize = 1;
pub const PROTECTED_ENDPOINT_OBJECT_CAPACITY_V1: usize = 258;
pub const PRODUCER_ISOLATED_SPSC_MAX_REGION_PAGES_V1: usize = 2048;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1: usize = 2051;
pub const PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1: usize = 4352;
pub const PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_REGION_V1: usize = 1;
pub const PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_ENDPOINT_V1: usize = 4;
pub const PRODUCER_ISOLATED_SPSC_TOTAL_EXTENT_CAPACITY_V1: usize = 256;
pub const PRODUCER_ISOLATED_SPSC_MAX_ENDPOINTS_PER_ADDRESS_SPACE_V1: usize = 16;
pub const PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1: usize = 96;
pub const PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1: usize = 32;
pub const PRODUCER_ISOLATED_SPSC_CORE_MAX_BYTES_V1: usize = 512 * 1024;
pub const PRODUCER_ISOLATED_SPSC_SYSCALL_SCRATCH_MAX_BYTES_V1: usize = 2 * 1024;

pub const LIFECYCLE_SERVICE_ADMISSION_SLOT_COUNT_V1: usize = 1;
pub const LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1: usize = 256;
pub const LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1: usize = 192;
pub const LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1: u64 = 0x1000;
pub const LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1: u64 = 0x0000_0003_0700_0000;
pub const LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1: u64 = 0x0001_0000;
pub const LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1: u64 = 0x0000;
pub const LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1: u64 = 0x1000;
pub const LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1: u64 = 0x2000;
pub const LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1: u64 = 0x3000;

pub const SPAWN_PRODUCER_ENDPOINT_CAPACITY_V3: usize = 2;
pub const SPAWN_PRODUCER_SLOT_COUNT_V3: usize = 1;
pub const SPAWN_PRODUCER_REQUEST_DATA_BYTES_V3: u64 = 0x0080_0000;
pub const SPAWN_PRODUCER_REQUEST_CONTROL_BYTES_V3: u64 = 0x0000_1000;
pub const SPAWN_PRODUCER_RESPONSE_DATA_BYTES_V3: u64 = 0x0000_1000;
pub const SPAWN_PRODUCER_RESPONSE_CONTROL_BYTES_V3: u64 = 0x0000_1000;
pub const SPAWN_PRODUCER_ENDPOINT_WINDOW_BYTES_V3: u64 = 0x0100_0000;
pub const SPAWN_PRODUCER_LOCAL_WINDOW_UVA_V3: u64 = 0x0000_0003_0400_0000;
pub const SPAWN_ORCHESTRATOR_DISPLAY_ENDPOINT_UVA_V3: u64 = 0x0000_0003_0400_0000;
pub const SPAWN_ORCHESTRATOR_IOOS_ENDPOINT_UVA_V3: u64 = 0x0000_0003_0500_0000;
pub const SPAWN_PRODUCER_REQUEST_DATA_OFFSET_V3: u64 = 0x0000_0000;
pub const SPAWN_PRODUCER_REQUEST_CONTROL_OFFSET_V3: u64 = 0x0080_0000;
pub const SPAWN_PRODUCER_RESPONSE_DATA_OFFSET_V3: u64 = 0x0080_1000;
pub const SPAWN_PRODUCER_RESPONSE_CONTROL_OFFSET_V3: u64 = 0x0080_2000;
pub const SPAWN_PRODUCER_RESERVED_OFFSET_V3: u64 = 0x0080_3000;

const _: [(); 64] = [(); core::mem::size_of::<ProtectedEndpointContiguousExtentV1>()];
const _: [(); 8] = [(); core::mem::align_of::<ProtectedEndpointContiguousExtentV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, version)];
const _: [(); 2] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, region_role)];
const _: [(); 6] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, flags)];
const _: [(); 8] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, base_pfn)];
const _: [(); 12] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, page_count)];
const _: [(); 16] =
    [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, extent_generation)];
const _: [(); 24] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, extent_digest)];
const _: [(); 56] = [(); core::mem::offset_of!(ProtectedEndpointContiguousExtentV1, reserved0)];

const _: [(); 160] = [(); core::mem::size_of::<ProducerIsolatedSpscBootGrantV1>()];
const _: [(); 8] = [(); core::mem::align_of::<ProducerIsolatedSpscBootGrantV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, version)];
const _: [(); 2] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, local_role)];
const _: [(); 6] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, flags)];
const _: [(); 8] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, endpoint_generation)];
const _: [(); 16] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, local_pid)];
const _: [(); 20] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, peer_pid)];
const _: [(); 24] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, local_window_uva)];
const _: [(); 32] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, window_bytes)];
const _: [(); 40] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, request_data)];
const _: [(); 48] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, request_control)];
const _: [(); 56] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, response_data)];
const _: [(); 64] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, response_control)];
const _: [(); 72] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, request_eventtx)];
const _: [(); 80] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, response_eventtx)];
const _: [(); 88] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, endpoint_digest)];
const _: [(); 120] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, local_projection_digest)];
const _: [(); 152] = [(); core::mem::offset_of!(ProducerIsolatedSpscBootGrantV1, reserved0)];

const _: [(); 264] =
    [(); core::mem::size_of::<ProtectedEndpointLocalProjectionVerificationRequestV1>()];
const _: [(); 8] =
    [(); core::mem::align_of::<ProtectedEndpointLocalProjectionVerificationRequestV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationRequestV1,
    version
)];
const _: [(); 2] =
    [(); core::mem::offset_of!(ProtectedEndpointLocalProjectionVerificationRequestV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationRequestV1,
    local_pid
)];
const _: [(); 8] =
    [(); core::mem::offset_of!(ProtectedEndpointLocalProjectionVerificationRequestV1, grant)];
const _: [(); 168] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationRequestV1,
    ordered_tokens
)];

const _: [(); 120] =
    [(); core::mem::size_of::<ProtectedEndpointLocalProjectionVerificationReceiptV1>()];
const _: [(); 8] =
    [(); core::mem::align_of::<ProtectedEndpointLocalProjectionVerificationReceiptV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    version
)];
const _: [(); 2] =
    [(); core::mem::offset_of!(ProtectedEndpointLocalProjectionVerificationReceiptV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    acceptance_eligible
)];
const _: [(); 5] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    release_proof
)];
const _: [(); 6] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    reserved0
)];
const _: [(); 8] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    local_pid
)];
const _: [(); 12] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    reserved1
)];
const _: [(); 16] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    endpoint_generation
)];
const _: [(); 24] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    normative_endpoint_digest
)];
const _: [(); 56] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    local_projection_digest
)];
const _: [(); 88] = [(); core::mem::offset_of!(
    ProtectedEndpointLocalProjectionVerificationReceiptV1,
    verification_digest
)];

const _: [(); 128] = [(); core::mem::size_of::<ProducerIsolatedSpscDataPageHeaderV1>()];
const _: [(); 64] = [(); core::mem::align_of::<ProducerIsolatedSpscDataPageHeaderV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, magic)];
const _: [(); 4] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, version)];
const _: [(); 6] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, size)];
const _: [(); 8] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, publication)];
const _: [(); 16] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, endpoint_generation)];
const _: [(); 24] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, tail_sequence)];
const _: [(); 32] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, direction_generation)];
const _: [(); 40] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, payload_len)];
const _: [(); 48] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, payload_digest)];
const _: [(); 80] = [(); core::mem::offset_of!(ProducerIsolatedSpscDataPageHeaderV1, reserved1)];

const _: [(); 64] = [(); core::mem::size_of::<ProducerIsolatedSpscControlPageHeaderV1>()];
const _: [(); 64] = [(); core::mem::align_of::<ProducerIsolatedSpscControlPageHeaderV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, magic)];
const _: [(); 4] = [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, version)];
const _: [(); 6] = [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, size)];
const _: [(); 8] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, publication)];
const _: [(); 16] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, endpoint_generation)];
const _: [(); 24] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, head_sequence)];
const _: [(); 32] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, ack_sequence)];
const _: [(); 40] = [(); core::mem::offset_of!(
    ProducerIsolatedSpscControlPageHeaderV1,
    ack_direction_generation
)];
const _: [(); 48] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, event_sequence)];
const _: [(); 56] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscControlPageHeaderV1, runtime_reason)];

const _: [(); 32] = [(); core::mem::size_of::<ProducerIsolatedSpscCacheRangeV1>()];
const _: [(); 8] = [(); core::mem::align_of::<ProducerIsolatedSpscCacheRangeV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, version)];
const _: [(); 2] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, operation)];
const _: [(); 6] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, region_role)];
const _: [(); 8] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, flags)];
const _: [(); 16] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, offset)];
const _: [(); 24] = [(); core::mem::offset_of!(ProducerIsolatedSpscCacheRangeV1, len)];

const _: [(); 256] = [(); core::mem::size_of::<ProducerIsolatedSpscRuntimeEventV1>()];
const _: [(); 8] = [(); core::mem::align_of::<ProducerIsolatedSpscRuntimeEventV1>()];
const _: [(); 0] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, version)];
const _: [(); 2] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, size)];
const _: [(); 4] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, kind)];
const _: [(); 6] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, direction)];
const _: [(); 8] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, acceptance_eligible)];
const _: [(); 9] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, release_proof)];
const _: [(); 10] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, runtime_reason)];
const _: [(); 12] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, local_role)];
const _: [(); 14] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, state_before)];
const _: [(); 15] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, state_after)];
const _: [(); 16] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, local_pid)];
const _: [(); 20] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, peer_pid)];
const _: [(); 24] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, endpoint_generation)];
const _: [(); 32] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, direction_generation)];
const _: [(); 40] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, slot_sequence)];
const _: [(); 48] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, event_sequence)];
const _: [(); 56] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, payload_len)];
const _: [(); 64] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, endpoint_digest)];
const _: [(); 96] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, local_projection_digest)];
const _: [(); 128] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, payload_digest)];
const _: [(); 160] =
    [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, verification_digest)];
const _: [(); 192] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, event_digest)];
const _: [(); 224] = [(); core::mem::offset_of!(ProducerIsolatedSpscRuntimeEventV1, reserved1)];

const _: [(); 1] = [(); ProtectedEndpointObjectKindV1::SpscRegionProjection as usize];
const _: [(); 2] = [(); ProtectedEndpointObjectKindV1::ExecutionLifecycleBinding as usize];
const _: [(); 96] = [(); PRODUCER_ISOLATED_SPSC_MAX_ENDPOINTS_PER_ADDRESS_SPACE_V1
    * PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1];
const _: [(); 128] = [(); PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
    + PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1];
const _: [(); 258] = [(); PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1
    + PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1
    + PROTECTED_ENDPOINT_INITIAL_EXPORT_CAPACITY_V1];
const _: [(); 4] = [(); PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
    * PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_REGION_V1];
const _: [(); 64] = [(); PRODUCER_ISOLATED_SPSC_ACTIVE_ENDPOINT_CAPACITY_V1];
const _: [(); 16] = [(); PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1];
const _: [(); 1] = [(); PRODUCER_ISOLATED_SPSC_SLOT_COUNT_V1];
const _: [(); 4] = [(); PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1];
const _: [(); 6] = [(); PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1];
const _: [(); 256] = [(); PROTECTED_ENDPOINT_REGION_OBJECT_CAPACITY_V1];
const _: [(); 1] = [(); PROTECTED_ENDPOINT_LIFECYCLE_BINDING_CAPACITY_V1];
const _: [(); 258] = [(); PROTECTED_ENDPOINT_OBJECT_CAPACITY_V1];
const _: [(); 2048] = [(); PRODUCER_ISOLATED_SPSC_MAX_REGION_PAGES_V1];
const _: [(); 2051] = [(); PRODUCER_ISOLATED_SPSC_MAX_ENDPOINT_PAGES_V1];
const _: [(); 4352] = [(); PRODUCER_ISOLATED_SPSC_TOTAL_PAGE_BUDGET_V1];
const _: [(); 1] = [(); PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_REGION_V1];
const _: [(); 4] = [(); PRODUCER_ISOLATED_SPSC_MAX_EXTENTS_PER_ENDPOINT_V1];
const _: [(); 256] = [(); PRODUCER_ISOLATED_SPSC_TOTAL_EXTENT_CAPACITY_V1];
const _: [(); 16] = [(); PRODUCER_ISOLATED_SPSC_MAX_ENDPOINTS_PER_ADDRESS_SPACE_V1];
const _: [(); 96] = [(); PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1];
const _: [(); 32] = [(); PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1];
const _: [(); 524_288] = [(); PRODUCER_ISOLATED_SPSC_CORE_MAX_BYTES_V1];
const _: [(); 2_048] = [(); PRODUCER_ISOLATED_SPSC_SYSCALL_SCRATCH_MAX_BYTES_V1];
const _: [(); 1] = [(); LIFECYCLE_SERVICE_ADMISSION_SLOT_COUNT_V1];
const _: [(); 256] = [(); LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1];
const _: [(); 192] = [(); LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1];
const _: [(); 2] = [(); SPAWN_PRODUCER_ENDPOINT_CAPACITY_V3];
const _: [(); 1] = [(); SPAWN_PRODUCER_SLOT_COUNT_V3];
const _: [(); 1] = [(); (SPAWN_PRODUCER_ENDPOINT_WINDOW_BYTES_V3 == 0x0100_0000) as usize];

#[cfg(test)]
mod tests {
    use super::*;

    fn local_verification_test_request(
        local_role: ProducerIsolatedSpscLocalRoleV1,
    ) -> ProtectedEndpointLocalProjectionVerificationRequestV1 {
        let local_pid = (7 << crate::proc::PID_INDEX_BITS_V1)
            | crate::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
        let peer_pid = (9 << crate::proc::PID_INDEX_BITS_V1)
            | (crate::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 + 1);
        let ranges: [BootCapRangeV1; PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1] =
            core::array::from_fn(|index| BootCapRangeV1 {
                offset: 1 + index as u32 * 2,
                count: 1,
            });
        let ordered_tokens = core::array::from_fn(|index| {
            let (resource_type, rights) = if index < PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
            {
                (
                    crate::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                    protected_endpoint_region_rights_v1((index + 1) as u16, local_role as u16)
                        .expect("canonical region rights"),
                )
            } else {
                let direction = if index == PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                    ProtectedEndpointRegionRoleV1::RequestData
                } else {
                    ProtectedEndpointRegionRoleV1::ResponseData
                };
                (
                    crate::capability::EVENT_TX_RESOURCE_TYPE_V1,
                    protected_endpoint_eventtx_rights_v1(direction as u16, local_role as u16)
                        .expect("canonical EventTx rights"),
                )
            };
            CapToken {
                res_id: crate::capability::ResId::try_make(resource_type, index as u32 + 1)
                    .expect("canonical resource")
                    .0,
                rights,
                mac: 0xA100_0000_0000_0000 | index as u64,
            }
        });
        let mut grant = ProducerIsolatedSpscBootGrantV1 {
            version: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
            local_role: local_role as u16,
            flags: 0,
            endpoint_generation: 17,
            local_pid,
            peer_pid,
            local_window_uva: 0x0000_0003_0700_0000,
            window_bytes: 0x0001_0000,
            request_data: ranges[0],
            request_control: ranges[1],
            response_data: ranges[2],
            response_control: ranges[3],
            request_eventtx: ranges[4],
            response_eventtx: ranges[5],
            endpoint_digest: Digest256::from_bytes([0xA5; 32]),
            local_projection_digest: Digest256::zero(),
            reserved0: [0; 8],
        };
        grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(grant, ordered_tokens);
        ProtectedEndpointLocalProjectionVerificationRequestV1 {
            version: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1,
            size: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1,
            local_pid,
            grant,
            ordered_tokens,
        }
    }

    fn local_verification_test_receipt(
        request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
    ) -> ProtectedEndpointLocalProjectionVerificationReceiptV1 {
        ProtectedEndpointLocalProjectionVerificationReceiptV1 {
            version: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1,
            size: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: 0,
            local_pid: request.local_pid,
            reserved1: 0,
            endpoint_generation: request.grant.endpoint_generation,
            normative_endpoint_digest: request.grant.endpoint_digest,
            local_projection_digest: request.grant.local_projection_digest,
            verification_digest: Digest256::from_bytes([0x5C; 32]),
        }
    }

    fn runtime_test_event() -> ProducerIsolatedSpscRuntimeEventV1 {
        let request = local_verification_test_request(ProducerIsolatedSpscLocalRoleV1::Producer);
        let mut event = ProducerIsolatedSpscRuntimeEventV1 {
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_SIZE_V1,
            kind: ProducerIsolatedSpscRuntimeEventKindV1::SlotReady as u16,
            direction: ProducerIsolatedSpscDirectionV1::Request as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            runtime_reason: ProducerIsolatedSpscRuntimeReasonV1::None as u16,
            local_role: request.grant.local_role,
            state_before: ProducerIsolatedSpscSlotStateV1::Reserved as u8,
            state_after: ProducerIsolatedSpscSlotStateV1::Ready as u8,
            local_pid: request.local_pid,
            peer_pid: request.grant.peer_pid,
            endpoint_generation: request.grant.endpoint_generation,
            direction_generation: 1,
            slot_sequence: 1,
            event_sequence: 1,
            payload_len: 256,
            reserved0: 0,
            endpoint_digest: request.grant.endpoint_digest,
            local_projection_digest: request.grant.local_projection_digest,
            payload_digest: Digest256::from_bytes([0xD1; 32]),
            verification_digest: Digest256::from_bytes([0x5C; 32]),
            event_digest: Digest256::zero(),
            reserved1: [0; 32],
        };
        event.event_digest = producer_isolated_spsc_runtime_event_digest_v1(&event);
        event
    }

    #[test]
    fn runtime_reserved_payload_is_not_published_authority() {
        let mut data = ProducerIsolatedSpscDataPageHeaderV1 {
            magic: PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1,
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
            publication: producer_isolated_spsc_publication_word_v1(
                ProducerIsolatedSpscDirectionV1::Request,
                ProducerIsolatedSpscSlotStateV1::Reserved,
            )
            .unwrap(),
            endpoint_generation: 17,
            tail_sequence: 1,
            direction_generation: 1,
            payload_len: u32::MAX,
            reserved0: 0,
            payload_digest: Digest256::zero(),
            reserved1: [0; 48],
        };
        assert_eq!(
            validate_producer_isolated_spsc_data_header_snapshot_v1(&data, 4096),
            Ok(())
        );
        assert_eq!(
            validate_producer_isolated_spsc_data_header_snapshot_v1(&data, 127),
            Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadLength)
        );
        for state in [
            ProducerIsolatedSpscSlotStateV1::Ready,
            ProducerIsolatedSpscSlotStateV1::Empty,
        ] {
            let mut published = data;
            published.publication = producer_isolated_spsc_publication_word_v1(
                ProducerIsolatedSpscDirectionV1::Request,
                state,
            )
            .unwrap();
            assert!(
                validate_producer_isolated_spsc_data_header_snapshot_v1(&published, 4096).is_err()
            );
            published.payload_len = 1;
            assert_eq!(
                validate_producer_isolated_spsc_data_header_snapshot_v1(&published, 4096),
                Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPayloadDigest)
            );
        }
        for mutation in 0..5 {
            let mut invalid = data;
            match mutation {
                0 => invalid.endpoint_generation = 0,
                1 => invalid.tail_sequence = 0,
                2 => invalid.direction_generation = 0,
                3 => invalid.reserved0 = 1,
                _ => invalid.publication |= 1 << 16,
            }
            assert!(
                validate_producer_isolated_spsc_data_header_snapshot_v1(&invalid, 4096).is_err()
            );
        }
        data.payload_len = 1;
        data.payload_digest = Digest256::from_bytes([0x31; 32]);
        data.publication = producer_isolated_spsc_publication_word_v1(
            ProducerIsolatedSpscDirectionV1::Request,
            ProducerIsolatedSpscSlotStateV1::Ready,
        )
        .unwrap();
        assert_eq!(
            validate_producer_isolated_spsc_data_header_snapshot_v1(&data, 4096),
            Ok(())
        );
    }

    #[test]
    fn runtime_event_digest_binds_transition_and_proof_boundary() {
        let event = runtime_test_event();
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&event),
            Ok(())
        );

        let mut proof_drift = event;
        proof_drift.acceptance_eligible = 1;
        proof_drift.event_digest = producer_isolated_spsc_runtime_event_digest_v1(&proof_drift);
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&proof_drift),
            Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidProofBoundary)
        );

        let mut transition_drift = event;
        transition_drift.state_after = ProducerIsolatedSpscSlotStateV1::Consuming as u8;
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&transition_drift),
            Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication)
        );

        let mut ownership_drift = event;
        ownership_drift.local_role = ProducerIsolatedSpscLocalRoleV1::Consumer as u16;
        ownership_drift.event_digest =
            producer_isolated_spsc_runtime_event_digest_v1(&ownership_drift);
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&ownership_drift),
            Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidPublication)
        );

        let mut fabricated_pre_candidate = event;
        fabricated_pre_candidate.kind = ProducerIsolatedSpscRuntimeEventKindV1::Invalidated as u16;
        fabricated_pre_candidate.state_before = ProducerIsolatedSpscSlotStateV1::Ready as u8;
        fabricated_pre_candidate.state_after = ProducerIsolatedSpscSlotStateV1::Invalidated as u8;
        fabricated_pre_candidate.runtime_reason =
            ProducerIsolatedSpscRuntimeReasonV1::ProjectionInvalid as u16;
        fabricated_pre_candidate.event_digest =
            producer_isolated_spsc_runtime_event_digest_v1(&fabricated_pre_candidate);
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&fabricated_pre_candidate),
            Err(ProducerIsolatedSpscRuntimeWireErrorV1::InvalidRuntimeReason)
        );

        let mut bound_invalidation = fabricated_pre_candidate;
        bound_invalidation.runtime_reason = ProducerIsolatedSpscRuntimeReasonV1::MappingLost as u16;
        bound_invalidation.event_digest =
            producer_isolated_spsc_runtime_event_digest_v1(&bound_invalidation);
        assert_eq!(
            validate_producer_isolated_spsc_runtime_event_v1(&bound_invalidation),
            Ok(())
        );
    }

    #[test]
    fn local_projection_cap_array_extraction_preserves_grant_order() {
        let request = local_verification_test_request(ProducerIsolatedSpscLocalRoleV1::Consumer);
        let mut cap_array = [CapToken::empty(); 13];
        for (index, offset) in [1usize, 3, 5, 7, 9, 11].into_iter().enumerate() {
            cap_array[offset] = request.ordered_tokens[index];
        }
        assert_eq!(
            extract_producer_isolated_spsc_local_projection_tokens_v1(&request.grant, &cap_array,),
            Ok(request.ordered_tokens)
        );
        assert_eq!(
            extract_producer_isolated_spsc_local_projection_tokens_v1(
                &request.grant,
                &cap_array[..11],
            ),
            Err(ProtectedEndpointLocalProjectionValidationErrorV1::CapRangeOutOfBounds)
        );
    }

    #[test]
    fn local_projection_validator_rejects_structural_authority_and_digest_drift() {
        type Request = ProtectedEndpointLocalProjectionVerificationRequestV1;
        type E = ProtectedEndpointLocalProjectionValidationErrorV1;
        let validate = validate_protected_endpoint_local_projection_verification_request_v1;
        let canonical = local_verification_test_request(ProducerIsolatedSpscLocalRoleV1::Producer);
        assert_eq!(validate(&canonical), Ok(()));
        let cases: [(fn(&mut Request), E); 21] = [
            (|r| r.version += 1, E::UnsupportedVersion),
            (|r| r.size -= 1, E::InvalidRecordSize),
            (|r| r.local_pid = r.grant.peer_pid, E::LocalPidMismatch),
            (
                |r| r.grant.peer_pid = r.grant.local_pid,
                E::DuplicateParticipant,
            ),
            (
                |r| r.grant.endpoint_generation = 0,
                E::InvalidEndpointGeneration,
            ),
            (
                |r| r.grant.endpoint_generation = u64::MAX,
                E::InvalidEndpointGeneration,
            ),
            (|r| r.grant.local_role = u16::MAX, E::InvalidLocalRole),
            (|r| r.grant.flags = 1, E::NonZeroFlags),
            (|r| r.grant.reserved0[0] = 1, E::NonZeroReserved),
            (|r| r.grant.local_window_uva += 1, E::InvalidWindow),
            (
                |r| r.grant.local_window_uva = u64::MAX & !0xfff,
                E::InvalidWindow,
            ),
            (|r| r.grant.window_bytes = 0, E::InvalidWindow),
            (|r| r.grant.request_data.count = 2, E::InvalidCapRanges),
            (|r| r.grant.request_control.offset = 1, E::InvalidCapRanges),
            (|r| r.ordered_tokens[0].mac = 0, E::InvalidTokenIdentity),
            (
                |r| r.ordered_tokens[0].res_id = r.ordered_tokens[4].res_id,
                E::InvalidTokenType,
            ),
            (
                |r| r.ordered_tokens[0].rights ^= Rights::W.bits(),
                E::InvalidTokenRights,
            ),
            (
                |r| r.ordered_tokens[1].res_id = r.ordered_tokens[0].res_id,
                E::DuplicateToken,
            ),
            (
                |r| r.grant.endpoint_digest = Digest256::zero(),
                E::ZeroEndpointDigest,
            ),
            (
                |r| r.grant.local_projection_digest = Digest256::zero(),
                E::ZeroLocalProjectionDigest,
            ),
            (
                |r| r.ordered_tokens.swap(0, 3),
                E::LocalProjectionDigestMismatch,
            ),
        ];
        for (mutate, error) in cases {
            let mut altered = canonical;
            mutate(&mut altered);
            assert_eq!(validate(&altered), Err(error));
        }
        // Only the Kernel's retained-owner comparison can reject a same-rights
        // permutation whose digest was recomputed.
        let mut permuted = canonical;
        permuted.ordered_tokens.swap(0, 3);
        permuted.grant.local_projection_digest = producer_isolated_spsc_local_projection_digest_v1(
            permuted.grant,
            permuted.ordered_tokens,
        );
        assert_eq!(validate(&permuted), Ok(()));
    }

    #[test]
    fn local_projection_receipt_stays_correlation_only_and_fail_closed() {
        let request = local_verification_test_request(ProducerIsolatedSpscLocalRoleV1::Producer);
        let canonical = local_verification_test_receipt(&request);
        for mutate in 0..11 {
            let mut candidate = canonical;
            match mutate {
                0 => candidate.version += 1,
                1 => candidate.size -= 1,
                2 => candidate.acceptance_eligible = 1,
                3 => candidate.release_proof = 1,
                4 => candidate.reserved0 = 1,
                5 => candidate.reserved1 = 1,
                6 => candidate.local_pid = request.grant.peer_pid,
                7 => candidate.endpoint_generation += 1,
                8 => candidate.normative_endpoint_digest = Digest256::from_bytes([0xD1; 32]),
                9 => candidate.local_projection_digest = Digest256::from_bytes([0xD2; 32]),
                10 => candidate.verification_digest = Digest256::zero(),
                _ => unreachable!(),
            }
            assert!(
                validate_protected_endpoint_local_projection_verification_correlation_v1(
                    &request, &candidate
                )
                .is_err(),
                "receipt mutation {mutate} escaped correlation validation"
            );
        }
        for generation in [0, u64::MAX] {
            let mut candidate = canonical;
            candidate.endpoint_generation = generation;
            assert!(
                validate_protected_endpoint_local_projection_verification_correlation_v1(
                    &request, &candidate
                )
                .is_err()
            );
        }
    }
}

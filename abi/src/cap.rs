use super::namespace::NamespaceId;
use bitflags::bitflags;

/// Allocator-minted DMA region authority. Generic claim may never mint this
/// resource class; allocation is coupled to the DMA registration lifecycle.
pub const DMA_REGION_RESOURCE_TYPE_V1: u8 = 0x04;
/// Opaque Kernel-allocator identity for an immutable protected endpoint.
/// Generic claim, grant, transfer, drop, and page-map adapters reject it.
pub const PROTECTED_ENDPOINT_RESOURCE_TYPE_V1: u8 = 0x08;
/// IOMMU root/endpoint/domain/binding objects are minted by one typed lifecycle.
pub const IOMMU_RESOURCE_TYPE_V2: u8 = 0x0F;
/// Allocator-minted EventTx authority. Generic claim may never mint this
/// resource class; allocation is coupled to the EventTx slot lifecycle.
pub const EVENT_TX_RESOURCE_TYPE_V1: u8 = 0x0D;

/// Kernel-owned scheduler reservation authority. The scheduler lifecycle,
/// rather than `SYS_EXO_CLAIM`, is the only minting origin for this class.
pub const SCHED_RESERVATION_RESOURCE_TYPE_V1: u8 = 0x0B;
/// Kernel-owned log-sink authority. Log-sink registration is the only minting
/// origin for this class.
pub const LOG_SINK_RESOURCE_TYPE_V1: u8 = 0x0C;

/// Resource classes whose identities are created by a typed Kernel lifecycle.
///
/// `SYS_EXO_CLAIM` must never create a missing RES owner or CapSlot for these
/// classes. [`claim_scope_class_v1`] separately makes exact resident
/// observation either scope-exact or explicitly unavailable. Keeping both
/// registries architecture-neutral prevents syscall adapters from drifting
/// into different authority origins.
pub const KERNEL_MINTED_RESOURCE_TYPES_V1: &[u8] = &[
    DMA_REGION_RESOURCE_TYPE_V1,
    0x05, // PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE
    PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
    0x09, // SPAWN_ENDPOINT_RESOURCE_TYPE
    0x0A, // ENV_ABORT_RESOURCE_TYPE
    SCHED_RESERVATION_RESOURCE_TYPE_V1,
    LOG_SINK_RESOURCE_TYPE_V1,
    EVENT_TX_RESOURCE_TYPE_V1,
    0x0E, // ENV_ROOT_RESOURCE_TYPE
    IOMMU_RESOURCE_TYPE_V2,
];

/// Exact namespace/domain projection accepted by `SYS_EXO_CLAIM`.
///
/// This is mechanism metadata, not a grant policy: callers still need an
/// exact resident CapSlot and matching RES authority. `NotObservable` keeps
/// one-shot or lifecycle-private tokens on their typed protocol instead of
/// letting an architecture adapter accidentally expose them through generic
/// claim observation.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimScopeClassV1 {
    GenericFs = 1,
    Pid = 2,
    NotObservable = 3,
}

/// Classify every V1 resource type for exact claim observation.
///
/// Types 0x06..=0x07 remain generic/libOS-allocatable. Kernel-minted types are
/// either projected through their exact resident namespace or explicitly kept
/// off the generic observation surface. Unknown future type tags fail closed.
pub const fn claim_scope_class_v1(resource_type: u8) -> ClaimScopeClassV1 {
    match resource_type {
        0x00..=0x03 | 0x06..=0x07 => ClaimScopeClassV1::GenericFs,
        DMA_REGION_RESOURCE_TYPE_V1 | EVENT_TX_RESOURCE_TYPE_V1 | 0x0E => ClaimScopeClassV1::Pid,
        0x05 | PROTECTED_ENDPOINT_RESOURCE_TYPE_V1 | 0x09..=0x0C | 0x0F => {
            ClaimScopeClassV1::NotObservable
        }
        _ => ClaimScopeClassV1::NotObservable,
    }
}

/// Protected endpoints and IOMMU objects require their typed capability
/// lifecycle. Generic mutation cannot bypass object-kind and hardware-state
/// checks in the owning registry.
pub const fn typed_resource_generic_operation_denied_v2(resource_type: u8) -> bool {
    resource_type == PROTECTED_ENDPOINT_RESOURCE_TYPE_V1 || resource_type == IOMMU_RESOURCE_TYPE_V2
}

pub const fn resource_type_is_kernel_minted_v1(resource_type: u8) -> bool {
    let mut index = 0;
    while index < KERNEL_MINTED_RESOURCE_TYPES_V1.len() {
        if KERNEL_MINTED_RESOURCE_TYPES_V1[index] == resource_type {
            return true;
        }
        index += 1;
    }
    false
}

/// Capability domain tags describe which namespace (or LibOS partition)
/// the capability is associated with. Lower values (0-3) are reserved for
/// the built-in namespace triplet, while values with the high bit set are
/// interpreted as LibOS-specific domains (`0x8000 | libos_id`).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityDomain(u16);

impl CapabilityDomain {
    pub const GENERIC: CapabilityDomain = CapabilityDomain(0);
    pub const FS: CapabilityDomain = CapabilityDomain(1);
    pub const NET: CapabilityDomain = CapabilityDomain(2);
    pub const PID: CapabilityDomain = CapabilityDomain(3);

    const LIBOS_BIT: u16 = 0x8000;

    pub const fn from_raw(raw: u16) -> Self {
        CapabilityDomain(raw)
    }

    /// Decode one externally observed domain without aliasing an unknown
    /// built-in value into the filesystem namespace.
    pub const fn try_from_raw(raw: u16) -> Option<Self> {
        if raw <= Self::PID.0 || raw & Self::LIBOS_BIT != 0 {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn is_valid(self) -> bool {
        Self::try_from_raw(self.0).is_some()
    }

    pub const fn as_raw(self) -> u16 {
        self.0
    }

    pub const fn libos(id: u16) -> Self {
        CapabilityDomain(Self::LIBOS_BIT | (id & 0x7FFF))
    }

    pub const fn is_libos(self) -> bool {
        (self.0 & Self::LIBOS_BIT) != 0
    }

    pub const fn libos_id(self) -> Option<u16> {
        if self.is_libos() {
            Some(self.0 & 0x7FFF)
        } else {
            None
        }
    }
}

impl Default for CapabilityDomain {
    fn default() -> Self {
        CapabilityDomain::GENERIC
    }
}

impl CapabilityDomain {
    pub const fn generic() -> Self {
        Self::GENERIC
    }

    pub const fn fs() -> Self {
        Self::FS
    }

    pub const fn net() -> Self {
        Self::NET
    }

    pub const fn pid() -> Self {
        Self::PID
    }
}

bitflags! {
    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rights: u32 {
        const R = 1 << 0;
        const W = 1 << 1;
        const X = 1 << 2;
        const M = 1 << 3;
        const T = 1 << 4;
        const S = 1 << 5;
        const D = 1 << 6;
        /// One-shot authority to abort an uncommitted environment creation.
        const A = 1 << 7;
    }
}

#[repr(transparent)]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Debug, Default)]
pub struct ResId(pub u32);

impl ResId {
    pub const TYPE_MAX: u8 = 0x0F;
    pub const PAYLOAD_MAX: u32 = 0x0FFF_FFFF;

    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn ty(self) -> u8 {
        (self.0 >> 28) as u8
    }

    pub const fn payload(self) -> u32 {
        self.0 & Self::PAYLOAD_MAX
    }

    /// Construct an exact resource identity without silently aliasing high
    /// type or payload bits into a different resource.
    pub const fn try_make(ty: u8, payload: u32) -> Option<Self> {
        if ty > Self::TYPE_MAX || payload > Self::PAYLOAD_MAX {
            return None;
        }
        Some(Self(((ty as u32) << 28) | payload))
    }

    /// Legacy infallible constructor. New observation and syscall paths must
    /// use [`Self::try_make`] before publishing authority.
    pub const fn make(ty: u8, payload: u32) -> Self {
        Self(((ty as u32) << 28) | (payload & Self::PAYLOAD_MAX))
    }
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapToken {
    pub res_id: u32,
    pub rights: u32,
    pub mac: u64,
}

impl CapToken {
    pub const fn empty() -> Self {
        Self {
            res_id: 0,
            rights: 0,
            mac: 0,
        }
    }
}

pub const CLAIM_RECEIPT_VERSION_V1: u16 = 1;

/// Observable ownership result of one successful generic capability claim.
///
/// Only `NewlyAcquired` transfers per-operation rollback authority to the
/// caller. `AlreadyOwnedByCaller` identifies shared process custody and must
/// never be revoked merely because the current higher-level transaction
/// aborts.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimDispositionV1 {
    NewlyAcquired = 1,
    AlreadyOwnedByCaller = 2,
}

impl ClaimDispositionV1 {
    pub const fn try_from_raw(raw: u16) -> Option<Self> {
        match raw {
            value if value == Self::NewlyAcquired as u16 => Some(Self::NewlyAcquired),
            value if value == Self::AlreadyOwnedByCaller as u16 => Some(Self::AlreadyOwnedByCaller),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimReceiptValidationErrorV1 {
    UnsupportedVersion,
    InvalidDisposition,
    ReservedNotZero,
}

/// Atomic output of `SYS_EXO_CLAIM`.
///
/// The raw disposition remains an integer so malformed external bytes can be
/// rejected without ever constructing an invalid Rust enum discriminant.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimReceiptV1 {
    pub version: u16,
    pub disposition: u16,
    pub reserved0: u32,
    pub capability: CapToken,
}

impl ClaimReceiptV1 {
    pub const fn new(capability: CapToken, disposition: ClaimDispositionV1) -> Self {
        Self {
            version: CLAIM_RECEIPT_VERSION_V1,
            disposition: disposition as u16,
            reserved0: 0,
            capability,
        }
    }

    pub const fn validate(&self) -> Result<ClaimDispositionV1, ClaimReceiptValidationErrorV1> {
        if self.version != CLAIM_RECEIPT_VERSION_V1 {
            return Err(ClaimReceiptValidationErrorV1::UnsupportedVersion);
        }
        if self.reserved0 != 0 {
            return Err(ClaimReceiptValidationErrorV1::ReservedNotZero);
        }
        match ClaimDispositionV1::try_from_raw(self.disposition) {
            Some(disposition) => Ok(disposition),
            None => Err(ClaimReceiptValidationErrorV1::InvalidDisposition),
        }
    }
}

impl Default for ClaimReceiptV1 {
    fn default() -> Self {
        Self {
            version: CLAIM_RECEIPT_VERSION_V1,
            disposition: 0,
            reserved0: 0,
            capability: CapToken::empty(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapabilityInfoV1 {
    pub res_id: u32,
    pub rights: u32,
    pub namespace: NamespaceId,
    pub domain: CapabilityDomain,
    pub reserved: u16,
}

pub const CAPABILITY_LIFECYCLE_RECEIPT_VERSION_V1: u16 = 1;
pub const CAPABILITY_RECEIPT_FLAG_ACTIVE: u32 = 1 << 0;
pub const CAPABILITY_RECEIPT_FLAG_BULK: u32 = 1 << 1;

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CapabilityLifecycleActionV1 {
    #[default]
    Invalid = 0,
    Grant = 1,
    Revoke = 2,
    Rotate = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapabilityLifecycleReceiptV1 {
    pub version: u16,
    pub action: u16,
    pub lease_id: u32,
    pub flags: u32,
    pub epoch: u64,
    pub key_id: u8,
    pub reserved0: [u8; 7],
    pub expiry_tick: u64,
}

pub const CAP_TOKEN_VERSION_V3: u16 = 3;
pub const CAP_TOKEN_FLAG_DELEGATED: u16 = 1 << 0;
pub const CAP_TOKEN_FLAG_ATTENUATED: u16 = 1 << 1;
pub const CAP_TOKEN_FLAG_TRACE_BOUND: u16 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapTokenV3 {
    pub version: u16,
    pub flags: u16,
    pub res_id: u32,
    pub rights: u32,
    pub domain: CapabilityDomain,
    pub reserved0: u16,
    pub namespace: NamespaceId,
    pub lease_epoch: u64,
    pub expiry_tick: u64,
    pub parent_digest: [u8; 32],
    pub attenuation_digest: [u8; 32],
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
}

impl CapTokenV3 {
    pub const fn trace_id_is_zero(&self) -> bool {
        self.trace_id_hi == 0 && self.trace_id_lo == 0
    }
}

pub const CAPGRAPH_WITNESS_VERSION_V1: u32 = 1;
pub const CAPGRAPH_WITNESS_FLAG_SUBTREE_REVOKE: u32 = 1 << 0;
pub const CAPGRAPH_TRANSITION_WITNESS_VERSION_V2: u32 = 2;
pub const CAPGRAPH_TRANSITION_WITNESS_MAX_SIBLINGS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphWitnessMetaV1 {
    pub version: u32,
    pub flags: u32,
    pub now_tick: u64,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub root_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphWitnessStepV1 {
    pub kind: u16,
    pub flags: u16,
    pub parent_res_id: u32,
    pub child_res_id: u32,
    pub rights: u32,
    pub lease_epoch: u64,
    pub expiry_tick: u64,
    pub subtree_size: u32,
    pub reserved0: u32,
    pub parent_digest: [u8; 32],
    pub attenuation_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphTransitionWitnessMetaV2 {
    pub version: u32,
    pub flags: u32,
    pub now_tick: u64,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub step_count: u32,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphMerkleNodeWireV1 {
    pub res_id: u32,
    pub parent_res_id: u32,
    pub rights: u32,
    pub subtree_size: u32,
    pub lease_epoch: u64,
    pub expiry_tick: u64,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub attenuation_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphTransitionWitnessStepV2 {
    pub leaf_index: u64,
    pub lease_epoch: u64,
    pub expiry_tick: u64,
    pub before_root: [u8; 32],
    pub after_root: [u8; 32],
    pub before_node: CapGraphMerkleNodeWireV1,
    pub after_node: CapGraphMerkleNodeWireV1,
    pub kind: u16,
    pub flags: u16,
    pub before_sibling_count: u16,
    pub after_sibling_count: u16,
    pub parent_res_id: u32,
    pub child_res_id: u32,
    pub rights: u32,
    pub reserved0: u32,
}

#[cfg(test)]
mod tests {
    use super::{
        CapToken, ClaimDispositionV1, ClaimReceiptV1, ClaimReceiptValidationErrorV1,
        ClaimScopeClassV1, DMA_REGION_RESOURCE_TYPE_V1, EVENT_TX_RESOURCE_TYPE_V1,
        KERNEL_MINTED_RESOURCE_TYPES_V1, LOG_SINK_RESOURCE_TYPE_V1,
        PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, ResId, SCHED_RESERVATION_RESOURCE_TYPE_V1,
        claim_scope_class_v1, resource_type_is_kernel_minted_v1,
        typed_resource_generic_operation_denied_v2,
    };

    #[test]
    fn cap_token_layout_is_stable() {
        assert_eq!(core::mem::size_of::<CapToken>(), 16);
        assert_eq!(core::mem::align_of::<CapToken>(), 1);
    }

    #[test]
    fn kernel_minted_resource_registry_includes_scheduler_and_log_lifecycles() {
        assert_eq!(SCHED_RESERVATION_RESOURCE_TYPE_V1, 0x0b);
        assert_eq!(LOG_SINK_RESOURCE_TYPE_V1, 0x0c);
        assert!(resource_type_is_kernel_minted_v1(0x0b));
        assert!(resource_type_is_kernel_minted_v1(0x0c));
        assert!(resource_type_is_kernel_minted_v1(
            PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        ));
        assert!(typed_resource_generic_operation_denied_v2(
            PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        ));
        assert!(
            KERNEL_MINTED_RESOURCE_TYPES_V1
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        assert!(!resource_type_is_kernel_minted_v1(0x06));
    }

    #[test]
    fn claim_scope_classification_is_exhaustive_and_kernel_origins_are_explicit() {
        let expected = [
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::Pid,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::GenericFs,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::NotObservable,
            ClaimScopeClassV1::Pid,
            ClaimScopeClassV1::Pid,
            ClaimScopeClassV1::NotObservable,
        ];
        let mut resource_type = 0u8;
        while resource_type <= ResId::TYPE_MAX {
            assert_eq!(
                claim_scope_class_v1(resource_type),
                expected[resource_type as usize],
                "resource type 0x{resource_type:x}"
            );
            resource_type += 1;
        }
        assert_eq!(
            claim_scope_class_v1(ResId::TYPE_MAX + 1),
            ClaimScopeClassV1::NotObservable
        );

        for resource_type in KERNEL_MINTED_RESOURCE_TYPES_V1 {
            assert_ne!(
                claim_scope_class_v1(*resource_type),
                ClaimScopeClassV1::GenericFs,
                "Kernel-minted type 0x{resource_type:x} must not inherit generic scope"
            );
        }
        assert_eq!(
            claim_scope_class_v1(DMA_REGION_RESOURCE_TYPE_V1),
            ClaimScopeClassV1::Pid
        );
        assert_eq!(
            claim_scope_class_v1(EVENT_TX_RESOURCE_TYPE_V1),
            ClaimScopeClassV1::Pid
        );
        assert_eq!(claim_scope_class_v1(0x0E), ClaimScopeClassV1::Pid);
    }

    #[test]
    fn claim_receipt_layout_and_validation_are_exact() {
        assert_eq!(core::mem::size_of::<ClaimReceiptV1>(), 24);
        assert_eq!(core::mem::align_of::<ClaimReceiptV1>(), 4);

        let capability = CapToken {
            res_id: 0xA100_0001,
            rights: 0x21,
            mac: 0x1122_3344_5566_7788,
        };
        let receipt = ClaimReceiptV1::new(capability, ClaimDispositionV1::NewlyAcquired);
        assert_eq!(receipt.validate(), Ok(ClaimDispositionV1::NewlyAcquired));

        let mut malformed = receipt;
        malformed.version = 2;
        assert_eq!(
            malformed.validate(),
            Err(ClaimReceiptValidationErrorV1::UnsupportedVersion)
        );
        malformed = receipt;
        malformed.disposition = 0;
        assert_eq!(
            malformed.validate(),
            Err(ClaimReceiptValidationErrorV1::InvalidDisposition)
        );
        malformed = receipt;
        malformed.reserved0 = 1;
        assert_eq!(
            malformed.validate(),
            Err(ClaimReceiptValidationErrorV1::ReservedNotZero)
        );
    }

    #[test]
    fn resid_exact_constructor_rejects_aliasing_inputs() {
        assert_eq!(
            ResId::try_make(ResId::TYPE_MAX, ResId::PAYLOAD_MAX),
            Some(ResId::new(u32::MAX))
        );
        assert_eq!(ResId::try_make(ResId::TYPE_MAX + 1, 1), None);
        assert_eq!(ResId::try_make(0, ResId::PAYLOAD_MAX + 1), None);
    }
}

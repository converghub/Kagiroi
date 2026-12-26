use core::fmt;

use crate::proof::Digest256;
use bitflags::bitflags;
use sha2::{Digest, Sha256};

pub const PAGE_SIZE: u64 = 4096;

pub const DMA_WITNESS_SCHEMA_VERSION: u32 = 2;
pub const DMA_WITNESS_SCHEMA_NAME: &str = "kagiroi.dma_witness.v2";

pub const DMA_DEVICE_KIND_GPU: u32 = 1;
pub const DMA_DEVICE_KIND_NVME: u32 = 2;
pub const DMA_DEVICE_KIND_NIC: u32 = 3;
pub const DMA_DEVICE_KIND_DPU: u32 = 4;
pub const DMA_DEVICE_KIND_FPGA: u32 = 5;

/// Physical-page resource identities carry an exact 28-bit PFN payload.
/// Values outside this half-open range must be rejected before constructing a
/// `ResId`; `ResId::make` intentionally masks its payload and therefore cannot
/// be used as a range validator.
pub const DMA_PFN_BITS_V1: u32 = 28;
pub const DMA_PFN_EXCLUSIVE_END_V1: u64 = 1u64 << DMA_PFN_BITS_V1;

pub const DMA_TX_FLAG_DEVICE_READ: u32 = 1 << 0;
pub const DMA_TX_FLAG_DEVICE_WRITE: u32 = 1 << 1;
pub const DMA_TX_FLAG_COHERENT: u32 = 1 << 2;
pub const DMA_TX_FLAG_EXPLICIT_CACHE: u32 = 1 << 3;
pub const DMA_TX_FLAG_FENCE_REQUIRED: u32 = 1 << 4;
pub const DMA_TX_KNOWN_FLAGS: u32 = DMA_TX_FLAG_DEVICE_READ
    | DMA_TX_FLAG_DEVICE_WRITE
    | DMA_TX_FLAG_COHERENT
    | DMA_TX_FLAG_EXPLICIT_CACHE
    | DMA_TX_FLAG_FENCE_REQUIRED;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DmaTxV2 {
    pub version: u32,
    pub device_kind: u32,
    pub device_id: u32,
    pub flags: u32,
    pub iommu_domain_id: u32,
    pub reserved0: u32,
    pub cap_lease_id: u64,
    pub iova: u64,
    pub phys_addr: u64,
    pub len: u64,
    pub bounds_base: u64,
    pub bounds_len: u64,
    pub alias_epoch: u64,
    pub lease_expires_at_ms: u64,
    pub fence_before: u64,
    pub fence_after: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DmaWitnessContextV2 {
    pub version: u32,
    pub expected_iommu_domain_id: u32,
    pub required_flags: u32,
    pub reserved0: u32,
    pub allowed_bounds_base: u64,
    pub allowed_bounds_len: u64,
    pub current_alias_epoch: u64,
    pub now_ms: u64,
    pub min_fence_after: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DmaWitnessV2 {
    pub version: u32,
    pub device_kind: u32,
    pub device_id: u32,
    pub flags: u32,
    pub iommu_domain_id: u32,
    pub accepted: u32,
    pub blocker: u32,
    pub reserved0: u32,
    pub cap_lease_id: u64,
    pub iova: u64,
    pub phys_addr: u64,
    pub len: u64,
    pub alias_epoch: u64,
    pub lease_expires_at_ms: u64,
    pub fence_after: u64,
    pub evidence_digest: Digest256,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaWitnessBlocker {
    None = 0,
    TxVersionMismatch = 1,
    ContextVersionMismatch = 2,
    UnknownDeviceKind = 3,
    EmptyTransfer = 4,
    AddressOverflow = 5,
    UnknownFlags = 6,
    MissingRequiredFlags = 7,
    IommuDomainMismatch = 8,
    BoundsViolation = 9,
    AliasEpochMismatch = 10,
    MissingLease = 11,
    LeaseExpired = 12,
    FenceNotAdvanced = 13,
    NonZeroReserved = 14,
    InvalidDomain = 15,
    MissingDirection = 16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaWitnessValidationError {
    VersionMismatch,
    DigestMismatch,
    WitnessMismatch,
}

pub fn verify_dma_tx_witness(tx: &DmaTxV2, ctx: &DmaWitnessContextV2) -> DmaWitnessV2 {
    let blocker = dma_tx_blocker(tx, ctx);
    let accepted = (blocker == DmaWitnessBlocker::None) as u32;
    let mut witness = DmaWitnessV2 {
        version: DMA_WITNESS_SCHEMA_VERSION,
        device_kind: tx.device_kind,
        device_id: tx.device_id,
        flags: tx.flags,
        iommu_domain_id: tx.iommu_domain_id,
        accepted,
        blocker: blocker as u32,
        reserved0: 0,
        cap_lease_id: tx.cap_lease_id,
        iova: tx.iova,
        phys_addr: tx.phys_addr,
        len: tx.len,
        alias_epoch: tx.alias_epoch,
        lease_expires_at_ms: tx.lease_expires_at_ms,
        fence_after: tx.fence_after,
        evidence_digest: Digest256::zero(),
    };
    witness.evidence_digest = dma_witness_digest(tx, ctx, blocker);
    witness
}

pub fn validate_dma_tx_witness(
    tx: &DmaTxV2,
    ctx: &DmaWitnessContextV2,
    witness: &DmaWitnessV2,
) -> Result<(), DmaWitnessValidationError> {
    if witness.version != DMA_WITNESS_SCHEMA_VERSION {
        return Err(DmaWitnessValidationError::VersionMismatch);
    }
    let expected = verify_dma_tx_witness(tx, ctx);
    if witness.evidence_digest != expected.evidence_digest {
        return Err(DmaWitnessValidationError::DigestMismatch);
    }
    if witness != &expected {
        return Err(DmaWitnessValidationError::WitnessMismatch);
    }
    Ok(())
}

pub fn dma_tx_blocker(tx: &DmaTxV2, ctx: &DmaWitnessContextV2) -> DmaWitnessBlocker {
    if tx.version != DMA_WITNESS_SCHEMA_VERSION {
        return DmaWitnessBlocker::TxVersionMismatch;
    }
    if ctx.version != DMA_WITNESS_SCHEMA_VERSION {
        return DmaWitnessBlocker::ContextVersionMismatch;
    }
    if tx.reserved0 != 0 || ctx.reserved0 != 0 {
        return DmaWitnessBlocker::NonZeroReserved;
    }
    if !dma_device_kind_known(tx.device_kind) {
        return DmaWitnessBlocker::UnknownDeviceKind;
    }
    if tx.len == 0 {
        return DmaWitnessBlocker::EmptyTransfer;
    }
    if tx.flags & !DMA_TX_KNOWN_FLAGS != 0 || ctx.required_flags & !DMA_TX_KNOWN_FLAGS != 0 {
        return DmaWitnessBlocker::UnknownFlags;
    }
    if tx.flags & (DMA_TX_FLAG_DEVICE_READ | DMA_TX_FLAG_DEVICE_WRITE) == 0 {
        return DmaWitnessBlocker::MissingDirection;
    }
    if tx.iommu_domain_id == 0 || ctx.expected_iommu_domain_id == 0 {
        return DmaWitnessBlocker::InvalidDomain;
    }
    if tx.flags & ctx.required_flags != ctx.required_flags {
        return DmaWitnessBlocker::MissingRequiredFlags;
    }
    if tx.iommu_domain_id != ctx.expected_iommu_domain_id {
        return DmaWitnessBlocker::IommuDomainMismatch;
    }
    if tx.iova.checked_add(tx.len).is_none()
        || dma_range_end(tx.phys_addr, tx.len).is_none()
        || dma_range_end(tx.bounds_base, tx.bounds_len).is_none()
        || dma_range_end(ctx.allowed_bounds_base, ctx.allowed_bounds_len).is_none()
    {
        return DmaWitnessBlocker::AddressOverflow;
    }
    if !dma_bounds_cover(tx.phys_addr, tx.len, tx.bounds_base, tx.bounds_len)
        || !dma_bounds_cover(
            tx.bounds_base,
            tx.bounds_len,
            ctx.allowed_bounds_base,
            ctx.allowed_bounds_len,
        )
    {
        return DmaWitnessBlocker::BoundsViolation;
    }
    if tx.alias_epoch != ctx.current_alias_epoch {
        return DmaWitnessBlocker::AliasEpochMismatch;
    }
    if tx.cap_lease_id == 0 || tx.lease_expires_at_ms == 0 {
        return DmaWitnessBlocker::MissingLease;
    }
    if tx.lease_expires_at_ms <= ctx.now_ms {
        return DmaWitnessBlocker::LeaseExpired;
    }
    if tx.fence_after <= tx.fence_before || tx.fence_after < ctx.min_fence_after {
        return DmaWitnessBlocker::FenceNotAdvanced;
    }
    DmaWitnessBlocker::None
}

pub const fn dma_device_kind_known(kind: u32) -> bool {
    matches!(
        kind,
        DMA_DEVICE_KIND_GPU
            | DMA_DEVICE_KIND_NVME
            | DMA_DEVICE_KIND_NIC
            | DMA_DEVICE_KIND_DPU
            | DMA_DEVICE_KIND_FPGA
    )
}

fn dma_bounds_cover(base: u64, len: u64, bounds_base: u64, bounds_len: u64) -> bool {
    let Some(end) = dma_range_end(base, len) else {
        return false;
    };
    let Some(bounds_end) = dma_range_end(bounds_base, bounds_len) else {
        return false;
    };
    base >= bounds_base && end <= bounds_end
}

#[inline]
fn dma_range_end(base: u64, len: u64) -> Option<u64> {
    base.checked_add(len)
}

fn dma_witness_digest(
    tx: &DmaTxV2,
    ctx: &DmaWitnessContextV2,
    blocker: DmaWitnessBlocker,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.dma_witness.v2");
    hasher.update(tx.version.to_le_bytes());
    hasher.update(tx.device_kind.to_le_bytes());
    hasher.update(tx.device_id.to_le_bytes());
    hasher.update(tx.flags.to_le_bytes());
    hasher.update(tx.iommu_domain_id.to_le_bytes());
    hasher.update(tx.reserved0.to_le_bytes());
    hasher.update(tx.cap_lease_id.to_le_bytes());
    hasher.update(tx.iova.to_le_bytes());
    hasher.update(tx.phys_addr.to_le_bytes());
    hasher.update(tx.len.to_le_bytes());
    hasher.update(tx.bounds_base.to_le_bytes());
    hasher.update(tx.bounds_len.to_le_bytes());
    hasher.update(tx.alias_epoch.to_le_bytes());
    hasher.update(tx.lease_expires_at_ms.to_le_bytes());
    hasher.update(tx.fence_before.to_le_bytes());
    hasher.update(tx.fence_after.to_le_bytes());
    hasher.update(ctx.version.to_le_bytes());
    hasher.update(ctx.expected_iommu_domain_id.to_le_bytes());
    hasher.update(ctx.required_flags.to_le_bytes());
    hasher.update(ctx.reserved0.to_le_bytes());
    hasher.update(ctx.allowed_bounds_base.to_le_bytes());
    hasher.update(ctx.allowed_bounds_len.to_le_bytes());
    hasher.update(ctx.current_alias_epoch.to_le_bytes());
    hasher.update(ctx.now_ms.to_le_bytes());
    hasher.update(ctx.min_fence_after.to_le_bytes());
    hasher.update((blocker as u32).to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Digest256::from_bytes(out)
}

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct IommuPerm: u8 {
        const R = 1 << 0;
        const W = 1 << 1;
        const DMA = 1 << 2;
    }
}

impl Default for IommuPerm {
    fn default() -> Self {
        IommuPerm::empty()
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IommuError {
    Ok = 0,
    /// The exact generation-bound hardware-domain authority did not match.
    /// Domain selection is a Kernel-private protection mechanism, never a PID
    /// or public pool selector.
    DomainAuthorityMismatch = 1,
    NoBinding = 2,
    Overlap = 3,
    PermEscalation = 4,
    Misaligned = 5,
    BackendUnavailable = 6,
    /// The bounded host-side mapping journal is full. This is rejected before
    /// a backend command is issued.
    JournalFull = 7,
    /// A PFN range cannot be represented exactly by the 28-bit page RES ABI.
    PfnOutOfRange = 8,
    /// The selected path can validate or journal a mapping, but cannot enforce
    /// device isolation in hardware. Strict DMA publication must reject this
    /// before issuing any backend command.
    HardwareEnforcementRequired = 9,
    /// The boot-local, noncycling hardware-domain epoch space is exhausted.
    /// Reusing an older epoch would make stale enforcement observations
    /// indistinguishable from the current backend incarnation.
    EnforcementEpochExhausted = 10,
    /// A backend command result did not carry the exact request digest that
    /// was admitted by the incarnation-bound command lane.
    RequestDigestMismatch = 11,
    /// A backend command or completion referred to another incarnation.
    BackendIncarnationMismatch = 12,
    /// A backend command or completion was duplicated, skipped, or reordered.
    CommandSequenceMismatch = 13,
    /// Transport configuration or command-lane health was invalidated. The
    /// current activation authority must not be reused.
    TransportInvalidated = 14,
}

impl fmt::Display for IommuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}
